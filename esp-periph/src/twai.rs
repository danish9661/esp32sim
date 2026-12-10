//! TWAI controllers: the classic CAN 2.0B peripheral of the classic ESP32, C3, S3, C6 and P4,
//! plus the CAN FD frame type the FD controllers (ESP32-C5, ESP32-S31) will mount on.
//!
//! Register layout (offsets 0x00..=0x7C) is shared by all five chips (IDF v5.5.4
//! soc/esp32s3/register/soc/twai_struct.h; the classic esp32 and esp32c6 structs sit at the same
//! offsets): MODE 0x00 (rm/lom/stm/afm), CMR 0x04 (tr/at/rrb/cdo/srr), STATUS 0x08, IR 0x0C,
//! IER 0x10 (on the classic ESP32 bit 4 is brp_div, not an interrupt), BTR0 0x18, BTR1 0x1C,
//! ALC 0x2C, ECC 0x30, EWL 0x34, REC 0x38, TEC 0x3C, the TX/RX buffer window 0x40..0x70, RMC 0x74,
//! CDR 0x7C. The C6/P4 add standby/timestamp registers at 0x80.. (soc/esp32c6/register/soc/
//! twai_reg.h), kept as plain storage here. Behaviour follows hal/esp32s3/include/hal/twai_ll.h
//! and hal/twai_hal_v1.c (the HAL both IDF drivers share on these chips): configuration writes
//! land in reset mode, reading IR clears every latched bit except RI, reading ALC/ECC rearms
//! ALI/BEI, and TI/TCS complete a transmission instantly (no bus time is modelled, as with
//! the SDMMC host). Loopback is the SRR self-reception command (plus STM self-test mode, which
//! keeps a plain TR off the wire) — there is no loopback bit: twai_ll_set_mode drops its
//! `loopback` argument on every chip in IDF v5.5.4 and the HAL encodes loopback per frame
//! instead (twai_hal_format_frame). A transmission nobody acknowledges still completes:
//! the virtual bus always ACKs, so periodic TX works with nothing connected.
//!
//! Acceptance filtering is the SJA1000 byte compare both drivers program through
//! twai_ll_set_acc_filter (ACR0..3 at 0x40, AMR0..3 at 0x50, single/dual by AFM). The filter
//! registers and the TX/RX window share addresses in the struct; here they are separate
//! storage selected by reset mode (filter writes happen in reset, TX/RX accesses while
//! running), which is what every driver sequence does.
//!
//! CAN FD frames: `CanFrame` carries the full FD shape (64 data bytes, FDF/BRS, the FD
//! DLC table) end to end. The register-level FD controller is the separate model in
//! `twaifd.rs` (ESP32-C5, IDF v5.5.4 twaifd headers), ready to mount but mounted on no
//! chip here: the ESP32-C5 has no crate in this tree, and the ESP32-S31's bases/
//! interrupts cannot be verified (its headers are IDF v6.1, not on this machine, and
//! this tree's S31 references no CAN registers), so no S31 address is invented. A
//! controller built with `Twai::new_fd` accepts FD frames into its RX FIFO and out of
//! its TX queue over this classic layout; on a classic controller an FD frame is
//! unrepresentable and the host ABI refuses it (rc 2).
use crate::RegRam;
use std::collections::VecDeque;

/// `CanFrame::flags` and the `esp32sim_can_receive` ABI flags: extended 29-bit ID.
pub const FLAG_EXT: u32 = 1 << 0;
/// Remote transmission request (no data bytes on the wire).
pub const FLAG_RTR: u32 = 1 << 1;
/// CAN FD frame (FDF).
pub const FLAG_FD: u32 = 1 << 2;
/// CAN FD bit-rate switch.
pub const FLAG_BRS: u32 = 1 << 3;

/// One CAN frame as it travels between a controller, the host ABI and a peer emulator.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CanFrame {
    pub id: u32,
    pub ext: bool,
    pub rtr: bool,
    pub fd: bool,
    pub brs: bool,
    /// Data bytes on the wire: a classic frame carries at most 8, an FD frame at most 64.
    pub len: u8,
    pub data: [u8; 64],
}

