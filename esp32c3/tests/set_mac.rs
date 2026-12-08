//! `esp32sim_set_mac` (SocBus::set_mac) before boot: the factory MAC in BLK1 words 0x44/0x48 is
//! what firmware and the BLE/WiFi controllers read, so it must follow the host-set address.
#[test]
fn set_mac_rewrites_the_efuse_mac_words() {
    let mut m = esp32c3::machine([0xaa; 6], 4 << 20);
    let hi = m.bus.periph.efuse.read(0x48) & 0xffff_0000;
    esp_soc::SocBus::set_mac(&mut m.bus, [0x3c, 0x84, 0x27, 0xb6, 0xa7, 0x1c]);
    assert_eq!(m.bus.periph.efuse.read(0x44), u32::from_be_bytes([0x27, 0xb6, 0xa7, 0x1c]));
    assert_eq!(m.bus.periph.efuse.read(0x48), hi | (0x3c << 8) | 0x84);
}
