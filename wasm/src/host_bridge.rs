//! Optional host-controlled device bridge for the browser ABI (OpenHW experiment).
//!
//! Installed only by `esp32sim_new_bridge`, before boot. With the stock `esp32sim_new`
//! nothing here runs and no exported symbol changes the existing machine. The bridge
//! wraps a `BoardModel`, so it needs no chip-crate or `esp-soc` changes: I2C replies and
//! GP-SPI MISO are supplied through the board callbacks the S3/C3/C6 buses already make.
//! The two extra `*_txn_take` exports expose controller-observed START/STOP/RW
//! framing (see `TxnStream`); the original byte-stream exports stay unchanged.
//!
//! Each I2C address is in one of two mutually exclusive modes, last `_set` wins: the
//! scripted queue (`esp32sim_bridge_i2c_set`; reads pop bytes in order, 0xff when empty),
//! or the register file (`esp32sim_bridge_i2c_regfile_set`; a write's first `reg_width`
//! bytes set the internal register pointer — big-endian for width 2, as the in-tree
//! `Gt911`/`Ov5640` models decode it — later bytes and reads auto-increment through a
//! shadow of the supplied contents, wrapping at the address space (256 or 65536 registers)
//! and returning 0x00 past the supplied bytes). The register pointer persists across
//! transactions and STOP. Captured writes, txn framing and the NACK flag are shared by
//! both modes and survive a mode switch.
use super::{bytes, Emu};
use esp_periph::i2c::I2cDevice;
use esp_soc::board::{Board, BoardEdge, BoardModel, SpiPins, VirtualCycle};
use esp_soc::picture::{Jpeg, JpegError, Picture};
use esp_soc::pins::PinRoutes;
use esp_soc::uart::{UartInput, UartRoute};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

const MAX_EDGES: usize = 1024;
const MAX_CAPTURE: usize = 8192;

/// Framed transaction capture. One flat byte stream of variable-length records;
/// `complete` is a record boundary so `take` never returns half a record.
/// I2C record (little-endian): `u8 bus, u8 addr, u8 flags (bit0 read, bit1 nack,
/// bit2 truncated), u8 reserved, u16 len, u16 seq, [u8; len] data, u8 stop`
/// (STOP = 1, repeated start = 0). `data` is what the guest wrote for a write
/// transaction and what it actually received for a read, excluding the address
/// byte. SPI record: same header with `u8 host` in byte 0, `addr` = rx_len, and
/// the MOSI bytes as data; seq is shared with I2C for evidence ordering.
const TXN_HEADER: usize = 8;
const TXN_TRAILER: usize = 1;
const MAX_TXN_BYTES: usize = 65_536;
const MAX_TXN_PAYLOAD: usize = 4095;

#[derive(Default)]
struct TxnStream {
    buf: Vec<u8>,
    complete: usize,
    /// Header offset of the transaction currently open, if any.
    open: Option<usize>,
    seq: u16,
}

impl TxnStream {
    fn begin(&mut self, byte0: u8, byte1: u8, read: bool, nack: bool) {
        self.begin_dc(byte0, byte1, read, nack, None);
    }

    /// `dc_stamp`: Some(level) records flag bit4 (stamped) + bit3 (DC level)
    /// so SPI hosts can attribute command-vs-data per transaction at the
    /// exact transfer instant instead of drain-time heuristics.
    fn begin_dc(&mut self, byte0: u8, byte1: u8, read: bool, nack: bool, dc_stamp: Option<bool>) {
        self.finish(false, false);
        // Drop the whole pending stream rather than split a record; hosts drain
        // every tick, so this is only reachable when nobody consumes records.
        if self.buf.len() + TXN_HEADER + TXN_TRAILER > MAX_TXN_BYTES {
            self.buf.clear();
            self.complete = 0;
        }
        let at = self.buf.len();
        let seq = self.seq.wrapping_add(1);
        self.seq = seq;
        let flags = u8::from(read) | dc_stamp.map_or(0, |lvl| 0x10 | u8::from(lvl) << 3);
        self.buf.extend_from_slice(&[byte0, byte1, flags, u8::from(nack), 0, 0]);
        self.buf.extend_from_slice(&seq.to_le_bytes());
        self.open = Some(at);
    }

    fn byte(&mut self, b: u8) {
        let Some(at) = self.open else { return };
        let len = usize::from(u16::from_le_bytes([self.buf[at + 4], self.buf[at + 5]]));
        if len >= MAX_TXN_PAYLOAD || self.buf.len() + TXN_TRAILER >= MAX_TXN_BYTES {
            self.buf[at + 2] |= 1 << 2;                 // truncated flag
            return;
        }
        self.buf.push(b);
        self.buf[at + 4..at + 6].copy_from_slice(&((len + 1) as u16).to_le_bytes());
    }

    fn finish(&mut self, stop: bool, nack: bool) {
        let Some(at) = self.open.take() else { return };
        if self.buf.len() + TXN_TRAILER > MAX_TXN_BYTES { return; }
        self.buf.push(u8::from(stop));
        self.buf[at + 3] = u8::from(nack);
        self.complete = self.buf.len();
    }

    /// Copy whole records into `out`, drain them, and return the byte count.
    fn take(&mut self, out: &mut [u8]) -> usize {
        let limit = self.complete.min(out.len());
        let mut end = 0;
        while end < limit {
            let len = usize::from(u16::from_le_bytes([self.buf[end + 4], self.buf[end + 5]]));
            let record = TXN_HEADER + len + TXN_TRAILER;
            if end + record > limit { break; }
            end += record;
        }
        if end == 0 { return 0; }
        out[..end].copy_from_slice(&self.buf[..end]);
        self.buf.drain(..end);
        self.complete -= end;
        if let Some(at) = &mut self.open { *at -= end; }
        end
    }
}

/// Register-file shadow for one I2C address (`esp32sim_bridge_i2c_regfile_set`).
struct Regfile {
    shadow: Vec<u8>,
    /// Register-address width in bytes (1 or 2).
    reg_width: u8,
    /// Internal register pointer, in `0..space()`; persists across transactions and STOP,
    /// as in the in-tree register devices (`Reg8Device`, `Ft5x06`, `Gt911`).
    ptr: usize,
    /// Register-address bytes consumed so far in the current write transaction.
    addr_seen: u8,
}

