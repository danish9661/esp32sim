//! Host IEEE 802.15.4 transport for the ESP32-C6 radio: one raw frame in, the frames the
//! guest starts sending out. The single-emulator counterpart of the `esp32c6::net` medium
//! (and of `--cooja`'s socket): a page can act as a virtual Thread/Contiki peer, or pump
//! frames between two C6 emulators in one page. Frames are PSDUs without FCS, as the
//! radio's `receive` takes them (see `esp32c6/src/radio.rs`).
use super::{bytes, Emu, MachineKind};

/// Inject one PSDU (MAC header + payload, no FCS; 3..=125 bytes) as if it started on the
/// air at this cycle, with `rssi` in dBm (clamped to i8) and `lqi` (clamped to u8), as a
/// page would report a heard frame (`esp32c6::net`: -65 dBm, LQI 255).
/// Returns 0 when the radio took it, 1 on a machine without the C6 radio, 2 on bad
/// arguments (null emulator/pointer, length outside 3..=125), and 3 when the radio did
/// not take it: not listening for a frame (or for its ACK), mid-frame, or filtered out —
/// the drops a real medium would also show.
/// # Safety
/// `e` must be live and exclusively accessible; `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_radio154_receive(e: *mut Emu, ptr: *const u8, len: usize, rssi: i32, lqi: u32) -> u32 {
    if e.is_null() || ptr.is_null() || !(3..=125).contains(&len) {
        return 2;
    }
    let e = unsafe { &mut *e };
    let MachineKind::C6(m) = &mut e.m else { return 1 };
    let taken = m.bus.radio154_receive(unsafe { bytes(ptr, len) }, rssi.clamp(-128, 127) as i8, lqi.min(255) as u8);
    m.sync_irq();
    if taken { 0 } else { 3 }
}

/// Drain the frames the guest's radio started sending since the last call (guest TX and
/// hardware ACKs alike, PSDU without FCS) and return their count. Replaces the previous
/// drained batch. Zero on a machine without the C6 radio.
/// # Safety
/// `e` must be a live emulator with exclusive access for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_radio154_take(e: *mut Emu) -> usize {
    if e.is_null() { return 0; }
    let e = unsafe { &mut *e };
    e.radio154_out = match &mut e.m {
        MachineKind::C6(m) => m.bus.radio154_take(),
        _ => Vec::new(),
    };
    e.radio154_out.len()
}

/// Frame bytes, valid until the next `radio154_take` or emulator deletion. Null for a bad index.
/// # Safety
/// `e` must be live and readable for this call. The returned bytes must not be modified.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_radio154_ptr(e: *const Emu, index: usize) -> *const u8 {
    if e.is_null() { return std::ptr::null(); }
    unsafe { &*e }
        .radio154_out
        .get(index)
        .map_or(std::ptr::null(), |f| f.as_ptr())
}

/// Length of a drained frame, or zero for a bad index.
/// # Safety
/// `e` must be live and readable for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_radio154_len(e: *const Emu, index: usize) -> usize {
    if e.is_null() { return 0; }
    unsafe { &*e }.radio154_out.get(index).map_or(0, Vec::len)
}
