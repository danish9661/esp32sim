//! Page-as-host USB transport on the guest's USB-OTG device port (`docs/wasm.md`, "USB").
//! `esp32sim_usb_attach` plugs the engine's virtual host (`esp_periph::usb_otg::UsbLink`, the
//! same cable `--usb-host` drives natively) into the chip's port; the page then submits one
//! host request at a time — a port operation (VBUS on/off, reset, suspend, resume), a control
//! transfer, or a bulk IN/OUT — runs the guest with `esp32sim_run` while the request is on the
//! wire, and collects the completion with `esp32sim_usb_take` plus the outcome/data accessors.
//! Enumeration is the page's job: submit GET_DESCRIPTOR / SET_ADDRESS / SET_CONFIGURATION
//! control transfers and read each answer before sending the next, exactly as a host stack
//! would (the descriptor parsing in `esp_soc::usb_host` is the native reference). One request
//! is in flight at a time, like the link itself.
use super::{bytes, Emu};
use esp_periph::usb_otg::{Outcome, Request, UsbTiming};

/// The completion `esp32sim_usb_take` last drained: outcome code (0 done, 1 stall, 2 babble,
/// 3 disconnected, 4 not running, 5 cancelled), the IN/control-read data, packet and NAK counts.
pub struct UsbTaken {
    pub outcome: u32,
    pub data: Vec<u8>,
    pub packets: u32,
    pub naks: u32,
}

/// Largest single transfer the page may queue (the link carries whole transfers in memory).
const MAX_USB_LEN: usize = 1 << 20;

fn submit(e: *mut Emu, req: Request) -> u32 {
    if e.is_null() { return 2; }
    // SAFETY: the caller supplies the same guarantees this function advertises.
    let e = unsafe { &mut *e };
    let Some(link) = e.m.bus().usb_link() else { return 1 };
    match link.submit(req) { Ok(()) => 0, Err(_) => 3 }
}

/// Plug the virtual host into the USB-OTG port (S3, P4 and S31 only; an emulator that already
/// has the host attached is refused). The port starts unpowered: follow with
/// `esp32sim_usb_port_op(0)` (VBUS on) and wait for `esp32sim_usb_port` to report connected.
/// Returns 0 attached, 1 this chip has no USB-OTG device port, 2 a null emulator, 3 the host
/// is already attached.
/// # Safety
/// `e` must be live and exclusively accessible.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_usb_attach(e: *mut Emu) -> u32 {
    if e.is_null() { return 2; }
    // SAFETY: the caller supplies the same guarantees this function advertises.
    let e = unsafe { &mut *e };
    if e.m.bus().usb_link().is_some() { return 3; }
    match e.m.bus().attach_usb_host(UsbTiming::default()) { Ok(()) => 0, Err(_) => 1 }
}

/// Queue a port operation: 0 VBUS on, 1 VBUS off, 2 bus reset, 3 suspend, 4 resume. Returns
/// 0 queued, 1 no host attached (`esp32sim_usb_attach` first), 2 bad arguments (a null
/// emulator or an op outside 0..=4), 3 the previous request has not been taken yet.
/// # Safety
/// `e` must be live and exclusively accessible.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_usb_port_op(e: *mut Emu, op: u32) -> u32 {
    let req = match op {
        0 => Request::Attach, 1 => Request::Detach, 2 => Request::Reset, 3 => Request::Suspend, 4 => Request::Resume,
        _ => return 2,
    };
    submit(e, req)
}

/// Queue a control transfer on endpoint 0 at endpoint-0 packet size `mps` (8, 16, 32 or 64 —
/// a host reads the first 8 descriptor bytes at 8, then re-reads at the descriptor's
/// `bMaxPacketSize0`): `setup` is the 8-byte SETUP packet, `data` the OUT data stage (length 0
/// for a control read — the direction and `wLength` come from `setup`, and the IN data is the
/// completion's data). Return codes as `esp32sim_usb_port_op`, plus 2 for a null `setup`, an
/// invalid `mps`, or an over-long data stage.
/// # Safety
/// `e` must be live and exclusively accessible; `setup` must be readable for 8 bytes and, for
/// nonzero `len`, `data` for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_usb_submit_control(e: *mut Emu, setup: *const u8, data: *const u8, len: usize, mps: u32) -> u32 {
    if setup.is_null() || len > MAX_USB_LEN || (len > 0 && data.is_null()) || ![8, 16, 32, 64].contains(&mps) { return 2; }
    // SAFETY: the caller supplies the same guarantees this function advertises.
    let setup: [u8; 8] = unsafe { bytes(setup, 8) }.try_into().unwrap();
    // SAFETY: the caller supplies the same guarantees this function advertises.
    let data = unsafe { bytes(data, len) }.to_vec();
    submit(e, Request::Control { setup, data, mps: mps as u16 })
}