impl Regfile {
    /// Address-space size the pointer wraps at (the `u8`/`u16` pointer wrap of
    /// `Reg8Device`/`Gt911` generalized; also the cap on shadow growth).
    fn space(&self) -> usize { if self.reg_width == 1 { 256 } else { 65_536 } }
    fn advance(&self, ptr: usize) -> usize { ptr.wrapping_add(1) & (self.space() - 1) }
}

#[derive(Default)]
struct I2cSlot {
    /// Bytes the guest reads from this device, in order. Empty reads return 0xff.
    /// Only consulted in queue mode; cleared when register-file mode is installed.
    rx: VecDeque<u8>,
    /// Bytes the guest wrote (register pointer and data), bounded by MAX_CAPTURE.
    writes: Vec<u8>,
    /// When set, address and data bytes are NACKed.
    nack: bool,
    /// Register-file mode, when installed; takes precedence over `rx` for reads.
    regfile: Option<Regfile>,
}

#[derive(Default)]
struct SpiSlot {
    /// MISO bytes returned to successive guest transfers, padded with 0xff.
    rx: Vec<u8>,
    /// Next byte of `rx` to hand to the guest (one scripted reply per transfer).
    pos: usize,
    writes: Vec<u8>,
}

#[derive(Default)]
pub struct BridgeState {
    /// (cycle, pin, level); edges without a bus timestamp carry cycle 0.
    edges: VecDeque<(u64, u8, bool)>,
    /// Last output level per GPIO (index = pin), for SPI DC stamping.
    /// Lazily sized to 64 on first use.
    gpio_levels: Vec<bool>,
    /// (host, cs_gpio) -> dc_gpio for per-transaction DC stamping.
    spi_dc: HashMap<(u8, u8), u8>,
    i2c: HashMap<(u8, u8), I2cSlot>,
    spi: HashMap<u8, SpiSlot>,
    /// Controller-observed transactions, framed at the device callbacks the
    /// I2C controller itself invokes (not reconstructed from a byte stream).
    i2c_txns: TxnStream,
    /// One framed stream per GP-SPI host (2 or 3), drained separately.
    spi_txns: HashMap<u8, TxnStream>,
}

impl BridgeState {
    fn lock(state: &Arc<Mutex<Self>>) -> std::sync::MutexGuard<'_, Self> {
        state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn edge(&mut self, cycle: u64, pin: u8, level: bool) {
        if self.edges.len() >= MAX_EDGES { self.edges.pop_front(); }
        self.edges.push_back((cycle, pin, level));
    }
    /// Scripted-queue mode for `key`: replaces the reply bytes and any register file there.
    /// Captured writes and the NACK flag are kept, so `*_take`/`*_nack` stay order-independent.
    fn set_queue(&mut self, key: (u8, u8), data: &[u8]) {
        let slot = self.i2c.entry(key).or_default();
        slot.rx.clear();
        slot.rx.extend(data.iter().copied());
        slot.regfile = None;
    }
    /// Append host MISO bytes for `host` behind any unconsumed tail; the consumed
    /// prefix is dropped. Reactive hosts (exchange taken txns, set replies) rely on
    /// the reply stream staying sequential across batches: replacing the queue here
    /// would discard the unconsumed tail and shift every later byte.
    fn spi_append(&mut self, host: u8, data: &[u8]) {
        let slot = self.spi.entry(host).or_default();
        let drop = slot.pos.min(slot.rx.len());
        if drop > 0 { slot.rx.drain(..drop); slot.pos = 0; }
        slot.rx.extend_from_slice(data);
    }
    /// Next `rx_len` MISO bytes for `host`, padded with 0xff past the supplied tail.
    /// Padded bytes do not advance the cursor, so replies appended later are not skipped.
    fn spi_reply_bytes(&mut self, host: u8, rx_len: usize) -> Option<Vec<u8>> {
        let slot = self.spi.get_mut(&host)?;
        let start = slot.pos.min(slot.rx.len());
        let end = start.saturating_add(rx_len).min(slot.rx.len());
        let mut rx = slot.rx[start..end].to_vec();
        slot.pos = end;
        rx.resize(rx_len, 0xff);
        Some(rx)
    }
    /// Register-file mode for `key`: replaces the reply queue with a shadow seeded from
    /// `data` (index 0 = register 0, truncated at the address space), pointer at register 0.
    fn set_regfile(&mut self, key: (u8, u8), reg_width: u8, data: &[u8]) {
        let space = if reg_width == 1 { 256 } else { 65_536 };
        let slot = self.i2c.entry(key).or_default();
        slot.rx.clear();
        slot.regfile = Some(Regfile { shadow: data[..data.len().min(space)].to_vec(), reg_width, ptr: 0, addr_seen: 0 });
    }
    /// Merge `data` into the installed register-file shadow at `offset`,
    /// preserving the guest-visible pointer/address phase (a host model
    /// refreshing live measurement registers must not reset the pointer
    /// the guest set with its last write). Returns false when no register
    /// file is installed for `key`; the merge is truncated at the space.
    fn update_regfile(&mut self, key: (u8, u8), offset: usize, data: &[u8]) -> bool {
        let Some(slot) = self.i2c.get_mut(&key) else { return false };
        let Some(r) = slot.regfile.as_mut() else { return false };
        let end = offset.saturating_add(data.len()).min(r.space());
        if offset >= end { return true; }
        if r.shadow.len() < end { r.shadow.resize(end, 0); }
        r.shadow[offset..end].copy_from_slice(&data[..end - offset]);
        true
    }
}

struct HostI2cDevice {
    state: Arc<Mutex<BridgeState>>,
    key: (u8, u8),
}

