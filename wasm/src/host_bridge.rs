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


/// Synchronous SPI slave kinds registerable via
/// `esp32sim_bridge_spi_slave_set`. Values are the ABI `kind` numbers.
pub const SPI_SLAVE_MFRC522: u32 = 1;
pub const SPI_SLAVE_NRF24: u32 = 2;
pub const SPI_SLAVE_CC1101: u32 = 3;
pub const SPI_SLAVE_MCP3008: u32 = 4;
pub const SPI_SLAVE_SD: u32 = 5;

#[derive(Default)]
struct SdState {
    image: Vec<u8>,
    idle: bool,
    out: VecDeque<u8>,
    cmd: Vec<u8>,
    phase: u8, // 0 cmd, 1 write-token, 2 write-data
    wdata: Vec<u8>,
    waddr: u32,
}

fn crc16_sd(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

fn crc_a_mfrc(data: &[u8]) -> [u8; 2] {
    let mut crc: u16 = 0x6363;
    for &b in data {
        crc ^= b as u16;
        for _ in 0..8 {
            if crc & 1 != 0 { crc = (crc >> 1) ^ 0x8408; } else { crc >>= 1; }
        }
    }
    [(crc & 0xff) as u8, (crc >> 8) as u8]
}

struct SpiSlave {
    kind: u32,
    regs: Vec<u8>,
    fifo_in: VecDeque<u8>,
    fifo_out: VecDeque<u8>,
    transceive_active: bool,
    idx: usize,
    dbg_sd: u32,
    cs_was_asserted: bool,
    addr_byte: u8,
    cmd: u8,
    status_bits: u8,
    payload: Vec<u8>,
    marcstate: u8,
    cc_ptr: usize,
    ain_volts: [f32; 8],
    vref: f32,
    mcp_code: u16,
    sd: Option<Box<SdState>>,
}

impl SpiSlave {
    fn new(kind: u32, cfg: &[u8]) -> Self {
        let mut s = SpiSlave {
            kind,
            regs: vec![0; 128], // MFRC UID shadow lives at 0x40..0x43 (past the 6-bit reg space)
            fifo_in: VecDeque::new(),
            fifo_out: VecDeque::new(),
            transceive_active: false,
            idx: 0,
            dbg_sd: 0,
            cs_was_asserted: false,
            addr_byte: 0,
            cmd: 0,
            status_bits: 0,
            payload: Vec::new(),
            marcstate: 0x01,
            cc_ptr: 0,
            ain_volts: [0.0, 1.0, 2.0, 3.0, 4.0, 1.5, 2.5, 3.5],
            vref: 5.0,
            mcp_code: 0,
            sd: None,
        };
        match kind {
            SPI_SLAVE_MFRC522 => {
                s.regs[0x37] = 0x92; // VersionReg
                if cfg.len() >= 4 {
                    // UID supplied via cfg is mirrored through fifo responses
                    // computed in mfrc_transceive from the default DEADBEEF;
                    // cfg UID overrides below in fifo_uid().
                    s.regs[0x40] = cfg[0];
                    s.regs[0x41] = cfg[1];
                    s.regs[0x42] = cfg[2];
                    s.regs[0x43] = cfg[3];
                }
            }
            SPI_SLAVE_NRF24 => {
                s.regs[0x00] = 0x08; // CONFIG
                s.regs[0x01] = 0x3F; // EN_AA
                s.regs[0x02] = 0x03; // EN_RXADDR
                s.regs[0x03] = 0x03; // SETUP_AW
                s.regs[0x04] = 0x03; // SETUP_RETR
                s.regs[0x05] = 0x02; // RF_CH
                s.regs[0x06] = 0x0E; // RF_SETUP
                for i in 0x0A..0x0F { s.regs[i] = 0xE7; }
                s.regs[0x0B] = 0xC2;
                s.regs[0x0C] = 0xC3;
                s.regs[0x0D] = 0xC4;
                s.regs[0x0E] = 0xC5;
                s.regs[0x0F] = 0xC6;
                for i in 0x10..0x15 { s.regs[i] = 0xE7; }
                s.regs[0x17] = 0x11; // FIFO_STATUS TX_EMPTY|RX_EMPTY
                s.status_bits = 0x0E;
            }
            SPI_SLAVE_CC1101 => {
                // Datasheet reset defaults for the registers guest libraries
                // read back during init (Elechouse-style flows).
                let defaults: [(usize, u8); 12] = [
                    (0x00, 0x06), (0x01, 0x00), (0x08, 0x3F), (0x09, 0x13),
                    (0x0A, 0x26), (0x0B, 0x16), (0x0E, 0x58), (0x12, 0x00),
                    (0x18, 0x16), (0x19, 0x6F), (0x1B, 0x43), (0x23, 0x59),
                ];
                for (r, v) in defaults { s.regs[r] = v; }
            }
            SPI_SLAVE_MCP3008 => {
                if cfg.len() >= 36 {
                    let f = |i: usize| f32::from_le_bytes([cfg[i * 4], cfg[i * 4 + 1], cfg[i * 4 + 2], cfg[i * 4 + 3]]);
                    s.vref = f(0);
                    for i in 0..8 { s.ain_volts[i] = f(i + 1); }
                }
            }
            SPI_SLAVE_SD => {
                s.sd = Some(Box::new(SdState {
                    image: vec![0u8; 8 << 20],
                    idle: false,
                    out: VecDeque::new(),
                    cmd: Vec::new(),
                    phase: 0,
                    wdata: Vec::new(),
                    waddr: 0,
                }));
            }
            _ => {}
        }
        s
    }

    fn mfrc_uid(&self) -> [u8; 4] {
        if self.kind == SPI_SLAVE_MFRC522 && self.regs.len() > 0x43 && (self.regs[0x40] != 0 || self.regs[0x41] != 0 || self.regs[0x42] != 0 || self.regs[0x43] != 0) {
            [self.regs[0x40], self.regs[0x41], self.regs[0x42], self.regs[0x43]]
        } else {
            [0xDE, 0xAD, 0xBE, 0xEF]
        }
    }

    fn mfrc_transceive(&mut self) {
        let queued: Vec<u8> = self.fifo_in.drain(..).collect();
        self.fifo_out.clear();
        self.transceive_active = true;
        let uid = self.mfrc_uid();
        let bcc = uid[0] ^ uid[1] ^ uid[2] ^ uid[3];
        if queued.len() == 1 && (queued[0] == 0x26 || queued[0] == 0x52) {
            self.fifo_out.extend([0x04, 0x00]); // ATQA (MIFARE 1K)
        } else if queued.len() >= 2 && queued[0] == 0x93 && queued[1] == 0x20 {
            self.fifo_out.extend(uid);
            self.fifo_out.push_back(bcc);
        } else if queued.len() >= 2 && queued[0] == 0x93 && queued[1] == 0x70 {
            let crc = crc_a_mfrc(&[0x08]);
            self.fifo_out.extend([0x08, crc[0], crc[1]]); // SAK + CRC-A
        } else if queued.len() >= 1 && queued[0] == 0x50 {
            // HLTA: no response (TimerIRq only via comirq read path below)
            self.transceive_active = false;
            self.regs[0x04] = 0x01;
            return;
        } else {
            // JS-model parity fallback: UID+BCC for any other transceive.
            self.fifo_out.extend(uid);
            self.fifo_out.push_back(bcc);
        }
        self.regs[0x04] = 0x30; // RxIRq + IdleIRq
    }

    fn mfrc_write_reg(&mut self, reg: usize, v: u8) {
        if reg < self.regs.len() { self.regs[reg] = v; }
        match reg {
            0x01 => {
                if v == 0x0C { self.mfrc_transceive(); }
                else if v == 0x0F {
                    // SoftReset: clear registers, keep VersionReg.
                    let ver = self.regs[0x37];
                    for r in self.regs.iter_mut() { *r = 0; }
                    self.regs[0x37] = ver;
                    self.fifo_in.clear();
                    self.fifo_out.clear();
                    self.transceive_active = false;
                } else if v == 0x00 {
                    self.transceive_active = false;
                }
            }
            0x0A => if v & 0x80 != 0 { self.fifo_in.clear(); self.fifo_out.clear(); },
            0x09 => { if self.fifo_in.len() < 4096 { self.fifo_in.push_back(v); } },
            0x04 => if v == 0x7F { self.regs[0x04] = 0; self.transceive_active = false; },
            _ => {}
        }
    }

    fn mfrc_read_reg(&mut self, reg: usize) -> u8 {
        match reg {
            0x04 => {
                if self.transceive_active { 0x30 } else { self.regs.get(reg).copied().unwrap_or(0) }
            }
            0x0A => (self.fifo_out.len() & 0xFF) as u8,
            0x09 => self.fifo_out.pop_front().unwrap_or(0),
            0x06 => 0x00,
            _ => self.regs.get(reg).copied().unwrap_or(0),
        }
    }

    fn nrf_status(&self) -> u8 {
        // RX_DR/TX_DS/MAX_RT shadow bits + RX_P_NO=111 (RX empty) + TX_FULL=0.
        (self.status_bits & 0x70) | 0x0E
    }

    fn cc_read_reg(&mut self, reg: usize) -> u8 {
        match reg {
            0x30 => 0x00,      // PARTNUM
            0x31 => 0x14,      // VERSION (CC1101)
            0x35 => self.marcstate,
            0x3A | 0x3B => 0x00, // RXBYTES / TXBYTES empty
            0x3C | 0x3D => 0x00,
            0x3E | 0x3F => 0x00, // FIFOs empty
            _ => self.regs.get(reg).copied().unwrap_or(0),
        }
    }

    fn cc_strobe(&mut self, op: u8) -> u8 {
        let before = self.marcstate;
        match op {
            0x30 | 0x31 | 0x32 | 0x33 => { self.marcstate = 0x01; } // SCAL* -> IDLE
            0x34 => { self.marcstate = 0x0D; } // SRX -> RX
            0x35 => { self.marcstate = 0x01; } // STX -> TX done -> IDLE
            0x36 => { self.marcstate = 0x01; } // SIDLE
            0x39 => { self.marcstate = 0x00; } // SPWD -> SLEEP
            _ => {}
        }
        let _ = before;
        self.marcstate
    }

    fn sd_exec(sd: &mut SdState) {
        if sd.out.len() > 16384 { sd.out.clear(); }
        let cmd = sd.cmd[0] & 0x3F;
        let arg = u32::from_be_bytes([sd.cmd[1], sd.cmd[2], sd.cmd[3], sd.cmd[4]]);
        match cmd {
            0 => { sd.idle = true; sd.out.push_back(0x01); }
            8 => {
                sd.out.push_back(0x01);
                sd.out.push_back(0x00);
                sd.out.push_back(0x00);
                sd.out.push_back(0x01);
                sd.out.push_back((arg & 0xFF) as u8);
                // No trailing CRC byte: SdFat reads R1+4 echo bytes only and
                // leaves any extra byte queued, misaligning the next command
                // (observed CMD58 R1 reading the leftover CRC byte).
            }
            55 => { sd.out.push_back(if sd.idle { 0x01 } else { 0x00 }); }
            41 => {
                sd.out.push_back(0x00); // ready immediately (SDHC assumed)
            }
            58 => { sd.out.extend([0x00, 0x40, 0xFF, 0x80, 0x00]); }
            16 => { sd.out.push_back(0x00); }
            13 => { sd.out.extend([0x00, 0x00]); }
            9 => {
                let csd: [u8; 16] = [0x40,0x0E,0x00,0x32,0x5B,0x59,0x00,0x00,0x76,0x7F,0x80,0x0A,0x40,0x00,0x00,0x00];
                let crc = crc16_sd(&csd);
                sd.out.push_back(0x00);
                sd.out.push_back(0xFE);
                sd.out.extend(csd);
                sd.out.push_back((crc >> 8) as u8);
                sd.out.push_back((crc & 0xFF) as u8);
            }
            17 => {
                sd.out.push_back(0x00);
                sd.out.push_back(0xFE);
                let off = arg as usize * 512;
                for i in 0..512 { sd.out.push_back(sd.image.get(off + i).copied().unwrap_or(0)); }
                let mut block = Vec::with_capacity(512);
                for i in 0..512 { block.push(sd.image.get(off + i).copied().unwrap_or(0)); }
                let crc = crc16_sd(&block);
                sd.out.push_back((crc >> 8) as u8);
                sd.out.push_back((crc & 0xFF) as u8);
            }
            24 => {
                sd.out.push_back(0x00);
                sd.phase = 1;
                sd.waddr = arg;
                sd.wdata.clear();
            }
            12 => { sd.out.push_back(0x00); }
            _ => { sd.out.push_back(0x05); } // illegal command (R1 bit2 + idle bit)
        }
        sd.cmd.clear();
    }

    /// One clocked byte: consume MOSI, produce MISO for this position.
    fn byte(&mut self, mosi: u8) -> u8 {
        match self.kind {
            SPI_SLAVE_MFRC522 => {
                let out = if self.idx == 0 {
                    self.addr_byte = mosi;
                    self.idx = 1;
                    0x00
                } else {
                    self.idx += 1;
                    let read = self.addr_byte & 0x80 != 0;
                    let reg = ((self.addr_byte >> 1) & 0x3F) as usize;
                    if read { self.mfrc_read_reg(reg) } else { self.mfrc_write_reg(reg, mosi); 0x00 }
                };
                out
            }
            SPI_SLAVE_NRF24 => {
                if self.idx == 0 {
                    self.cmd = mosi;
                    self.idx = 1;
                    // FLUSH commands act immediately (JS parity).
                    if mosi == 0xE1 { self.payload.clear(); }
                    return self.nrf_status();
                }
                self.idx += 1;
                let masked = self.cmd & 0xE0;
                let reg = (self.cmd & 0x1F) as usize;
                if masked == 0x00 {
                    let r = reg + (self.idx - 2);
                    if r == 0x07 { return self.nrf_status(); }
                    return self.regs.get(r).copied().unwrap_or(0);
                }
                if masked == 0x20 {
                    let r = reg + (self.idx - 2);
                    if r == 0x07 {
                        self.status_bits &= !(mosi & 0x70);
                    } else if r < self.regs.len() {
                        self.regs[r] = mosi;
                    }
                    return 0x00;
                }
                if self.cmd == 0xA0 {
                    if self.payload.len() < 4096 { self.payload.push(mosi); }
                    return 0x00;
                }
                0x00
            }
            SPI_SLAVE_CC1101 => {
                if self.idx == 0 {
                    self.addr_byte = mosi;
                    self.idx = 1;
                    self.cc_ptr = (mosi & 0x3F) as usize;
                    // Strobe: write-access, no burst, addr in strobe range.
                    if mosi & 0x80 == 0 && mosi & 0x40 == 0 && (mosi & 0x3F) >= 0x30 {
                        return self.cc_strobe(mosi & 0x3F);
                    }
                    return 0xFF;
                }
                self.idx += 1;
                let read = self.addr_byte & 0x80 != 0;
                let burst = self.addr_byte & 0x40 != 0;
                let reg = self.cc_ptr;
                let out = if read {
                    self.cc_read_reg(reg)
                } else {
                    if reg < 0x30 && reg < self.regs.len() { self.regs[reg] = mosi; }
                    0xFF
                };
                if burst { self.cc_ptr += 1; }
                out
            }
            SPI_SLAVE_MCP3008 => {
                if self.idx == 0 {
                    let ch = ((mosi >> 4) & 0x07) as usize;
                    let diff = mosi & 0x08 == 0;
                    let v = if diff { self.ain_volts[ch] - self.ain_volts[ch ^ 1] } else { self.ain_volts[ch] };
                    let raw = ((v / self.vref.max(0.001)) * 1023.0).round();
                    self.mcp_code = raw.clamp(0.0, 1023.0) as u16;
                    self.idx = 1;
                    return 0x00;
                }
                let pos = self.idx;
                self.idx += 1;
                match pos {
                    1 => (self.mcp_code >> 2) as u8,
                    2 => ((self.mcp_code & 0x3) << 6) as u8,
                    _ => 0x00,
                }
            }
            SPI_SLAVE_SD => {
                let Some(sd) = self.sd.as_deref_mut() else { return 0xFF };
                let miso = sd.out.pop_front().unwrap_or(0xFF);
                match sd.phase {
                    1 => {
                        if mosi == 0xFE { sd.phase = 2; sd.wdata.clear(); }
                    }
                    2 => {
                        sd.wdata.push(mosi);
                        if sd.wdata.len() == 514 {
                            // waddr is guest-controlled: u64 math (no wrap) and a
                            // hard image cap so a wild CMD24 cannot force a huge
                            // host allocation or an out-of-range slice panic.
                            let off = u64::from(sd.waddr) * 512;
                            let end = off + 512;
                            if end <= 64 << 20 {
                                let (off, end) = (off as usize, end as usize);
                                if end > sd.image.len() { sd.image.resize(end, 0); }
                                sd.image[off..end].copy_from_slice(&sd.wdata[..512]);
                            }
                            sd.out.push_back(0x05); // data accepted
                            for _ in 0..4 { sd.out.push_back(0x00); } // busy
                            sd.phase = 0;
                            sd.wdata.clear();
                        }
                    }
                    _ => {
                        if sd.cmd.is_empty() && mosi == 0xFF {
                            // idle pad before command start
                        } else {
                            sd.cmd.push(mosi);
                            if sd.cmd.len() == 6 { Self::sd_exec(sd); }
                        }
                    }
                }
                if self.dbg_sd < 80 {
                    self.dbg_sd += 1;
                    crate::log(&format!("[sdbyte] mosi={:02x} miso={:02x} cmdlen={} outlen={} phase={}", mosi, miso, sd.cmd.len(), sd.out.len(), sd.phase));
                }
                miso
            }
            _ => 0xFF,
        }
    }

    fn exchange(&mut self, tx: &[u8], rx_len: usize, cs_asserted: bool) -> Vec<u8> {
        if !cs_asserted && self.cs_was_asserted {
            // CS released between transfers: latch per-kind end-of-frame
            // effects, then re-arm byte framing for the next assertion.
            if self.kind == SPI_SLAVE_NRF24 && self.cmd == 0xA0 && !self.payload.is_empty() {
                let _ = std::mem::take(&mut self.payload);
                self.status_bits |= 0x20; // TX_DS
            }
            if self.kind == SPI_SLAVE_SD {
                if let Some(sd) = self.sd.as_deref_mut() {
                    if sd.phase == 2 {
                        // Aborted write: discard partial block.
                        sd.wdata.clear();
                    }
                    sd.phase = 0;
                    sd.cmd.clear();
                    sd.out.clear();
                }
            }
            self.idx = 0;
        }
        self.cs_was_asserted = cs_asserted;
        let total = tx.len().max(rx_len);
        let mut rx = vec![0xFFu8; rx_len];
        for pos in 0..total {
            let mosi = tx.get(pos).copied().unwrap_or(0xFF);
            let miso = self.byte(mosi);
            if pos < rx_len { rx[pos] = miso; }
        }
        rx
    }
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
    /// Temporary dispatch diagnostic counter (remove after SPI diagnosis).
    dbg_spi: u32,
    /// I2S consume cursors per port (absolute frames_out units).
    i2s_cursor: [u64; 2],
    /// (cycle, pin, level); edges without a bus timestamp carry cycle 0.
    edges: VecDeque<(u64, u8, bool)>,
    /// Last output level per GPIO (index = pin), for SPI DC stamping.
    /// Lazily sized to 64 on first use.
    gpio_levels: Vec<bool>,
    /// Previous GPIO output-enable mask, to synthesize release edges
    /// (open-drain bus release reads as a rising edge to host models).
    gpio_enabled_prev: u64,
    /// (host, cs_gpio) -> dc_gpio for per-transaction DC stamping.
    spi_dc: HashMap<(u8, u8), u8>,
    /// (host, cs_gpio) -> synchronous SPI slave (answered in-engine).
    spi_slaves: HashMap<(u8, u8), SpiSlave>,
    /// Completed RMT TX frames (gpio, decoded WS2812 data bits) captured at
    /// the board callback for the runner's NeoPixel replay; the bridge board
    /// otherwise drops every frame.
    rmt_frames: VecDeque<(u8, Vec<bool>)>,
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
        self.spi_reply_cs(host, tx, rx_len, None, None)
    }

    fn spi_reply_cs(&self, host: u8, tx: &[u8], rx_len: usize, cs_gpio: Option<u8>, mask_hit: Option<u8>) -> Option<Vec<u8>> {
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
        // Synchronous slave (registered per CS): answer in-engine now.
        // The JS model still receives the MOSI stream via the runner drain
        // for state/telemetry, but its staged replies are not consumed.
        if let Some(cs) = cs_gpio {
            if let Some(slave) = s.spi_slaves.get_mut(&(host, cs)) {
                // CS framing: reset byte framing on release. Mask-hit is the
                // truthful assertion signal; under the sole-candidate
                // fallback (mask miss) treat dispatch as asserted so framing
                // state persists across the burst (SD idle-clock case).
                let asserted = match mask_hit { Some(m) => m == cs, None => cs_gpio == Some(cs) };
                let rx = slave.exchange(tx, rx_len, asserted);
                return Some(rx);
            }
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
        // Bus release (output-enable falls) is not a level change, so the
        // changes list misses it — but open-drain protocols (DHT22,
        // OneWire) read release as the rising edge that ends the guest's
        // start pulse. Synthesize it (to pull-up HIGH) at this cycle.
        let released = s.gpio_enabled_prev & !enabled;
        if released != 0 {
            if s.gpio_levels.len() < 64 { s.gpio_levels.resize(64, false); }
            for pin in 0..64u8 {
                if (released >> pin) & 1 == 1 && !s.gpio_levels[pin as usize] {
                    s.edge(cycle, pin, true);
                    s.gpio_levels[pin as usize] = true;
                }
            }
        }
        s.gpio_enabled_prev = enabled;
        drop(s);
        self.inner.gpio_output_at(cycle, changes, enabled, output);
    }
    fn rmt_frame(&mut self, pin: u8, bits: &[bool]) {
        if !bits.is_empty() {
            let mut s = BridgeState::lock(&self.state);
            if s.rmt_frames.len() < 64 { s.rmt_frames.push_back((pin, bits.to_vec())); }
        }
        self.inner.rmt_frame(pin, bits);
    }
    fn spi_tx(&mut self, host: u8, data: &[u8]) {
        if self.spi_reply(host, data, 0).is_none() { self.inner.spi_tx(host, data); }
    }
    fn spi_transfer(&mut self, host: u8, tx: &[u8], rx_len: usize) -> Vec<u8> {
        self.spi_reply(host, tx, rx_len).unwrap_or_else(|| self.inner.spi_transfer(host, tx, rx_len))
    }
    fn uses_spi_pins(&self) -> bool {
        { let s = BridgeState::lock(&self.state); self.inner.uses_spi_pins() || !s.spi_dc.is_empty() || !s.spi_slaves.is_empty() }
    }
    fn spi_transfer_pins(&mut self, host: u8, pins: SpiPins, tx: &[u8], rx_len: usize) -> Vec<u8> {
        // CS asserted = bit set in the low-outputs mask. Pick the lowest
        // registered CS present in the mask (deterministic for shared buses).
        let cs_gpio = {
            let s = BridgeState::lock(&self.state);
            let mut best: Option<u8> = None;
            for &(h, cs) in s.spi_dc.keys().chain(s.spi_slaves.keys()) {
                if h == host && (pins.cs >> cs) & 1 == 1 {
                    best = Some(best.map_or(cs, |b| b.min(cs)));
                }
            }
            // Fallback: with Arduino, CS may be routed through the SPI
            // peripheral's own CS signal (pad driven low, GPIO-out bit
            // clear), so the low-outputs mask can miss the asserted CS
            // entirely (observed: SD/MFRC replies stayed on the lagged
            // JS queue). When exactly one candidate is registered for the
            // host there is no ambiguity — use it for dispatch/stamping.
            let mask_hit = best;
            let chosen = if best.is_none() {
                let mut only: Option<u8> = None;
                for &(h, cs) in s.spi_slaves.keys().chain(s.spi_dc.keys()) {
                    if h != host { continue; }
                    match only {
                        None => only = Some(cs),
                        Some(c) if c == cs => {}
                        Some(_) => { only = None; break; }
                    }
                }
                only
            } else { best };
            (chosen, mask_hit)
        };
        { // TEMP diagnostic: first transfers of each board (remove after diagnosis)
            let mut s = BridgeState::lock(&self.state);
            if s.dbg_spi < 12 {
                s.dbg_spi += 1;
                crate::log(&format!("[spidbg] host={} cs={:?} pinscs={:#x} dc={} slaves={}", host, cs_gpio, pins.cs, s.spi_dc.len(), s.spi_slaves.len()));
            }
        }
        self.spi_reply_cs(host, tx, rx_len, cs_gpio, mask_hit).unwrap_or_else(|| self.inner.spi_transfer_pins(host, pins, tx, rx_len))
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


/// Register (or with kind 0, unregister) a synchronous SPI slave answered
/// in-engine during the guest transfer on (`host`, `cs_gpio`). Registered
/// slaves bypass the scripted reply queue: their responses are computed
/// synchronously per clocked byte, so guest register reads and SD block
/// polling see correctly aligned replies with no tick-drain lag.
/// `cfg` is kind-specific: MCP3008 takes 9 x f32le (vref, ch0..ch7 volts);
/// MFRC522 takes an optional 4-byte UID (default DE AD BE EF); others ignore it.
/// 0 on success, 1 on bad arguments or a non-bridge emulator.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive access;
/// `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_spi_slave_set(e: *mut Emu, host: u32, cs_gpio: u32, kind: u32, ptr: *const u8, len: usize) -> u32 {
    if !(host == 2 || host == 3) || cs_gpio >= 64 || kind > 5 { return 1; }
    let Some(mut s) = state(e) else { return 1 };
    let key = (host as u8, cs_gpio as u8);
    if kind == 0 {
        s.spi_slaves.remove(&key);
        return 0;
    }
    // Include the host slot so txn recording (spi_reply_cs contains_key gate)
    // stays active and MOSI capture keeps flowing to the JS model drain.
    s.spi.entry(host as u8).or_default();
    let cfg: &[u8] = if len == 0 || ptr.is_null() { &[] } else { unsafe { bytes(ptr, len) } };
    s.spi_slaves.insert(key, SpiSlave::new(kind, cfg));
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
/// Drain completed RMT TX frames captured at the board callback. Wire
/// format per frame: [gpio u8][nbits u32le][bits packed MSB-first]. A frame
/// is only consumed whole, so a too-small buffer defers it (the runner
/// allocates generously). Bits are the engine's decoded WS2812 data bits
/// (one per RMT item, MSB-first per byte), which is all a NeoPixel model
/// needs to reconstruct the DIN waveform.
///
/// # Safety
/// `e` must point to a live emulator to which the caller has exclusive
/// access; `ptr` must be writable for `cap` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_rmt_take(e: *mut Emu, ptr: *mut u8, cap: u32) -> u32 {
    if cap < 5 || ptr.is_null() { return 0; }
    let Some(mut s) = state(e) else { return 0 };
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, cap as usize) };
    let mut n = 0usize;
    while let Some((pin, bits)) = s.rmt_frames.front() {
        let nb = bits.len();
        let packed = nb.div_ceil(8);
        if n + 5 + packed > out.len() { break; }
        out[n] = *pin;
        out[n + 1..n + 5].copy_from_slice(&(nb as u32).to_le_bytes());
        for i in 0..packed { out[n + 5 + i] = 0; }
        for (i, &b) in bits.iter().enumerate() {
            if b { out[n + 5 + i / 8] |= 0x80 >> (i % 8); }
        }
        n += 5 + packed;
        s.rmt_frames.pop_front();
    }
    n as u32
}