impl CanFrame {
    pub fn new(id: u32, ext: bool, data: &[u8]) -> Self {
        let mut f = CanFrame { id, ext, rtr: false, fd: false, brs: false, len: data.len() as u8, data: [0; 64] };
        f.data[..data.len().min(64)].copy_from_slice(&data[..data.len().min(64)]);
        f
    }
    /// The `FLAG_*` bitmask the host ABI carries beside the payload pointer.
    pub fn flags(&self) -> u32 {
        ((self.ext as u32) * FLAG_EXT) | ((self.rtr as u32) * FLAG_RTR) | ((self.fd as u32) * FLAG_FD) | ((self.brs as u32) * FLAG_BRS)
    }
    /// The DLC field value for this frame: the byte count classically, the FD table value with FDF.
    pub fn dlc(&self) -> u8 { if self.fd { len2dlc(self.len) } else { self.len.min(15) } }
}

/// CAN FD DLC-to-length table (hal/twai_types.h `twaifd_len2dlc`/`twaifd_dlc2len`).
pub fn len2dlc(len: u8) -> u8 { match len { 0..=8 => len, 9..=12 => 9, 13..=16 => 10, 17..=20 => 11, 21..=24 => 12, 25..=32 => 13, 33..=48 => 14, _ => 15 } }
pub fn dlc2len_fd(dlc: u8) -> u8 { match dlc { 0..=8 => dlc, 9 => 12, 10 => 16, 11 => 20, 12 => 24, 13 => 32, 14 => 48, _ => 64 } }

const MODE_RM: u32 = 1 << 0;
const MODE_LOM: u32 = 1 << 1;
const MODE_STM: u32 = 1 << 2;
const MODE_AFM: u32 = 1 << 3;
const IR_RI: u32 = 1 << 0;
const IR_TI: u32 = 1 << 1;
const IR_EI: u32 = 1 << 2;
const IR_DOI: u32 = 1 << 3;
const IR_EPI: u32 = 1 << 5;
const IR_ALI: u32 = 1 << 6;
const IR_BEI: u32 = 1 << 7;
/// Every IR/IER bit that is an interrupt (classic IER bit 4 is brp_div, stored but excluded).
const IR_MASK: u32 = IR_RI | IR_TI | IR_EI | IR_DOI | IR_EPI | IR_ALI | IR_BEI;
const SR_RBS: u32 = 1 << 0;
const SR_DOS: u32 = 1 << 1;
const SR_TBS: u32 = 1 << 2;
const SR_TCS: u32 = 1 << 3;
const SR_RS: u32 = 1 << 4;
const SR_ES: u32 = 1 << 6;
const SR_BS: u32 = 1 << 7;
const SR_MS: u32 = 1 << 8;
/// RX FIFO depth: RMC is 7 bits and the IDF RX-FIFO-corruption errata trips at 62 (twai_hal_v1.c).
const RX_DEPTH: usize = 64;

pub struct Twai {
    /// Which BTR0 dialect: the classic ESP32 fields 6 bits of BRP plus the IER brp_div ×2;
    /// the S3/C3/C6/P4 fields 13-14 bits at the same position (twai_struct.h per chip).
    classic: bool,
    fd_capable: bool,
    mode: u32,
    ier: u32,
    /// Latched IR bits other than RI, which follows the FIFO level.
    ir: u32,
    btr0: u32,
    btr1: u32,
    ewl: u8,
    rec: u8,
    tec: u8,
    prev_es: bool,
    prev_bs: bool,
    prev_ep: bool,
    acr: [u8; 4],
    amr: [u8; 4],
    /// TX staging bytes the guest wrote to the window (13-byte frame layout, twai_ll.h).
    tx_buf: [u8; 13],
    rx: VecDeque<CanFrame>,
    tx_out: VecDeque<CanFrame>,
    overrun: bool,
    tcs: bool,
    /// Registers with no semantics here (CDR, reserved gaps, the C6/P4 blocks at 0x80..).
    ram: RegRam,
}