impl I2cDevice for HostI2cDevice {
    // These four callbacks are invoked by the I2C controller at the real
    // address/write/read/STOP command boundaries, so the framed records below
    // are observations of guest transactions, never a byte-pattern guess.
    fn start(&mut self, read: bool) -> bool {
        let mut s = BridgeState::lock(&self.state);
        let nack = s.i2c.get(&self.key).is_some_and(|slot| slot.nack);
        // A write transaction re-arms the register-address phase; the pointer itself
        // persists (the `if !read { first/phase = .. }` of the in-tree register devices).
        if !read {
            if let Some(r) = s.i2c.get_mut(&self.key).and_then(|slot| slot.regfile.as_mut()) { r.addr_seen = 0; }
        }
        s.i2c_txns.finish(false, nack);                   // close a repeated start
        s.i2c_txns.begin(self.key.0, self.key.1, read, nack);
        !nack
    }
    fn write(&mut self, b: u8) -> bool {
        let mut s = BridgeState::lock(&self.state);
        s.i2c_txns.byte(b);
        let Some(slot) = s.i2c.get_mut(&self.key) else { return true };
        if slot.writes.len() < MAX_CAPTURE { slot.writes.push(b); }
        if slot.nack { return false; }                    // captured, but a NACKing device stores nothing
        if let Some(r) = slot.regfile.as_mut() {
            if r.addr_seen < r.reg_width {
                // Width 2 is big-endian (high byte first), as in `Gt911`/`Ov5640`.
                r.ptr = if r.addr_seen == 0 { usize::from(b) } else { (r.ptr << 8) | usize::from(b) };
                r.addr_seen += 1;
            } else {
                if r.ptr >= r.shadow.len() && r.ptr < r.space() { r.shadow.resize(r.ptr + 1, 0); }
                if let Some(cell) = r.shadow.get_mut(r.ptr) { *cell = b; }
                let next = r.advance(r.ptr);
                r.ptr = next;
            }
        }
        true
    }
    fn read(&mut self) -> u8 {
        let mut s = BridgeState::lock(&self.state);
        let b = match s.i2c.get_mut(&self.key) {
            Some(slot) => match slot.regfile.as_mut() {
                // Past the supplied/extended contents a register file reads 0x00, and reads
                // never grow the shadow; queue mode keeps its 0xff empty read.
                Some(r) => { let b = r.shadow.get(r.ptr).copied().unwrap_or(0); let next = r.advance(r.ptr); r.ptr = next; b }
                None => slot.rx.pop_front().unwrap_or(0xff),
            },
            None => 0xff,
        };
        s.i2c_txns.byte(b);
        b
    }
    fn stop(&mut self) {
        let mut s = BridgeState::lock(&self.state);
        let nack = s.i2c.get(&self.key).is_some_and(|slot| slot.nack);
        s.i2c_txns.finish(true, nack);
    }
}

/// A board decorator. Every callback except the ones the bridge owns is forwarded
/// unchanged, so a real board keeps its panel, touch and LEDs when a host opts in.
pub struct BridgeBoard {
    inner: Board,
    state: Arc<Mutex<BridgeState>>,
}

impl BridgeBoard {
    pub fn new(inner: Board, state: Arc<Mutex<BridgeState>>) -> Self { Self { inner, state } }

    fn spi_reply(&self, host: u8, tx: &[u8], rx_len: usize) -> Option<Vec<u8>> {
        self.spi_reply_cs(host, tx, rx_len, None)
    }

    fn spi_reply_cs(&self, host: u8, tx: &[u8], rx_len: usize, cs_gpio: Option<u8>) -> Option<Vec<u8>> {
        let mut s = BridgeState::lock(&self.state);
        if !s.spi.contains_key(&host) { return None; }
        // Stamp the DC level at the exact transfer instant when the host
        // registered a (cs -> dc) mapping: drain-time heuristics misread
        // phases that straddle tick slices (tight cmd/dat sketches).
        let dc_stamp = cs_gpio.and_then(|cs| s.spi_dc.get(&(host, cs)).map(|&dc| s.gpio_levels.get(dc as usize).copied().unwrap_or(false)));
        // One controller USR transfer is one SPI transaction. Record its real
        // boundary (host, requested MISO length, MOSI bytes) before consuming
        // the scripted reply queue.
        let stream = s.spi_txns.entry(host).or_default();
        stream.begin_dc(host, rx_len.min(255) as u8, rx_len > 0, false, dc_stamp);
        for &b in tx { stream.byte(b); }
        stream.finish(true, false);
        {
            let slot = s.spi.get_mut(&host)?;
            let room = MAX_CAPTURE.saturating_sub(slot.writes.len());
            if room > 0 { slot.writes.extend_from_slice(&tx[..tx.len().min(room)]); }
        }
        s.spi_reply_bytes(host, rx_len)
    }
}

