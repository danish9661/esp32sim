//! Host ESP-NOW 802.11 Action frame transport.
use super::{bytes, Emu};

/// Inject one raw 802.11 ESP-NOW frame without FCS. Returns 0 on success, 1 on rejection.
/// # Safety
/// `e` must be live and exclusively accessible; `ptr` must be readable for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_espnow_receive(e: *mut Emu, ptr: *const u8, len: usize) -> u32 {
    if !(28..=1518).contains(&len) || ptr.is_null() {
        return 1;
    }
    let e = unsafe { &mut *e };
    e.m.bus()
        .receive_espnow_frame(unsafe { bytes(ptr, len) })
        .is_err() as u32
}

/// Drain sent ESP-NOW frames and return their count. Replaces the previous drained batch.
/// # Safety
/// `e` must be a live emulator with exclusive access for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_espnow_take(e: *mut Emu) -> usize {
    let e = unsafe { &mut *e };
    e.espnow_out = e.m.bus().take_espnow_frames();
    e.espnow_out.len()
}

/// Frame bytes, valid until the next `espnow_take` or emulator deletion. Null for a bad index.
/// # Safety
/// `e` must be live and readable for this call. The returned bytes must not be modified.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_espnow_ptr(e: *const Emu, index: usize) -> *const u8 {
    unsafe { &*e }
        .espnow_out
        .get(index)
        .map_or(std::ptr::null(), |f| f.as_ptr())
}

/// Length of a drained ESP-NOW frame, or zero for a bad index.
/// # Safety
/// `e` must be live and readable for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_espnow_len(e: *const Emu, index: usize) -> usize {
    unsafe { &*e }.espnow_out.get(index).map_or(0, Vec::len)
}

/// Set the chip's 6-byte factory eFuse MAC address (call before `esp32sim_boot`).
/// Returns 0 on success, 1 on bad arguments.
/// # Safety
/// `e` must be live with exclusive access; `ptr` must be readable for `len` (>= 6) bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_set_mac(e: *mut Emu, ptr: *const u8, len: usize) -> u32 {
    if len < 6 || ptr.is_null() {
        return 1;
    }
    let b = unsafe { bytes(ptr, 6) };
    let mac = [b[0], b[1], b[2], b[3], b[4], b[5]];
    let e = unsafe { &mut *e };
    e.m.bus().set_mac(mac);
    0
}