impl Twai {
    /// A classic CAN 2.0B controller. `classic` selects the original ESP32's BTR0 fields.
    pub fn new(classic: bool) -> Self { Self::make(classic, false) }
    /// A controller that also carries CAN FD frames (64-byte payloads, FDF/BRS) end to end.
    pub fn new_fd(classic: bool) -> Self { Self::make(classic, true) }
    fn make(classic: bool, fd_capable: bool) -> Self {
        // MODE powers up in reset (the C6 struct documents reset_mode default 1).
        Twai { classic, fd_capable, mode: MODE_RM, ier: 0, ir: 0, btr0: 0, btr1: 0, ewl: 0, rec: 0, tec: 0,
               prev_es: false, prev_bs: false, prev_ep: false, acr: [0; 4], amr: [0; 4], tx_buf: [0; 13],
               rx: VecDeque::new(), tx_out: VecDeque::new(), overrun: false, tcs: false, ram: RegRam::new() }
    }
    pub fn fd_capable(&self) -> bool { self.fd_capable }
    fn in_reset(&self) -> bool { self.mode & MODE_RM != 0 }
    fn listen_only(&self) -> bool { self.mode & MODE_LOM != 0 }
    fn error_status(&self) -> bool { self.tec >= self.ewl || self.rec >= self.ewl }
    fn bus_off(&self) -> bool { self.tec == 255 }
    fn err_passive(&self) -> bool { self.tec >= 128 || self.rec >= 128 }

    /// Latch EI/EPI on ES/BS/error-passive transitions, as the HAL decode expects (twai_hal_v1.c).
    fn refresh_errors(&mut self) {
        let (es, bs, ep) = (self.error_status(), self.bus_off(), self.err_passive());
        if es != self.prev_es || bs != self.prev_bs { self.ir |= IR_EI; }
        if ep != self.prev_ep { self.ir |= IR_EPI; }
        (self.prev_es, self.prev_bs, self.prev_ep) = (es, bs, ep);
        if bs && !self.in_reset() { self.mode |= MODE_RM; }   // bus-off forces reset mode on hardware
    }
    fn ir_now(&self) -> u32 { self.ir | if self.rx.is_empty() { 0 } else { IR_RI } }
    fn status(&self) -> u32 {
        let mut s = SR_TBS;
        if !self.rx.is_empty() { s |= SR_RBS | SR_RS; }
        if self.overrun { s |= SR_DOS; if !self.classic { s |= SR_MS; } }
        if self.tcs { s |= SR_TCS; }
        if self.error_status() { s |= SR_ES; }
        if self.bus_off() { s |= SR_BS; }
        s
    }

    /// The 32-bit acceptance-filter word a frame presents (SJA1000 single-filter layout):
    /// extended ids left-aligned with RTR/IDE in the low bits, standard ids in the top 16.
    fn filter_word(f: &CanFrame) -> u32 {
        if f.ext { (f.id << 3) | ((f.rtr as u32) << 2) | 1 }
        else { ((f.id & 0x7ff) << 21) | ((f.rtr as u32) << 20) }
    }
    fn passes_filter(&self, f: &CanFrame) -> bool {
        let code = u32::from_be_bytes(self.acr);
        let mask = u32::from_be_bytes(self.amr);
        if self.mode & MODE_AFM != 0 {
            // Single filter: a standard frame is compared on its top two bytes only.
            let fw = Self::filter_word(f);
            let (fw, code, mask) = if f.ext { (fw, code, mask) } else { (fw >> 16, code >> 16, mask >> 16) };
            (fw ^ code) & !mask == 0
        } else {
            // Dual 16-bit filters (twai_make_dual_filter), either half may pass.
            let m16 = |idx: usize| -> bool {
                let c = ((self.acr[idx] as u16) << 8) | self.acr[idx + 1] as u16;
                let m = ((self.amr[idx] as u16) << 8) | self.amr[idx + 1] as u16;
                let fw = if f.ext {
                    if idx == 0 { (f.id >> 13) as u16 } else { (((f.id & 0x1fff) << 3) | ((f.rtr as u32) << 2) | 1) as u16 }
                } else { (((f.id & 0x7ff) << 5) | ((f.rtr as u32) << 4)) as u16 };
                (fw ^ c) & !m == 0
            };
            m16(0) || m16(2)
        }
    }