impl BoardModel for BridgeBoard {
    fn name(&self) -> &'static str { "host-bridge" }
    fn gpio_changes(&mut self, changes: &[(u8, bool)]) {
        let mut s = BridgeState::lock(&self.state);
        for &(pin, level) in changes {
            s.edge(0, pin, level);
            if (pin as usize) < 64 {
                if s.gpio_levels.len() < 64 { s.gpio_levels.resize(64, false); }
                s.gpio_levels[pin as usize] = level;
            }
        }
        drop(s);
        self.inner.gpio_changes(changes);
    }
    fn gpio_output_at(&mut self, cycle: VirtualCycle, changes: &[(u8, bool)], enabled: u64, output: u64) {
        let mut s = BridgeState::lock(&self.state);
        for &(pin, level) in changes {
            s.edge(cycle, pin, level);
            if (pin as usize) < 64 {
                if s.gpio_levels.len() < 64 { s.gpio_levels.resize(64, false); }
                s.gpio_levels[pin as usize] = level;
            }
        }
        drop(s);
        self.inner.gpio_output_at(cycle, changes, enabled, output);
    }
    fn rmt_frame(&mut self, pin: u8, bits: &[bool]) { self.inner.rmt_frame(pin, bits); }
    fn spi_tx(&mut self, host: u8, data: &[u8]) {
        if self.spi_reply(host, data, 0).is_none() { self.inner.spi_tx(host, data); }
    }
    fn spi_transfer(&mut self, host: u8, tx: &[u8], rx_len: usize) -> Vec<u8> {
        self.spi_reply(host, tx, rx_len).unwrap_or_else(|| self.inner.spi_transfer(host, tx, rx_len))
    }
    fn uses_spi_pins(&self) -> bool {
        self.inner.uses_spi_pins() || !BridgeState::lock(&self.state).spi_dc.is_empty()
    }
    fn spi_transfer_pins(&mut self, host: u8, pins: SpiPins, tx: &[u8], rx_len: usize) -> Vec<u8> {
        // CS asserted = bit set in the low-outputs mask. Pick the lowest
        // registered CS present in the mask (deterministic for shared buses).
        let cs_gpio = {
            let s = BridgeState::lock(&self.state);
            let mut best: Option<u8> = None;
            for &(h, cs) in s.spi_dc.keys() {
                if h == host && (pins.cs >> cs) & 1 == 1 {
                    best = Some(best.map_or(cs, |b| b.min(cs)));
                }
            }
            best
        };
        self.spi_reply_cs(host, tx, rx_len, cs_gpio).unwrap_or_else(|| self.inner.spi_transfer_pins(host, pins, tx, rx_len))
    }
    fn uses_uart_pins(&self) -> bool { self.inner.uses_uart_pins() }
    fn uart_tx(&mut self, cycle: VirtualCycle, route: UartRoute, byte: u8) { self.inner.uart_tx(cycle, route, byte); }
    fn uart_rx(&mut self, cycle: VirtualCycle) -> Vec<UartInput> { self.inner.uart_rx(cycle) }
    fn gpio_events(&self) -> u64 { self.inner.gpio_events() }
    fn i2c_devices(&mut self) -> Vec<(u8, u8, Box<dyn I2cDevice>)> {
        let mut devices = self.inner.i2c_devices();
        let s = BridgeState::lock(&self.state);
        for &key in s.i2c.keys() {
            devices.push((key.0, key.1, Box::new(HostI2cDevice { state: self.state.clone(), key })));
        }
        devices
    }
    fn set_camera_picture(&mut self, p: Picture) -> Result<(), &'static str> { self.inner.set_camera_picture(p) }
    fn camera_frame(&mut self) -> Option<(u32, u32, Arc<Vec<u8>>)> { self.inner.camera_frame() }
    fn camera_preview(&self, w: u32, h: u32) -> Option<Vec<u8>> { self.inner.camera_preview(w, h) }
    fn lcd_frame(&mut self, w: u32, h: u32, rgb565: &[u8]) { self.inner.lcd_frame(w, h, rgb565); }
    fn display(&self) -> Option<(u32, u32, Vec<u16>, u64)> { self.inner.display() }
    fn display_frames(&self) -> u64 { self.inner.display_frames() }
    fn display_version(&self) -> u64 { self.inner.display_version() }
    fn display_quiet_push(&self) -> bool { self.inner.display_quiet_push() }
    fn display_push_hz(&self) -> u64 { self.inner.display_push_hz() }
    fn set_smooth_display(&mut self, on: bool) -> bool { self.inner.set_smooth_display(on) }
    fn set_imu_motion(&mut self, mode: u32) -> bool { self.inner.set_imu_motion(mode) }
    fn imu_motion(&self) -> u32 { self.inner.imu_motion() }
    fn gram(&self) -> Option<(Vec<u16>, usize, usize)> { self.inner.gram() }
    fn leds(&self) -> Option<(&[[u8; 3]], u64)> { self.inner.leds() }
    fn led_grids(&self) -> Vec<(&'static str, &[[u8; 3]], u64)> { self.inner.led_grids() }
    fn touch(&mut self, x: u16, y: u16, down: bool) { self.inner.touch(x, y, down); }
    fn touch_at(&mut self, cycle: VirtualCycle, x: u16, y: u16, down: bool) { self.inner.touch_at(cycle, x, y, down); }
    fn touch_irq(&self) -> Option<(u8, bool)> { self.inner.touch_irq() }
    fn input_levels(&self) -> Vec<(u8, bool)> { self.inner.input_levels() }
    fn pull_downs(&self) -> u64 { self.inner.pull_downs() }
    // The classic bus gates `gpio_output_at` on `uses_gpio_edges`; without this
    // a bare NoBoard would hide the host's LED/output-edge capture.
    fn uses_gpio_edges(&self) -> bool { true }
    fn uses_gpio_waveform(&self) -> bool { self.inner.uses_gpio_waveform() }
    fn next_deadline(&self) -> Option<VirtualCycle> { self.inner.next_deadline() }
    fn advance_to(&mut self, cycle: VirtualCycle) { self.inner.advance_to(cycle); }
    fn released_inputs(&mut self) -> Vec<u8> { self.inner.released_inputs() }
    fn take_edges(&mut self) -> Vec<BoardEdge> {
        let mut edges: Vec<_> = BridgeState::lock(&self.state).edges.iter().map(|&(cycle, pin, level)| BoardEdge { cycle, pin, level }).collect();
        edges.extend(self.inner.take_edges());
        edges
    }
    fn named_pin(&self, name: &str) -> Option<u8> { self.inner.named_pin(name) }
    fn encoder(&self) -> Option<(u8, u8)> { self.inner.encoder() }
    fn report(&self) -> String { self.inner.report() }
    fn gpio_waveform_at(&mut self, cycle: VirtualCycle, routes: PinRoutes<'_>) { self.inner.gpio_waveform_at(cycle, routes); }
    fn camera_frame_with_clock(&mut self, clock: &dyn Fn(u8) -> Option<(f64, u32)>) -> Option<(u32, u32, Arc<Vec<u8>>)> {
        self.inner.camera_frame_with_clock(clock)
    }
    fn advance_inputs_with_clock(&mut self, cycle: VirtualCycle, clock: &dyn Fn(u8) -> Option<(f64, u32)>) {
        self.inner.advance_inputs_with_clock(cycle, clock);
    }
    fn camera_dvp_pins(&self) -> Option<[u8; 11]> { self.inner.camera_dvp_pins() }
    fn camera_frame_start(&mut self, claim: bool) -> Option<VirtualCycle> { self.inner.camera_frame_start(claim) }
    fn invalidate_camera_frame_start(&mut self) { self.inner.invalidate_camera_frame_start(); }
    fn set_camera_jpeg(&mut self, jpeg: Jpeg) -> Result<(), JpegError> { self.inner.set_camera_jpeg(jpeg) }
    fn camera_frame_is_jpeg(&self) -> bool { self.inner.camera_frame_is_jpeg() }
}

/// Shared handle used by the exports below and stored on `Emu`.
pub type Shared = Arc<Mutex<BridgeState>>;
pub fn new_state() -> Shared { Arc::new(Mutex::new(BridgeState::default())) }
pub fn board(inner: Board, state: &Shared) -> Board { Box::new(BridgeBoard::new(inner, state.clone())) }

fn state<'a>(e: *mut Emu) -> Option<std::sync::MutexGuard<'a, BridgeState>> {
    // SAFETY: the ABI caller guarantees a live, exclusively borrowed emulator.
    let emu = unsafe { &*e };
    emu.bridge.as_ref().map(BridgeState::lock)
}

/// Drive a GPIO input directly (no inversion, unlike the page's `btn` message).
/// 0 on success, 1 if this emulator was not created with `esp32sim_new_bridge`.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_gpio_set(e: *mut Emu, pin: u32, level: u32) -> u32 {
    if pin > 255 { return 1; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    emu.m.bus().gpio_set_input(pin as u8, level != 0);
    *emu.m.bus().irq_dirty() = true;
    0
}

/// Schedule host GPIO levels at exact emulated cycles (additive one-wire reply ABI).
/// Each 10-byte record is `u64le cycle, u8 pin, u8 level`. Only records strictly
/// after the current cycle are accepted; the count of accepted records is
/// returned. This is the same script timeline the CLI uses for `gpio`, so a
/// bit-banged DHT22 answer can be placed at microsecond offsets from the
/// guest's start edge instead of at a host-tick boundary.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `cap` bytes for the duration of this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_gpio_schedule(e: *mut Emu, ptr: *const u8, cap: u32) -> u32 {
    if !cap.is_multiple_of(10) { return 0; }
    let emu = unsafe { &mut *e };
    let raw = unsafe { super::bytes(ptr, cap as usize) };
    let now = emu.m.bus().cycles();
    let mut events = Vec::new();
    for rec in raw.as_chunks::<10>().0 {
        let at = u64::from_le_bytes([rec[0], rec[1], rec[2], rec[3], rec[4], rec[5], rec[6], rec[7]]);
        let pin = rec[8];
        if at <= now { continue; }
        events.push((at, pin, rec[9] != 0));
    }
    emu.m.schedule_gpio(&events) as u32
}

/// Release a host drive, restoring the chip's pad resolution.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_gpio_release(e: *mut Emu, pin: u32) -> u32 {
    if pin > 255 { return 1; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    emu.m.bus().gpio_release_input(pin as u8);
    *emu.m.bus().irq_dirty() = true;
    0
}

/// Programmed GPIO state: bit 0 = input level, bit 1 = output latch, bit 2 = output
/// enable, bit 3 = pull-up, bit 4 = pull-down. -1 for an unsupported pin.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_gpio_get(e: *mut Emu, pin: u32) -> i32 {
    if pin > 255 { return -1; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    let bus = emu.m.bus();
    let mut out = 0i32;
    if bus.gpio_input() & (1u64 << pin) != 0 { out |= 1; }
    match bus.gpio_state(pin as u8) {
        Some(s) => {
            if s.output { out |= 2; }
            if s.output_enable { out |= 4; }
            if s.pull_up { out |= 8; }
            if s.pull_down { out |= 16; }
            out
        }
        None => -1,
    }
}

/// Drain captured GPIO output edges into `ptr`. Each record is 16 bytes:
/// `u64le cycle, u8 pin, u8 level, 6 reserved`. Returns the number of records
/// written (up to `cap`); further records remain for the next call.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_gpio_take(e: *mut Emu, ptr: *mut u8, cap: u32) -> u32 {
    let Some(mut s) = state(e) else { return 0 };
    // SAFETY: the caller supplies a writable buffer of at least cap*16 bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, (cap as usize).saturating_mul(16)) };
    let n = s.edges.len().min(cap as usize);
    for (i, &(cycle, pin, level)) in s.edges.iter().take(n).enumerate() {
        out[i * 16..i * 16 + 8].copy_from_slice(&cycle.to_le_bytes());
        out[i * 16 + 8] = pin;
        out[i * 16 + 9] = u8::from(level);
    }
    s.edges.drain(..n);
    n as u32
}