/// Queue a bulk OUT transfer: endpoint number `ep` (0..=15, direction implied), packet size
/// `mps` (1..=2048), `data` the payload (a zero-length packet is queued when `len` is 0).
/// Return codes as `esp32sim_usb_port_op`, plus 2 for bad ep/mps/len or a null data pointer.
/// # Safety
/// `e` must be live and exclusively accessible; for nonzero `len`, `data` must be readable
/// for `len` bytes.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_usb_submit_bulk_out(e: *mut Emu, ep: u32, mps: u32, data: *const u8, len: usize) -> u32 {
    if ep > 15 || !(1..=2048).contains(&mps) || len > MAX_USB_LEN || (len > 0 && data.is_null()) { return 2; }
    // SAFETY: the caller supplies the same guarantees this function advertises.
    let data = unsafe { bytes(data, len) }.to_vec();
    submit(e, Request::BulkOut { ep: ep as u8, data, mps: mps as u16, zlp: false })
}

/// Queue a bulk IN transfer of up to `len` bytes from endpoint `ep` (0..=15) at packet size
/// `mps` (1..=2048); the completion's data is what the device sent (a short packet or `len`
/// bytes ends it). Return codes as `esp32sim_usb_port_op`, plus 2 for bad ep/mps/len.
/// # Safety
/// `e` must be live and exclusively accessible.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_usb_submit_bulk_in(e: *mut Emu, ep: u32, mps: u32, len: usize) -> u32 {
    if ep > 15 || !(1..=2048).contains(&mps) || len > MAX_USB_LEN { return 2; }
    submit(e, Request::BulkIn { ep: ep as u8, len, mps: mps as u16 })
}

/// The host port's status packed as bits: 0 VBUS power, 1 device connected (pull-up seen),
/// 2 port enabled (reset done), 3 suspended, 4 remote wakeup signalled, 8..9 speed
/// (0 none, 1 full, 2 high). `u32::MAX` when no host is attached (or `e` is null).
/// # Safety
/// `e` must be live and exclusively accessible (the link is borrowed mutably to refresh it).
#[no_mangle]
pub unsafe extern "C" fn esp32sim_usb_port(e: *mut Emu) -> u32 {
    if e.is_null() { return u32::MAX; }
    // SAFETY: the caller supplies the same guarantees this function advertises.
    let e = unsafe { &mut *e };
    let Some(link) = e.m.bus().usb_link() else { return u32::MAX };
    let p = link.port();
    let speed = match p.speed { None => 0, Some(esp_periph::usb_otg::Speed::Full) => 1, Some(esp_periph::usb_otg::Speed::High) => 2 };
    (p.power as u32) | (p.connected as u32) << 1 | (p.enabled as u32) << 2 | (p.suspended as u32) << 3
        | (p.remote_wakeup as u32) << 4 | speed << 8
}

/// Drain the finished request's completion into the taken slot (replacing the previous one)
/// and return 1, or 0 when no request has finished yet. The guest must run
/// (`esp32sim_run`) between submitting and taking: bus time only passes while it does.
/// # Safety
/// `e` must be live and exclusively accessible.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_usb_take(e: *mut Emu) -> usize {
    if e.is_null() { return 0; }
    // SAFETY: the caller supplies the same guarantees this function advertises.
    let e = unsafe { &mut *e };
    let Some(link) = e.m.bus().usb_link() else { return 0 };
    let Some(c) = link.take_completion() else { return 0 };
    let outcome = match &c.outcome {
        Outcome::Done(d) => (0, d.clone()), Outcome::Stall(d) => (1, d.clone()), Outcome::Babble(d) => (2, d.clone()),
        Outcome::Disconnected => (3, Vec::new()), Outcome::NotRunning => (4, Vec::new()), Outcome::Cancelled => (5, Vec::new()),
    };
    e.usb_taken = Some(UsbTaken { outcome: outcome.0, data: outcome.1, packets: c.packets, naks: c.naks });
    1
}