    /// Put one frame on this controller's bus, as another node (or the host) transmitted it.
    /// Returns false without delivering it when in reset mode, filtered out, or the RX FIFO
    /// is full (which sets the overrun status). A self-reception (loopback) frame is
    /// delivered by the command path below, bypassing the filter.
    pub fn receive(&mut self, f: &CanFrame) -> bool {
        if f.len > 64 || (!self.fd_capable && (f.fd || f.len > 8)) { return false; }
        if self.in_reset() || !self.passes_filter(f) { return false; }
        self.push_rx(*f)
    }
    fn push_rx(&mut self, f: CanFrame) -> bool {
        if self.rx.len() >= RX_DEPTH {
            self.overrun = true;
            self.ir |= IR_DOI;
            return false;
        }
        self.rx.push_back(f);
        true
    }
    /// Drain the frames this controller transmitted onto the bus since the last call.
    pub fn take_tx(&mut self) -> Vec<CanFrame> { self.tx_out.drain(..).collect() }
    /// Whether a frame injected now would be heard (running and not filtered) — for ABI codes.
    pub fn would_receive(&self, f: &CanFrame) -> bool {
        (self.fd_capable || (!f.fd && f.len <= 8)) && f.len <= 64 && !self.in_reset() && self.passes_filter(f) && self.rx.len() < RX_DEPTH
    }

    /// Nominal bitrate for a clock source: clk / (BRP · (1 + TSEG1 + TSEG2)) with the fields as
    /// programmed (twai_ll_set_bus_timing). 125k/500k/1M classic rates and FD arbitration
    /// rates 2-5M all come out of this one formula (twai_hal_configure_timing).
    pub fn bitrate_hz(&self, clk_hz: u64) -> u64 {
        let brp_field = if self.classic { (self.btr0 & 0x3f) as u64 } else { (self.btr0 & 0x3fff) as u64 };
        let brp_div2 = self.classic && self.ier & (1 << 4) != 0;
        let brp = (brp_field + 1) * 2 * if brp_div2 { 2 } else { 1 };
        let tq = 1 + ((self.btr1 & 0xf) as u64 + 1) + (((self.btr1 >> 4) & 0x7) as u64 + 1);
        if brp == 0 || tq == 0 { 0 } else { clk_hz / (brp * tq) }
    }

    /// The 13-byte window layout of a frame (twai_ll_frame_buffer_t): header byte, big-endian
    /// left-aligned identifier bytes, then the first data bytes.
    fn frame_bytes(f: &CanFrame, fd_capable: bool, self_reception: bool, single_shot: bool) -> [u8; 13] {
        let mut b = [0u8; 13];
        let dlc = if fd_capable && f.fd { f.dlc() } else { f.len.min(8) };
        b[0] = dlc | (self_reception as u8) << 4 | (single_shot as u8) << 5 | (f.rtr as u8) << 6 | (f.ext as u8) << 7;
        if f.ext {
            let w = (f.id & 0x1fff_ffff) << 3;
            b[1..5].copy_from_slice(&w.to_be_bytes());
            if !f.rtr { let n = (f.len as usize).min(8); b[5..5 + n].copy_from_slice(&f.data[..n]); }
        } else {
            let w = ((f.id & 0x7ff) << 5) as u16;
            b[1..3].copy_from_slice(&w.to_be_bytes());
            if !f.rtr { let n = (f.len as usize).min(8); b[3..3 + n].copy_from_slice(&f.data[..n]); }
        }
        b
    }
    fn parse_tx_buf(&self) -> (CanFrame, bool, bool) {
        let b = &self.tx_buf;
        let ext = b[0] & 0x80 != 0;
        let rtr = b[0] & 0x40 != 0;
        let (id, data_at) = if ext {
            (u32::from_be_bytes([b[1], b[2], b[3], b[4]]) >> 3 & 0x1fff_ffff, 5)
        } else {
            ((u16::from_be_bytes([b[1], b[2]]) >> 5) as u32 & 0x7ff, 3)
        };
        let dlc = b[0] & 0xf;
        let len = if self.fd_capable { dlc2len_fd(dlc) } else { dlc.min(8) };
        let mut f = CanFrame { id, ext, rtr, fd: self.fd_capable && dlc > 8, brs: false, len: if rtr { 0 } else { len }, data: [0; 64] };
        if !rtr { let n = (len as usize).min(8); f.data[..n].copy_from_slice(&b[data_at..data_at + n]); }
        (f, b[0] & 0x10 != 0, b[0] & 0x20 != 0)
    }