/// Set the bytes an I2C device at (`bus`, `addr`) returns to guest reads. The
/// bus's device list is refreshed immediately when the machine has not booted
/// yet; changing the reply bytes after boot is safe, attaching a new address
/// after boot is not. Calling this for an address in register-file mode switches
/// it back to queue mode (the shadow is discarded). 0 on success.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_set(e: *mut Emu, bus: u32, addr: u32, ptr: *const u8, len: usize) -> u32 {
    if bus > 255 || addr > 127 { return 1; }
    // SAFETY: the ABI caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    let Some(shared) = emu.bridge.clone() else { return 1 };
    // SAFETY: the caller supplies a readable buffer of `len` bytes.
    let data = unsafe { bytes(ptr, len) };
    {
        let mut s = BridgeState::lock(&shared);
        s.set_queue((bus as u8, addr as u8), data);
    }
    // `attach_board_devices` already ran at create, so refresh the device list
    // now that a new address exists. After boot this would disturb live devices.
    if !emu.booted { emu.m.attach_devices(); }
    0
}

/// Install a register-file I2C device at (`bus`, `addr`) whose registers initially
/// hold `ptr[0..len]` (index 0 = register 0): the opt-in alternative to the scripted
/// reply queue of `esp32sim_bridge_i2c_set`, for firmware that reads ID/config
/// registers by address. Replaces any device mode previously set for the address.
///
/// Semantics mirror the in-tree register devices (`Reg8Device` in `esp-periph`,
/// `Ft5x06`/`Gt911`/`Ov5640`): the first `reg_width` bytes of a write transaction set
/// the internal register pointer — most-significant byte first when `reg_width` is 2
/// (big-endian, as `Gt911`/`Ov5640` decode it) — and later bytes write the shadow at
/// the pointer, auto-incrementing. The pointer persists across STOP and repeated
/// starts; only a write transaction's address bytes move it. Reads return the shadow
/// from the pointer, auto-incrementing and wrapping at the address space (256
/// registers for width 1, 65536 for width 2). Reads past the supplied or extended
/// contents return 0x00 (not queue mode's 0xff) and never grow the shadow; a write
/// past the contents extends it with 0x00 up to the address space, and initial
/// contents longer than the address space are truncated to it.
///
/// Mode precedence is last `_set` wins per address: installing a register file here
/// discards the scripted queue (and `esp32sim_bridge_i2c_set` discards the shadow),
/// so a register-file address never reads queue bytes. Captured writes
/// (`esp32sim_bridge_i2c_take` and txn framing) and the `esp32sim_bridge_i2c_nack`
/// flag behave the same in both modes and survive a mode switch; while NACK is set,
/// writes are still captured but change neither shadow nor pointer. Like
/// `esp32sim_bridge_i2c_set`, a new address attaches only before boot (the device
/// list is refreshed immediately when the machine has not booted yet).
///
/// Returns 0 on success, 1 if this emulator was not created with
/// `esp32sim_new_bridge`, 2 on bad arguments: a null `ptr`, `len` of 0 or over
/// 65536, `reg_width` other than 1 or 2, `bus` over 255 or `addr` over 127.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_regfile_set(e: *mut Emu, bus: u32, addr: u32, reg_width: u32, ptr: *const u8, len: usize) -> u32 {
    if bus > 255 || addr > 127 || !(1..=2).contains(&reg_width) || len == 0 || len > 65_536 || ptr.is_null() { return 2; }
    // SAFETY: the ABI caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    let Some(shared) = emu.bridge.clone() else { return 1 };
    // SAFETY: the caller supplies a readable buffer of `len` bytes.
    let data = unsafe { bytes(ptr, len) };
    {
        let mut s = BridgeState::lock(&shared);
        s.set_regfile((bus as u8, addr as u8), reg_width as u8, data);
    }
    // Same refresh as `esp32sim_bridge_i2c_set`: the new address joins the bus's
    // device list now; after boot this would disturb live devices.
    if !emu.booted { emu.m.attach_devices(); }
    0
}