/// Outcome code of the last taken completion (0 done, 1 stall, 2 babble, 3 disconnected,
/// 4 not running, 5 cancelled); 0 when nothing was ever taken — valid only after
/// `esp32sim_usb_take` returned 1.
/// # Safety
/// `e` must be live and readable for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_usb_outcome(e: *const Emu) -> u32 {
    if e.is_null() { return 0; }
    // SAFETY: the caller supplies the same guarantees this function advertises.
    unsafe { &*e }.usb_taken.as_ref().map_or(0, |t| t.outcome)
}

/// Packet count of the last taken completion; 0 when nothing was ever taken.
/// # Safety
/// `e` must be live and readable for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_usb_packets(e: *const Emu) -> u32 {
    if e.is_null() { return 0; }
    // SAFETY: the caller supplies the same guarantees this function advertises.
    unsafe { &*e }.usb_taken.as_ref().map_or(0, |t| t.packets)
}

/// NAK count of the last taken completion (retries waited for the device); 0 when nothing was taken.
/// # Safety
/// `e` must be live and readable for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_usb_naks(e: *const Emu) -> u32 {
    if e.is_null() { return 0; }
    // SAFETY: the caller supplies the same guarantees this function advertises.
    unsafe { &*e }.usb_taken.as_ref().map_or(0, |t| t.naks)
}

/// Data bytes of the last taken completion, valid until the next `esp32sim_usb_take` or
/// emulator deletion. Null when nothing was taken (or it carried no data).
/// # Safety
/// `e` must be live and readable for this call. The returned bytes must not be modified.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_usb_ptr(e: *const Emu) -> *const u8 {
    if e.is_null() { return std::ptr::null(); }
    // SAFETY: the caller supplies the same guarantees this function advertises.
    unsafe { &*e }.usb_taken.as_ref().and_then(|t| (!t.data.is_empty()).then_some(t.data.as_ptr())).unwrap_or(std::ptr::null())
}

/// Data length of the last taken completion; 0 when nothing was taken.
/// # Safety
/// `e` must be live and readable for this call.
#[no_mangle]
pub unsafe extern "C" fn esp32sim_usb_len(e: *const Emu) -> usize {
    if e.is_null() { return 0; }
    // SAFETY: the caller supplies the same guarantees this function advertises.
    unsafe { &*e }.usb_taken.as_ref().map_or(0, |t| t.data.len())
}

#[cfg(test)]
mod tests {
    use super::super::*;

    /// ABI mechanics without firmware: attach refuses a second host, the port starts
    /// unpowered, submits validate their arguments and queue one request (a second is busy),
    /// and the take accessors are safe before anything was taken.
    #[test]
    fn usb_abi_attach_submit_and_take_without_firmware() {
        // SAFETY: the board string is readable for the call; the pointer is owned below.
        let e = unsafe { esp32sim_new(b"none".as_ptr(), 4, 8, 0) };
        assert!(!e.is_null());
        // SAFETY: `e` is the live emulator above, exclusively held until esp32sim_delete.
        unsafe {
            assert_eq!(esp32sim_usb_port(e), u32::MAX, "no host attached yet");
            assert_eq!(esp32sim_usb_attach(e), 0);
            assert_eq!(esp32sim_usb_attach(e), 3, "a second host is refused");
            assert_eq!(esp32sim_usb_port(e) & 1, 0, "the port starts unpowered");
            assert_eq!(esp32sim_usb_port_op(e, 9), 2, "unknown port op");
            assert_eq!(esp32sim_usb_port_op(e, 0), 0, "VBUS on queued");
            assert_eq!(esp32sim_usb_port_op(e, 0), 3, "one request in flight at a time");
            let setup = [0x80u8, 6, 0, 1, 0, 0, 64, 0];
            assert_eq!(esp32sim_usb_submit_control(e, setup.as_ptr(), std::ptr::null(), 0, 64), 3, "still busy");
            assert_eq!(esp32sim_usb_submit_control(e, setup.as_ptr(), std::ptr::null(), 0, 7), 2, "invalid EP0 packet size");
            assert_eq!(esp32sim_usb_submit_bulk_in(e, 16, 64, 64), 2, "endpoint past 15");
            assert_eq!(esp32sim_usb_take(e), 0, "nothing finishes without emulated time");
            assert_eq!(esp32sim_usb_len(e), 0);
            assert!(esp32sim_usb_ptr(e).is_null());
            esp32sim_delete(e);
        }
    }
}