    fn command(&mut self, v: u32) {
        if v & (1 << 2) != 0 { self.rx.pop_front(); }                    // RRB
        if v & (1 << 3) != 0 { self.overrun = false; }                       // CDO
        let tr = v & (1 << 0) != 0;
        let at = v & (1 << 1) != 0;
        let srr = v & (1 << 4) != 0;
        if at && !tr && !srr { self.tcs = true; return; }                    // abort of a pending TX
        if !(tr || srr) || self.in_reset() || self.listen_only() { return; }
        let (frame, self_bit, _single_shot) = self.parse_tx_buf();
        self.tcs = false;
        let self_rx = srr || self_bit;
        if self_rx {
            self.push_rx(frame);                                             // loopback: heard by ourselves, never on the wire
        } else if self.mode & MODE_STM == 0 {
            self.tx_out.push_back(frame);                                    // on the bus (a peer may pick it up)
        }                                                                    // STM plain TR: internal only, succeeds silently
        self.tcs = true;
        self.ir |= IR_TI;
        let _ = at;
    }

    fn window_read(&self, i: usize) -> u32 {
        if self.in_reset() {
            // Acceptance-filter view: ACR0..3 then AMR0..3 at the window's first eight words.
            let byte = if i < 4 { self.acr[i] } else if i < 8 { self.amr[i - 4] } else { 0 };
            u32::from(byte)
        } else if let Some(head) = self.rx.front() {
            u32::from(Self::frame_bytes(head, self.fd_capable, false, false)[i])
        } else {
            u32::from(self.tx_buf[i])
        }
    }
    fn window_write(&mut self, i: usize, v: u32) {
        let byte = v as u8;
        if self.in_reset() {
            if i < 4 { self.acr[i] = byte; } else if i < 8 { self.amr[i - 4] = byte; }
        } else {
            self.tx_buf[i] = byte;
        }
    }
}