/// Merge fresh bytes into an installed register-file shadow at `offset`
/// without resetting its pointer (see `BridgeState::update_regfile`).
/// Returns 0 on success, 1 if this emulator was not created with
/// `esp32sim_new_bridge`, 2 on bad arguments (null `ptr`, `len` 0 or over
/// 65536, `bus` over 255, `addr` over 127, `offset` at/past the address
/// space), 3 when no register file is installed for (`bus`, `addr`).
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_regfile_update(e: *mut Emu, bus: u32, addr: u32, offset: u32, ptr: *const u8, len: usize) -> u32 {
    if bus > 255 || addr > 127 || len == 0 || len > 65_536 || ptr.is_null() { return 2; }
    // SAFETY: the caller guarantees exclusive access to a live emulator.
    let emu = unsafe { &mut *e };
    let Some(shared) = emu.bridge.clone() else { return 1 };
    // SAFETY: the caller supplies a readable buffer of `len` bytes.
    let data = unsafe { bytes(ptr, len) };
    let mut s = BridgeState::lock(&shared);
    let Some(slot) = s.i2c.get(&(bus as u8, addr as u8)) else { return 3 };
    let space = slot.regfile.as_ref().map(|r| r.space()).unwrap_or(0);
    if space == 0 { return 3; }
    if (offset as usize) >= space { return 2; }
    if s.update_regfile((bus as u8, addr as u8), offset as usize, data) { 0 } else { 3 }
}

/// Drain bytes the guest wrote to a bridged I2C device into `ptr`.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_take(e: *mut Emu, bus: u32, addr: u32, ptr: *mut u8, cap: u32) -> u32 {
    let Some(mut s) = state(e) else { return 0 };
    let Some(slot) = s.i2c.get_mut(&(bus as u8, addr as u8)) else { return 0 };
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, cap as usize) };
    let n = slot.writes.len().min(out.len());
    out[..n].copy_from_slice(&slot.writes[..n]);
    slot.writes.drain(..n);
    n as u32
}

/// Drain controller-framed I2C transactions into `ptr`. Returns the number of
/// BYTES written (0 with no bridge or no complete record); whole records only,
/// so a record larger than `cap` stays queued until the caller passes a larger
/// buffer. Record layout is documented on `TxnStream` above. 0 on a null state.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_txn_take(e: *mut Emu, ptr: *mut u8, cap: u32) -> u32 {
    if cap == 0 { return 0; }
    let Some(mut s) = state(e) else { return 0 };
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, cap as usize) };
    s.i2c_txns.take(out) as u32
}

/// Append MISO bytes a GP-SPI host (2 or 3) returns, behind any unconsumed tail
/// (see `BridgeState::spi_append`). 0 on success.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_spi_set(e: *mut Emu, host: u32, ptr: *const u8, len: usize) -> u32 {
    if host != 2 && host != 3 { return 1; }
    let Some(mut s) = state(e) else { return 1 };
    // SAFETY: the caller supplies a readable buffer of `len` bytes.
    let data = unsafe { bytes(ptr, len) };
    s.spi_append(host as u8, data);
    0
}

/// Register the DC GPIO for SPI transfers under (`host`, `cs_gpio`): every
/// subsequent transaction record for that chip-select carries flag bit4
/// (stamped) + bit3 (DC level at the transfer instant), letting hosts
/// attribute command vs data exactly instead of drain-time heuristics.
/// `dc_gpio` >= 64 clears the mapping. 0 on success, 1 on bad arguments or
/// an emulator not created with `esp32sim_new_bridge`.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_spi_dc_set(e: *mut Emu, host: u32, cs_gpio: u32, dc_gpio: u32) -> u32 {
    if !(host == 2 || host == 3) || cs_gpio >= 64 { return 1; }
    let Some(mut s) = state(e) else { return 1 };
    if dc_gpio >= 64 {
        s.spi_dc.remove(&(host as u8, cs_gpio as u8));
    } else {
        s.spi_dc.insert((host as u8, cs_gpio as u8), dc_gpio as u8);
    }
    0
}

/// Drain MOSI bytes the guest sent on a bridged GP-SPI host.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// pointer arguments must be readable / writable for the length or capacity
/// stated above.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_spi_take(e: *mut Emu, host: u32, ptr: *mut u8, cap: u32) -> u32 {
    let Some(mut s) = state(e) else { return 0 };
    let Some(slot) = s.spi.get_mut(&(host as u8)) else { return 0 };
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, cap as usize) };
    let n = slot.writes.len().min(out.len());
    out[..n].copy_from_slice(&slot.writes[..n]);
    slot.writes.drain(..n);
    n as u32
}

/// Drain controller-framed GP-SPI transfers on `host` (2 or 3) into `ptr`.
/// Returns the number of BYTES written; same record layout as the I2C stream,
/// with `bus` = host, `addr` = requested MISO byte count, `data` = MOSI bytes.
/// One record per controller USR transfer, not a concatenation across transfers.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_spi_txn_take(e: *mut Emu, host: u32, ptr: *mut u8, cap: u32) -> u32 {
    if cap == 0 || (host != 2 && host != 3) { return 0; }
    let Some(mut s) = state(e) else { return 0 };
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, cap as usize) };
    s.spi_txns.entry(host as u8).or_default().take(out) as u32
}