/// `ptr` must be writable for `cap` bytes.
/// Consume window over a head-trimmed PCM bank: `base` is the absolute
/// frame index of bank[0] (frames_out - bank.len()), `cursor` the next
/// absolute frame the host wants. Returns (start, count) clamped to the
/// retained window; a cursor behind base (host lagged past the trim)
/// resyncs to the oldest retained sample.
fn i2s_window(base: u64, bank_len: usize, cursor: u64, cap_samples: usize) -> (usize, usize) {
    let cur = cursor.max(base);
    let start = ((cur - base) as usize).min(bank_len);
    let avail = bank_len - start;
    (start, avail.min(cap_samples))
}

#[no_mangle]
pub unsafe extern "C" fn esp32sim_bridge_i2s_take(e: *mut Emu, port: u32, ptr: *mut u8, cap: u32) -> u32 {
    if cap < 2 || port > 1 { return 0; }
    // SAFETY: exclusive access is the ABI contract.
    let emu = unsafe { &mut *e };
    { // TEMP entry diagnostic (remove after I2S diagnosis)
        use std::sync::atomic::{AtomicU32, Ordering};
        static DBGE: AtomicU32 = AtomicU32::new(0);
        if DBGE.fetch_add(1, Ordering::Relaxed) < 12 {
            crate::log(&format!("[i2sentry] port={} cap={}", port, cap));
        }
    }
    // Consume-offset semantics: copy only frames after this port's cursor
    // (O(new samples) per call, independent of bank size — the previous
    // cumulative-from-zero copy cost grew linearly with cell duration and
    // churned the WASM heap on long I2S cells). The bank itself is allowed
    // to head-trim via capture() once the consumer is cursor-based.
    let (base, start, n, chunk) = {
        let frames = emu.m.bus().audio_frames();
        let (pcm, _rate) = emu.m.bus().audio();
        let base = frames.saturating_sub(pcm.len() as u64);
        let prev = match state(e) { Some(s) => s.i2s_cursor[port as usize], None => { crate::log("[i2sentry] state=None"); return 0; } };
        let (start, n) = i2s_window(base, pcm.len(), prev, cap as usize / 2);
        (base, start, n, pcm[start..start + n].to_vec())
    };
    // SAFETY: the caller supplies a writable buffer of `cap` bytes.
    let out = unsafe { std::slice::from_raw_parts_mut(ptr, n * 2) };
    for (i, sample) in chunk.iter().enumerate() {
        out[i * 2..i * 2 + 2].copy_from_slice(&sample.to_le_bytes());
    }
    if let Some(mut s) = state(e) {
        s.i2s_cursor[port as usize] = base + (start + n) as u64;
    }
    { // TEMP diagnostic (remove after I2S diagnosis)
        use std::sync::atomic::{AtomicU32, Ordering};
        static DBG: AtomicU32 = AtomicU32::new(0);
        if DBG.fetch_add(1, Ordering::Relaxed) < 12 {
            let dbg = emu.m.bus().i2s_tx_debug();
            crate::log(&format!("[i2stake] port={} base={} start={} n={} txcalls={} txdue={} txok={} state={:#x}", port, base, start, n, dbg.0, dbg.1, dbg.2, emu.m.bus().i2s_state_debug()));
        }
    }
    n as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i2s_window_clamps_to_retained_bank() {
        // Cursor inside the window: starts mid-bank, capped by caller cap.
        assert_eq!(i2s_window(1000, 100, 1050, 50), (50, 50));
        // Cursor behind the trim base (host lagged): resync to oldest.
        assert_eq!(i2s_window(1000, 100, 990, 50), (0, 50));
        // Cursor past the end: nothing new.
        assert_eq!(i2s_window(1000, 100, 1200, 50), (100, 0));
        // Zero cap and empty bank edge cases.
        assert_eq!(i2s_window(0, 0, 0, 50), (0, 0));
        assert_eq!(i2s_window(42, 10, 42, 0), (0, 0));
    }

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