impl crate::Device for Twai {
    fn read(&mut self, off: u32) -> u32 {
        match off {
            0x00 => self.mode,
            0x04 => 0,
            0x08 => self.status(),
            0x0c => { let v = self.ir_now(); self.ir = 0; v }            // read clears all but RI
            0x10 => self.ier,
            0x18 => self.btr0,
            0x1c => self.btr1,
            0x2c => { self.ir &= !IR_ALI; 0 }                            // ALC read rearms ALI
            0x30 => { self.ir &= !IR_BEI; 0 }                            // ECC read rearms BEI
            0x34 => u32::from(self.ewl),
            0x38 => u32::from(self.rec),
            0x3c => u32::from(self.tec),
            0x40..=0x70 if off.is_multiple_of(4) => self.window_read(((off - 0x40) / 4) as usize),
            0x74 => (self.rx.len() & 0x7f) as u32,
            _ => self.ram.read(off),
        }
    }
    fn write(&mut self, off: u32, v: u32) -> crate::WriteEffect {
        match off {
            0x00 => {
                // rm is always writable; lom/stm/afm only take effect in reset mode (twai_ll).
                let keep = if self.in_reset() { 0 } else { MODE_LOM | MODE_STM | MODE_AFM };
                self.mode = (self.mode & keep) | (v & (MODE_RM | MODE_LOM | MODE_STM | MODE_AFM));
            }
            0x04 => self.command(v),
            0x10 => self.ier = v,
            0x18 if self.in_reset() => self.btr0 = v,
            0x1c if self.in_reset() => self.btr1 = v,
            0x34 if self.in_reset() => { self.ewl = v as u8; self.refresh_errors(); }
            0x38 if self.in_reset() => { self.rec = v as u8; self.refresh_errors(); }
            0x3c if self.in_reset() => { self.tec = v as u8; self.refresh_errors(); }
            0x40..=0x70 if off.is_multiple_of(4) => self.window_write(((off - 0x40) / 4) as usize, v),
            _ => { self.ram.write(off, v); }
        }
        crate::WriteEffect::NONE
    }
    fn irq_sources(&self) -> u64 { ((self.ir_now() & self.ier & IR_MASK) != 0) as u64 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Device as _;

    /// The HAL init/start sequence (twai_hal_init + twai_hal_start) against a fresh controller:
    /// reset mode, listen-only freeze, accept-all filter via the reset-mode window, TEC/REC/EWL,
    /// timing, then mode + exit reset.
    fn started(classic: bool) -> Twai {
        let mut t = Twai::new(classic);
        t.write(0x00, MODE_RM);                                          // enter reset
        t.write(0x00, MODE_RM | MODE_LOM);                               // freeze REC
        // twai_ll_set_acc_filter(0, 0xFFFFFFFF, single): ACR=0, AMR=0xFF.., AFM=1 (byte-swapped store)
        for i in 0..4 { t.write(0x40 + 4 * i, 0); t.write(0x50 + 4 * i, 0xff); }
        t.write(0x00, MODE_RM | MODE_AFM);
        t.write(0x34, 96);                                               // EWL
        t.write(0x38, 0); t.write(0x3c, 0);                              // REC, TEC
        // 500 kbit/s from an 80 MHz source: BRP 10 (field 4), SJW 1, TSEG1 11, TSEG2 4 (presets)
        t.write(0x18, 4);
        t.write(0x1c, 10 | (3 << 4));
        t.write(0x10, 0xff);                                             // IER: everything
        t.write(0x00, MODE_RM | MODE_AFM);                               // operating mode bits
        t.write(0x00, MODE_AFM);                                         // exit reset
        t
    }
    fn load_tx(t: &mut Twai, f: &CanFrame, self_rx: bool) {
        let bytes = Twai::frame_bytes(f, t.fd_capable, self_rx, false);
        for (i, b) in bytes.iter().enumerate() { t.write(0x40 + 4 * i as u32, u32::from(*b)); }
    }

    #[test]
    fn loopback_self_reception() {
        let mut t = started(false);
        assert_eq!(t.bitrate_hz(80_000_000), 500_000);
        // OBD-II style request: functional 0x7DF, Mode 0x01 PID 0x0C (RPM).
        let req = CanFrame::new(0x7df, false, &[0x02, 0x01, 0x0c, 0, 0, 0, 0, 0]);
        load_tx(&mut t, &req, true);
        t.write(0x04, 0x12);                                             // SRR|AT (self reception, single shot)
        assert!(t.take_tx().is_empty(), "a self-received frame never reaches the wire");
        assert_eq!(t.read(0x74), 1, "RMC counts the looped frame");
        assert_eq!(t.irq_sources(), 1, "RI is enabled and asserted");
        let ir = t.read(0x0c);
        assert_ne!(ir & IR_RI, 0);
        assert_ne!(t.read(0x08) & SR_TCS, 0, "TCS: the self TX completed");
        // The RX window shows the frame the HAL parses back out.
        let got: Vec<u8> = (0..13).map(|i| t.read(0x40 + 4 * i) as u8).collect();
        let want = Twai::frame_bytes(&req, false, false, false);
        assert_eq!(&got[..], &want, "std frame bytes round-trip through the window");
        t.write(0x04, 1 << 2);                                           // RRB
        assert_eq!(t.read(0x74), 0);
        assert_eq!(t.irq_sources() & 1, 0);
    }

    #[test]
    fn normal_tx_goes_on_the_bus() {
        let mut t = started(false);
        let f = CanFrame::new(0x100, false, &[1, 2, 3]);
        load_tx(&mut t, &f, false);
        t.write(0x04, 0x01);                                             // TR
        assert_eq!(t.take_tx(), vec![f]);
        let st = t.read(0x08);
        assert_ne!(st & SR_TBS, 0);
        assert_ne!(st & SR_TCS, 0);
        let ir = t.read(0x0c);
        assert_ne!(ir & IR_TI, 0, "TI latched for the HAL TX-complete decode");
        assert_eq!(t.read(0x0c) & IR_TI, 0, "reading IR cleared TI");
        // Extended 29-bit frame.
        let ext = CanFrame::new(0x18da_f110, true, &[0x55, 0xaa]);
        load_tx(&mut t, &ext, false);
        t.write(0x04, 0x01);
        assert_eq!(t.take_tx(), vec![ext]);
    }

    #[test]
    fn receive_gating_and_listen_only() {
        let mut t = started(false);
        let f = CanFrame::new(0x100, false, &[9]);
        assert!(t.receive(&f));
        assert_eq!(t.read(0x74), 1);
        t.write(0x04, 1 << 2);
        // Reset mode is deaf.
        t.write(0x00, MODE_RM | MODE_AFM);
        assert!(!t.receive(&f));
        t.write(0x00, MODE_AFM);
        // Listen-only hears but cannot transmit.
        t.write(0x00, MODE_RM | MODE_AFM | MODE_LOM);
        t.write(0x00, MODE_AFM | MODE_LOM);
        assert!(t.receive(&f));
        load_tx(&mut t, &f, false);
        t.write(0x04, 0x01);
        assert!(t.take_tx().is_empty(), "TR is inhibited in listen-only mode");
    }

    #[test]
    fn single_filter_accepts_matching_std_id_only() {
        let mut t = started(false);
        // Filter std id 0x100 exactly: code = 0x100 << 21, mask 0x7FF << 21 (AMR inverted
        // by the driver: don't-care bits are 1), stored byte-swapped per ACR byte.
        let code = 0x100u32 << 21;
        let mask = !(0x7ffu32 << 21) & 0xffff_0000;
        t.write(0x00, MODE_RM | MODE_AFM);
        for i in 0..4 {
            t.write(0x40 + 4 * i, (code.swap_bytes() >> (8 * i)) & 0xff);
            t.write(0x50 + 4 * i, (mask.swap_bytes() >> (8 * i)) & 0xff);
        }
        t.write(0x00, MODE_AFM);
        assert!(t.receive(&CanFrame::new(0x100, false, &[1])));
        t.write(0x04, 1 << 2);
        assert!(!t.receive(&CanFrame::new(0x101, false, &[1])));
        assert!(t.receive(&CanFrame::new(0x100, false, &[2])));
    }

    #[test]
    fn classic_brp_divbit_doubles_the_prescaler() {
        let mut t = started(true);
        t.write(0x00, MODE_RM | MODE_AFM);
        t.write(0x18, 3);                                                // field 3: (3+1)*2 = 8
        t.write(0x1c, 10 | (3 << 4));                                    // 1 + 11 + 4 = 16 tq
        t.write(0x10, 1 << 4);                                           // brp_div (not an interrupt)
        t.write(0x00, MODE_AFM);
        assert_eq!(t.bitrate_hz(80_000_000), 80_000_000 / (16 * 16), "125k-class rates from the classic fields");
        assert_eq!(t.irq_sources(), 0, "brp_div alone never raises the interrupt");
    }

    #[test]
    fn fd_frames_need_an_fd_controller() {
        let f = CanFrame { id: 0x100, ext: false, rtr: false, fd: true, brs: true, len: 32, data: [7; 64] };
        assert_eq!(f.dlc(), 13, "32 bytes is FD DLC 13");
        let mut classic = started(false);
        assert!(!classic.receive(&f));
        let mut fd = Twai::new_fd(false);
        fd.write(0x00, 0);                                               // leave reset, filter still power-on (code 0/mask 0)
        for i in 0..4 {                                                  // accept-all in reset, then run
            fd.write(0x00, MODE_RM | MODE_AFM);
            fd.write(0x50 + 4 * i, 0xff);
        }
        fd.write(0x00, MODE_AFM);
        assert!(fd.receive(&f), "an FD controller carries the 32-byte frame");
        assert_eq!(fd.rx.front().unwrap().len, 32);
    }

    #[test]
    fn rx_fifo_overrun_sets_dos() {
        let mut t = started(false);
        let f = CanFrame::new(1, false, &[]);
        for _ in 0..RX_DEPTH { assert!(t.receive(&f)); }
        assert!(!t.receive(&f));
        assert_ne!(t.read(0x08) & SR_DOS, 0);
        t.write(0x04, 1 << 3);                                           // CDO
        assert_eq!(t.read(0x08) & SR_DOS, 0);
    }
}