/// Select ACK (0) or NACK (1) for a bridged I2C device. 0 on success.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2c_nack(e: *mut Emu, bus: u32, addr: u32, nack: u32) -> u32 {
    if bus > 255 || addr > 127 { return 1; }
    let Some(mut s) = state(e) else { return 1 };
    s.i2c.entry((bus as u8, addr as u8)).or_default().nack = nack != 0;
    0
}

/// Routed PWM frequency in Hz at a GPIO, or -1 when there is no running snapshot.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_pwm_hz(e: *mut Emu, pin: u32) -> f64 {
    if pin > 255 { return -1.0; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    emu.m.bus().pwm_output(pin as u8).map_or(-1.0, |(hz, _)| hz)
}

/// Routed PWM duty in 0..65535 at a GPIO, or `u32::MAX` when there is no snapshot.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_pwm_duty(e: *mut Emu, pin: u32) -> u32 {
    if pin > 255 { return u32::MAX; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    emu.m.bus().pwm_output(pin as u8).map_or(u32::MAX, |(_, duty)| duty)
}

/// Supply a post-attenuation 12-bit ADC count (0..4095) for a pad. 0 on success.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_adc_set(e: *mut Emu, pin: u32, raw: u32) -> u32 {
    if pin > 255 || raw > 4095 { return 1; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    if emu.m.bus().adc_set_raw(pin as u8, raw as u16) { 0 } else { 1 }
}

/// Last ADC conversion: `(generation << 16) | raw`, or `u64::MAX` for an unsupported pad.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_adc_get(e: *mut Emu, pin: u32) -> u64 {
    if pin > 255 { return u64::MAX; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    emu.m.bus().adc_observation(pin as u8).map_or(u64::MAX, |o| ((o.generation & 0xffff_ffff) << 16) | u64::from(o.raw))
}

/// Push stereo i16le frames to an I2S input port. Returns frames accepted,
/// or `u32::MAX` for an unsupported port or a length not divisible by four.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2s_pcm(e: *mut Emu, port: u32, ptr: *const u8, len: usize) -> u32 {
    if !len.is_multiple_of(4) { return u32::MAX; }
    // SAFETY: the caller supplies a readable buffer of `len` bytes.
    let data = unsafe { bytes(ptr, len) };
    let frames: Vec<[i16; 2]> = data.as_chunks::<4>().0.iter()
        .map(|c| [i16::from_le_bytes([c[0], c[1]]), i16::from_le_bytes([c[2], c[3]])]).collect();
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    match emu.m.bus().i2s_input(port as usize) { Some(src) => src.push(&frames) as u32, None => u32::MAX }
}

