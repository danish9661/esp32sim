//! OTA-aware boot selection and multi-ELF symbol matching against a synthetic flash: a
//! partition table naming factory + ota_0 + ota_1 + otadata, minimal app images whose entry
//! points mark the slot, and minimal ELFs carrying an `esp_app_desc` plus one marker symbol.
use esp_soc::partition::{ota_select_crc, AppDesc, APP_DESC_MAGIC};

const FACTORY_ENTRY: u32 = 0x4037_0010;
const OTA0_ENTRY: u32 = 0x4037_0020;
const OTA1_ENTRY: u32 = 0x4037_0030;
const TABLE_OFF: usize = 0x8000;
const OTADATA_OFF: usize = 0xe000;
const FACTORY_OFF: usize = 0x10000;
const OTA0_OFF: usize = 0x11000;
const OTA1_OFF: usize = 0x12000;

fn entry(typ: u8, subtype: u8, offset: u32, size: u32, label: &str) -> [u8; 32] {
    let mut e = [0u8; 32];
    e[..2].copy_from_slice(&0x50aau16.to_le_bytes());
    e[2] = typ;
    e[3] = subtype;
    e[4..8].copy_from_slice(&offset.to_le_bytes());
    e[8..12].copy_from_slice(&size.to_le_bytes());
    e[12..12 + label.len()].copy_from_slice(label.as_bytes());
    e
}

fn partition_table() -> Vec<u8> {
    let mut t = Vec::new();
    for e in [
        entry(0x01, 0x00, OTADATA_OFF as u32, 0x2000, "otadata"),
        entry(0x00, 0x00, FACTORY_OFF as u32, 0x1000, "factory"),
        entry(0x00, 0x10, OTA0_OFF as u32, 0x1000, "ota_0"),
        entry(0x00, 0x11, OTA1_OFF as u32, 0x1000, "ota_1"),
    ] {
        t.extend_from_slice(&e);
    }
    let mut end = [0xffu8; 32];
    end[..2].copy_from_slice(&0xffffu16.to_le_bytes());
    t.extend_from_slice(&end);
    t
}

/// Two otadata sectors, erased except copy 0 with `seq` (optionally with a corrupted CRC).
fn otadata(seq: u32, corrupt_crc: bool) -> Vec<u8> {
    let mut d = vec![0xffu8; 0x2000];
    d[0..4].copy_from_slice(&seq.to_le_bytes());
    d[24..28].copy_from_slice(&esp_soc::partition::OTA_IMG_VALID.to_le_bytes());
    let crc = if corrupt_crc { ota_select_crc(seq) ^ 1 } else { ota_select_crc(seq) };
    d[28..32].copy_from_slice(&crc.to_le_bytes());
    d
}

/// A minimal ESP app image: header + one RAM segment whose first 256 bytes are the descriptor.
fn app_image(entry: u32, project: &str, version: &str) -> Vec<u8> {
    let mut image = vec![0u8; 32 + 256];
    image[0] = 0xe9;
    image[1] = 1;
    image[4..8].copy_from_slice(&entry.to_le_bytes());
    image[24..28].copy_from_slice(&0x4037_0000u32.to_le_bytes());
    image[28..32].copy_from_slice(&256u32.to_le_bytes());
    image[32..36].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
    image[32 + 16..32 + 16 + version.len()].copy_from_slice(version.as_bytes());
    image[32 + 48..32 + 48 + project.len()].copy_from_slice(project.as_bytes());
    image
}

fn write_flash(m: &mut esp32s3::Machine, otadata_seq: u32) {
    m.write_flash(TABLE_OFF, &partition_table()).unwrap();
    m.write_flash(OTADATA_OFF, &otadata(otadata_seq, false)).unwrap();
    m.write_flash(FACTORY_OFF, &app_image(FACTORY_ENTRY, "factoryapp", "1.0")).unwrap();
    m.write_flash(OTA0_OFF, &app_image(OTA0_ENTRY, "factoryapp", "1.1")).unwrap();
    m.write_flash(OTA1_OFF, &app_image(OTA1_ENTRY, "otaone", "2.0")).unwrap();
}

