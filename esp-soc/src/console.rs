//! Names shared by native and browser console selectors.
use crate::Console;

impl Console {
    /// USB-CDC, UART0 and UART1/2 occupy bits 0, 1 and 2 respectively.
    pub fn parse_mask(name: &str) -> Option<u32> {
        Some(match name {
            "usb" => 1,
            "uart" | "uart0" => 2,
            "both" => 3,
            "all" => 7,
            "none" => 0,
            _ => return None,
        })
    }

    /// Choose which consoles reach web clients (the machine's web push, never stdout and never
    /// serial input), by the WASM ABI's mode numbers: 0 = both, every tagged source as before
    /// (USB, UART0 and UART1/2); 1 = UART0 only; 2 = USB only. Any other mode leaves the choice
    /// unchanged and returns false, so a host's bad argument never silences or widens the console.
    pub fn set_web_console(&mut self, mode: u32) -> bool {
        self.web_mask = match mode {
            0 => 7,
            1 => 2,
            2 => 1,
            _ => return false,
        };
        true
    }
}