/// Snapshot the engine's captured I2S TX samples (i16le, left channel of
/// whichever port has produced frames) into `ptr`. Returns the number of
/// i16 samples written, capped at `cap / 2` — zero on chips whose bus does
/// not record TX PCM (C3/C6). The snapshot is cumulative; hosts that feed a
/// component once per tick should drain only samples beyond the last count.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2s_take(e: *mut Emu, port: u32, ptr: *mut u8, cap: u32) -> u32 {
    if cap < 2 || port > 1 { return 0; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    let (pcm, _rate) = emu.m.bus().audio();
    let n = pcm.len().min(cap as usize / 2);
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, n * 2) };
    for (i, sample) in pcm.iter().take(n).enumerate() {
        out[i * 2..i * 2 + 2].copy_from_slice(&sample.to_le_bytes());
    }
    n as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn txn_stream_frames_address_rw_bytes_and_stop() {
        let mut s = TxnStream::default();
        s.begin(0, 0x3c, false, false);
        for b in [0x00, 0xaf, 0xd5] { s.byte(b); }
        s.finish(true, false);
        s.begin(0, 0x3c, true, false);
        for b in [0x5a, 0xa5] { s.byte(b); }
        s.finish(true, false);
        let mut out = [0u8; 64];
        assert_eq!(s.take(&mut out), 12 + 11);
        // write record: bus 0, addr 0x3c, rw 0, nack 0, len 3, seq 1, data, STOP
        assert_eq!(&out[..8], &[0, 0x3c, 0, 0, 3, 0, 1, 0]);
        assert_eq!(&out[8..11], &[0x00, 0xaf, 0xd5]);
        assert_eq!(out[11], 1);
        assert_eq!(&out[12..18], &[0, 0x3c, 1, 0, 2, 0]);
        assert_eq!(&out[20..22], &[0x5a, 0xa5]);
        assert_eq!(out[22], 1);
        assert_eq!(s.take(&mut out), 0);
    }

    #[test]
    fn txn_stream_never_splits_a_record_and_keeps_open_records() {
        let mut s = TxnStream::default();
        s.begin(2, 4, false, false);
        for b in [1, 2, 3, 4] { s.byte(b); }
        s.finish(true, false);
        // An un-STOPped repeated start stays out of `take` until it closes.
        s.begin(2, 4, false, false);
        s.byte(9);
        let mut small = [0u8; 12];
        assert_eq!(s.take(&mut small), 0);
        s.finish(false, true);                          // repeated start, NACK
        let mut out = [0u8; 32];
        assert_eq!(s.take(&mut out), 13 + 10);
        assert_eq!(out[12], 1);
        assert_eq!(&out[13..17], &[2, 4, 0, 1]);
        assert_eq!(out[21], 9);
        assert_eq!(out[22], 0);                          // no STOP
        assert_eq!(s.take(&mut out), 0);
    }

    fn reg_device(state: &Shared) -> HostI2cDevice {
        HostI2cDevice { state: state.clone(), key: (0, 0x42) }
    }
    fn install_regfile(state: &Shared, reg_width: u8, data: &[u8]) {
        BridgeState::lock(state).set_regfile((0, 0x42), reg_width, data);
    }
    fn write_reg(d: &mut HostI2cDevice, reg: &[u8], data: &[u8]) {
        assert!(d.start(false));
        for &b in reg.iter().chain(data) { assert!(d.write(b)); }
        d.stop();
    }
    fn read_reg(d: &mut HostI2cDevice, reg: &[u8], n: usize) -> Vec<u8> {
        assert!(d.start(false));
        for &b in reg { assert!(d.write(b)); }
        assert!(d.start(true));
        (0..n).map(|_| d.read()).collect()
    }

    #[test]
    fn regfile_write_then_readback_shadow() {
        let state = new_state();
        install_regfile(&state, 1, &[0x10, 0x20, 0x30, 0x40]);
        let mut d = reg_device(&state);
        assert_eq!(read_reg(&mut d, &[0], 2), [0x10, 0x20], "initial contents by register");
        write_reg(&mut d, &[2], &[0xEE]);
        assert_eq!(read_reg(&mut d, &[2], 2), [0xEE, 0x40]);
        // Captured writes still see the register-address byte and the data byte.
        let s = BridgeState::lock(&state);
        assert_eq!(s.i2c[&(0, 0x42)].writes, [0, 2, 0xEE, 2]);
    }

    #[test]
    fn regfile_pointer_persists_across_stop_and_start() {
        let state = new_state();
        install_regfile(&state, 1, &[0xa0, 0xa1, 0xa2, 0xa3]);
        let mut d = reg_device(&state);
        assert!(d.start(false));
        assert!(d.write(1));
        d.stop();
        assert!(d.start(true));
        assert_eq!(d.read(), 0xa1);
        assert_eq!(d.read(), 0xa2);
        d.stop();
        // A bare read transaction continues where the pointer stopped.
        assert!(d.start(true));
        assert_eq!(d.read(), 0xa3);
    }

    #[test]
    fn regfile_update_merges_without_resetting_pointer() {
        let state = new_state();
        install_regfile(&state, 1, &[0xa0, 0xa1, 0xa2, 0xa3]);
        let mut d = reg_device(&state);
        // Guest sets the pointer to register 2 and reads one byte.
        assert!(d.start(false));
        assert!(d.write(2));
        d.stop();
        assert!(d.start(true));
        assert_eq!(d.read(), 0xa2);
        // Host refreshes registers 0..2 (live measurements) mid-stream:
        // the pointer (now at 3) and the guest phase must survive.
        assert!(BridgeState::lock(&state).update_regfile((0, 0x42), 0, &[0xb0, 0xb1, 0xb2]));
        assert_eq!(d.read(), 0xa3, "pointer preserved across host refresh");
        d.stop();
        assert_eq!(read_reg(&mut d, &[0], 3), [0xb0, 0xb1, 0xb2]);
        // No register file installed -> update reports false.
        assert!(!BridgeState::lock(&state).update_regfile((0, 0x43), 0, &[1]));
    }

    #[test]
    fn regfile_two_byte_address_is_big_endian() {
        let state = new_state();
        let mut shadow = [0u8; 512];
        shadow[1] = 0xaa;
        shadow[0x100] = 0xbb;
        install_regfile(&state, 2, &shadow);
        let mut d = reg_device(&state);
        // 0x0100 sent high byte first (Gt911/Ov5640 order); little-endian would land on 0x0001.
        assert_eq!(read_reg(&mut d, &[0x01, 0x00], 1), [0xbb]);
        write_reg(&mut d, &[0x01, 0x00], &[0x5c]);
        assert_eq!(read_reg(&mut d, &[0x01, 0x00], 1), [0x5c]);
        assert_eq!(read_reg(&mut d, &[0x00, 0x01], 1), [0xaa]);
    }

    #[test]
    fn regfile_read_past_end_is_zero_and_write_extends_the_shadow() {
        let state = new_state();
        install_regfile(&state, 1, &[1, 2, 3]);
        let mut d = reg_device(&state);
        assert_eq!(read_reg(&mut d, &[0], 5), [1, 2, 3, 0, 0]);
        write_reg(&mut d, &[5], &[0x77]);
        assert_eq!(read_reg(&mut d, &[3], 4), [0, 0, 0x77, 0]);
    }

    #[test]
    fn regfile_pointer_wraps_at_the_address_space() {
        let state = new_state();
        install_regfile(&state, 1, &[0xa0, 0xa1]);
        let mut d = reg_device(&state);
        assert!(d.start(false));
        assert!(d.write(0xff));
        assert!(d.write(0xee));
        assert!(d.start(true));
        assert_eq!(d.read(), 0xa0, "the data write at 0xff wrapped the pointer to register 0");
    }

    #[test]
    fn regfile_nack_nacks_and_leaves_the_shadow_and_pointer_alone() {
        let state = new_state();
        install_regfile(&state, 1, &[0xa0, 0xa1, 0xa2]);
        let mut d = reg_device(&state);
        write_reg(&mut d, &[1], &[]);
        BridgeState::lock(&state).i2c.entry((0, 0x42)).or_default().nack = true;
        assert!(!d.start(false));
        assert!(!d.write(0));
        assert!(!d.write(0xee));
        assert!(!d.start(true));
        BridgeState::lock(&state).i2c.entry((0, 0x42)).or_default().nack = false;
        assert!(d.start(true));
        assert_eq!(d.read(), 0xa1, "the nacked write moved neither pointer nor shadow");
    }

    #[test]
    fn regfile_and_queue_modes_replace_each_other_per_address() {
        let state = new_state();
        let mut d = reg_device(&state);
        BridgeState::lock(&state).set_queue((0, 0x42), &[0xde, 0xad]);
        assert!(d.start(true));
        assert_eq!(d.read(), 0xde);
        install_regfile(&state, 1, &[0x11, 0x22]);
        assert_eq!(read_reg(&mut d, &[0], 3), [0x11, 0x22, 0], "the queued 0xad is not consulted");
        BridgeState::lock(&state).set_queue((0, 0x42), &[0x99]);
        assert!(d.start(true));
        assert_eq!(d.read(), 0x99, "back in queue mode");
        assert_eq!(d.read(), 0xff, "an empty queue still reads 0xff");
    }

    #[test]
    fn spi_append_keeps_the_unconsumed_tail_ahead_of_new_replies() {
        let mut s = BridgeState::default();
        s.spi_append(2, &[1, 2, 3, 4]);
        assert_eq!(s.spi_reply_bytes(2, 2), Some(vec![1, 2]));
        s.spi_append(2, &[5, 6]);
        assert_eq!(s.spi_reply_bytes(2, 3), Some(vec![3, 4, 5]), "the old tail precedes the appended bytes");
        assert_eq!(s.spi_reply_bytes(2, 4), Some(vec![6, 0xff, 0xff, 0xff]), "past the tail reads 0xff");
        s.spi_append(2, &[7]);
        assert_eq!(s.spi_reply_bytes(2, 2), Some(vec![7, 0xff]), "padding did not consume the appended byte");
        assert_eq!(s.spi_reply_bytes(3, 1), None, "an untouched host has no slot");
    }
}