const DESC_ADDR: u32 = 0x3c00_0020;

/// A minimal ELF32: a `.flash.appdesc` section holding the descriptor, and a symtab with
/// `esp_app_desc` plus one uniquely named marker function at `marker_addr`.
fn elf_with_desc(project: &str, version: &str, marker: &str, marker_addr: u32) -> Vec<u8> {
    let mut desc = vec![0u8; 256];
    desc[..4].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
    desc[16..16 + version.len()].copy_from_slice(version.as_bytes());
    desc[48..48 + project.len()].copy_from_slice(project.as_bytes());
    let mut strtab = b"\0esp_app_desc\0".to_vec();
    let marker_name_off = strtab.len() as u32;
    strtab.extend_from_slice(marker.as_bytes());
    strtab.push(0);
    let shstrtab = b"\0.flash.appdesc\0.symtab\0.strtab\0.shstrtab\0";

    let mut d = vec![0u8; 52];
    d[..6].copy_from_slice(b"\x7fELF\x01\x01");
    let put = |d: &mut [u8], off: usize, v: u32| d[off..off + 4].copy_from_slice(&v.to_le_bytes());
    let desc_off = d.len();
    d.extend_from_slice(&desc);
    let symtab_off = d.len();
    for (name, value, size, info, shndx) in [(1u32, DESC_ADDR, 256u32, 0x11u8, 1u16), (marker_name_off, marker_addr, 16, 0x12, 1)] {
        let at = d.len();
        d.resize(at + 16, 0);
        d[at..at + 4].copy_from_slice(&name.to_le_bytes());
        d[at + 4..at + 8].copy_from_slice(&value.to_le_bytes());
        d[at + 8..at + 12].copy_from_slice(&size.to_le_bytes());
        d[at + 12] = info;
        d[at + 14..at + 16].copy_from_slice(&shndx.to_le_bytes());
    }
    let strtab_off = d.len();
    d.extend_from_slice(&strtab);
    let shstrtab_off = d.len();
    d.extend_from_slice(shstrtab);
    let shoff = d.len();
    let sections: [(u32, u32, u32, u32, u32, u32, u32); 5] = [
        // name, type, flags, addr, offset, size, link (info/align/entsize filled per-section below)
        (0, 0, 0, 0, 0, 0, 0),
        (1, 1, 2, DESC_ADDR, desc_off as u32, 256, 0), // .flash.appdesc PROGBITS alloc
        (16, 2, 0, 0, symtab_off as u32, 32, 3),       // .symtab -> .strtab
        (24, 3, 0, 0, strtab_off as u32, strtab.len() as u32, 0),
        (32, 3, 0, 0, shstrtab_off as u32, shstrtab.len() as u32, 0),
    ];
    d.resize(shoff + 5 * 40, 0);
    for (i, (name, typ, flags, addr, off, size, link)) in sections.iter().enumerate() {
        let at = shoff + i * 40;
        d[at..at + 4].copy_from_slice(&name.to_le_bytes());
        d[at + 4..at + 8].copy_from_slice(&typ.to_le_bytes());
        d[at + 8..at + 12].copy_from_slice(&flags.to_le_bytes());
        d[at + 12..at + 16].copy_from_slice(&addr.to_le_bytes());
        d[at + 16..at + 20].copy_from_slice(&off.to_le_bytes());
        d[at + 20..at + 24].copy_from_slice(&size.to_le_bytes());
        d[at + 24..at + 28].copy_from_slice(&link.to_le_bytes());
        if *typ == 2 { d[at + 36..at + 40].copy_from_slice(&16u32.to_le_bytes()); } // symtab entsize
    }
    put(&mut d, 32, shoff as u32);
    d[40..42].copy_from_slice(&52u16.to_le_bytes());
    d[42..44].copy_from_slice(&32u16.to_le_bytes());
    d[46..48].copy_from_slice(&40u16.to_le_bytes());
    d[48..50].copy_from_slice(&5u16.to_le_bytes());
    d[50..52].copy_from_slice(&4u16.to_le_bytes());
    d
}

