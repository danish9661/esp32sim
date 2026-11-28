//! Optional host-controlled device bridge for the browser ABI (OpenHW experiment).
//!
//! Installed only by `esp32sim_new_bridge`, before boot. With the stock `esp32sim_new`
//! nothing here runs and no exported symbol changes the existing machine. The bridge
//! wraps a `BoardModel`, so it needs no chip-crate or `esp-soc` changes: I2C replies and
//! GP-SPI MISO are supplied through the board callbacks the S3/C3/C6 buses already make.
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

#[derive(Default)]
struct I2cSlot {
    /// Bytes the guest reads from this device, in order. Empty reads return 0xff.
    rx: VecDeque<u8>,
    /// Bytes the guest wrote (register pointer and data), bounded by MAX_CAPTURE.
    writes: Vec<u8>,
    /// When set, address and data bytes are NACKed.
    nack: bool,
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
    i2c: HashMap<(u8, u8), I2cSlot>,
    spi: HashMap<u8, SpiSlot>,
}

impl BridgeState {
    fn lock(state: &Arc<Mutex<Self>>) -> std::sync::MutexGuard<'_, Self> {
        state.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn edge(&mut self, cycle: u64, pin: u8, level: bool) {
        if self.edges.len() >= MAX_EDGES { self.edges.pop_front(); }
        self.edges.push_back((cycle, pin, level));
    }
}

struct HostI2cDevice {
    state: Arc<Mutex<BridgeState>>,
    key: (u8, u8),
}

impl I2cDevice for HostI2cDevice {
    fn start(&mut self, _read: bool) -> bool {
        !BridgeState::lock(&self.state).i2c.get(&self.key).is_some_and(|slot| slot.nack)
    }
    fn write(&mut self, b: u8) -> bool {
        let mut s = BridgeState::lock(&self.state);
        match s.i2c.get_mut(&self.key) {
            Some(slot) => {
                if slot.writes.len() < MAX_CAPTURE { slot.writes.push(b); }
                !slot.nack
            }
            None => true,
        }
    }
    fn read(&mut self) -> u8 {
        let mut s = BridgeState::lock(&self.state);
        s.i2c.get_mut(&self.key).and_then(|slot| slot.rx.pop_front()).unwrap_or(0xff)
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
        let mut s = BridgeState::lock(&self.state);
        let slot = s.spi.get_mut(&host)?;
        let room = MAX_CAPTURE.saturating_sub(slot.writes.len());
        if room > 0 { slot.writes.extend_from_slice(&tx[..tx.len().min(room)]); }
        let start = slot.pos.min(slot.rx.len());
        let end = start.saturating_add(rx_len).min(slot.rx.len());
        let mut rx = slot.rx[start..end].to_vec();
        slot.pos = start.saturating_add(rx_len);
        rx.resize(rx_len, 0xff);
        Some(rx)
    }
}

impl BoardModel for BridgeBoard {
    fn name(&self) -> &'static str { "host-bridge" }
    fn gpio_changes(&mut self, changes: &[(u8, bool)]) {
        let mut s = BridgeState::lock(&self.state);
        for &(pin, level) in changes { s.edge(0, pin, level); }
        drop(s);
        self.inner.gpio_changes(changes);
    }
    fn gpio_output_at(&mut self, cycle: VirtualCycle, changes: &[(u8, bool)], enabled: u64, output: u64) {
        let mut s = BridgeState::lock(&self.state);
        for &(pin, level) in changes { s.edge(cycle, pin, level); }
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
    fn uses_spi_pins(&self) -> bool { self.inner.uses_spi_pins() }
    fn spi_transfer_pins(&mut self, host: u8, pins: SpiPins, tx: &[u8], rx_len: usize) -> Vec<u8> {
        self.spi_reply(host, tx, rx_len).unwrap_or_else(|| self.inner.spi_transfer_pins(host, pins, tx, rx_len))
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
/// after boot is not. 0 on success.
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
        let slot = s.i2c.entry((bus as u8, addr as u8)).or_default();
        slot.rx.clear();
        slot.rx.extend(data.iter().copied());
    }
    // `attach_board_devices` already ran at create, so refresh the device list
    // now that a new address exists. After boot this would disturb live devices.
    if !emu.booted { emu.m.attach_devices(); }
    0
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

/// Set the MISO bytes a GP-SPI host (2 or 3) returns. 0 on success.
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
    let slot = s.spi.entry(host as u8).or_default();
    slot.rx.clear();
    slot.rx.extend_from_slice(data);
    slot.pos = 0;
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