fn machine() -> esp32s3::Machine {
    let mut m = esp32s3::machine([1, 2, 3, 4, 5, 6]);
    m.console.capture = true;
    m
}

#[test]
fn boot_app_auto_selects_the_otadata_slot() {
    let mut m = machine();
    write_flash(&mut m, 2);
    let selected = m.selected_boot_partition().unwrap();
    assert_eq!((selected.label.as_str(), selected.offset), ("ota_1", OTA1_OFF as u32));
    assert_eq!(m.boot_app_auto().unwrap(), OTA1_ENTRY);
    assert_eq!(m.cores[0].pc, OTA1_ENTRY);
}

#[test]
fn boot_app_auto_falls_back_to_factory_on_a_corrupt_otadata_crc() {
    let mut m = machine();
    m.write_flash(TABLE_OFF, &partition_table()).unwrap();
    m.write_flash(OTADATA_OFF, &otadata(2, true)).unwrap();
    m.write_flash(FACTORY_OFF, &app_image(FACTORY_ENTRY, "factoryapp", "1.0")).unwrap();
    m.write_flash(OTA1_OFF, &app_image(OTA1_ENTRY, "otaone", "2.0")).unwrap();
    assert_eq!(m.boot_app_auto().unwrap(), FACTORY_ENTRY);
}

#[test]
fn boot_app_auto_without_a_partition_table_errors_and_the_fixed_offset_still_boots() {
    let mut m = machine();
    let err = m.boot_app_auto().unwrap_err();
    assert!(err.contains("partition table"), "{err}");
    m.write_flash(0x10000, &app_image(FACTORY_ENTRY, "factoryapp", "1.0")).unwrap();
    assert_eq!(m.boot_app(0x10000).unwrap(), FACTORY_ENTRY);
}

#[test]
fn symbols_follow_the_booted_app_and_a_host_swapped_image() {
    let mut m = machine();
    // ELFs loaded before any flash: the first is applied, as before.
    m.add_symbols(&elf_with_desc("factoryapp", "1.0", "factory_marker", 0x4037_1000)).unwrap();
    m.add_symbols(&elf_with_desc("otaone", "2.0", "ota1_marker", 0x4037_2000)).unwrap();
    assert_eq!(m.sym_addr("factory_marker"), Some(0x4037_1000));
    assert_eq!(m.sym_addr("ota1_marker"), None);

    write_flash(&mut m, 2);
    assert_eq!(m.boot_app_auto().unwrap(), OTA1_ENTRY);
    assert_eq!(m.sym_addr("ota1_marker"), Some(0x4037_2000));
    assert_eq!(m.sym_addr("factory_marker"), None);
    assert_eq!(m.sym(0x4037_2000), "ota1_marker");

    // The host swaps the ota_1 image for the factory build; a reboot re-matches the symbols.
    m.write_flash(OTA1_OFF, &app_image(OTA1_ENTRY, "factoryapp", "1.0")).unwrap();
    m.reboot();
    assert_eq!(m.sym_addr("factory_marker"), Some(0x4037_1000));
    assert_eq!(m.sym_addr("ota1_marker"), None);
}

#[test]
fn a_mismatched_single_elf_is_kept() {
    let mut m = machine();
    m.add_symbols(&elf_with_desc("factoryapp", "1.0", "factory_marker", 0x4037_1000)).unwrap();
    write_flash(&mut m, 2);
    assert_eq!(m.boot_app_auto().unwrap(), OTA1_ENTRY);
    // No ELF matches the ota_1 app: the only ELF's symbols stay (and a mismatch is logged).
    assert_eq!(m.sym_addr("factory_marker"), Some(0x4037_1000));
    let desc = AppDesc { project_name: "otaone".into(), version: "2.0".into() };
    assert!(desc.matches(&AppDesc { project_name: "otaone".into(), version: "2.0".into() }));
}
