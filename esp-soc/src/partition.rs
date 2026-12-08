//! ESP-IDF partition-table, otadata and app-descriptor parsing (pure functions over flash bytes).
//!
//! Layouts and the selection algorithm follow ESP-IDF 5.5.4 (read in `~/esp-idf-v5.5.4`):
//! - `esp_partition_info_t` (32 bytes) and the type/subtype constants:
//!   `components/bootloader_support/include/esp_flash_partitions.h` (`ESP_PARTITION_MAGIC 0x50AA`,
//!   `PART_TYPE_APP`/`PART_TYPE_DATA`, `PART_SUBTYPE_FACTORY`, `PART_SUBTYPE_OTA_FLAG`/`_MASK`,
//!   `PART_SUBTYPE_TEST`, `PART_SUBTYPE_DATA_OTA` — note otadata is type data `0x01`, subtype `0x00`).
//!   Table `offset` is `ESP_PARTITION_TABLE_OFFSET` (`CONFIG_PARTITION_TABLE_OFFSET`, default `0x8000`),
//!   max length `ESP_PARTITION_TABLE_MAX_LEN` (`0xC00`), and the MD5/terminator handling mirrors
//!   `esp_partition_table_verify` in `components/bootloader_support/src/flash_partitions.c`
//!   (the MD5 entry is skipped here, not verified: this is a host-side reader, and the guest
//!   bootloader still verifies it when it runs).
//! - `esp_ota_select_entry_t` (32 bytes: `ota_seq`, `seq_label[20]`, `ota_state`, `crc`) in the same
//!   header; the two copies sit one SPI sector (`0x1000`) apart (`bootloader_common_read_otadata`,
//!   `components/bootloader_support/src/bootloader_utility.c`, requiring >= 2 sectors).
//!   Validity is `bootloader_common_ota_select_valid` and the CRC is
//!   `bootloader_common_ota_select_crc` = `esp_rom_crc32_le(UINT32_MAX, &ota_seq, 4)`
//!   (`components/bootloader_support/src/bootloader_common_loader.c`); the reflected CRC-32
//!   (poly `0x04c11db7`, `components/esp_rom/include/esp_rom_crc.h`) is reimplemented below from
//!   that description, constants only — no IDF code is linked.
//! - Boot-slot choice: `bootloader_utility_get_selected_boot_partition` picks the active otadata
//!   copy (`bootloader_common_get_active_otadata`: the valid copy with the larger `ota_seq`,
//!   `bootloader_common_select_otadata(..., max=true)`), maps `(ota_seq - 1) % app_count` to an OTA
//!   slot, else factory. `bootloader_utility_load_boot_image` then tries, from the start index
//!   backwards down to factory (`FACTORY_INDEX = -1`), then forwards through the remaining OTA
//!   slots, then the test app. [`PartitionTable::boot_candidates`] returns exactly that order.
//! - `esp_app_desc_t` (magic `0xABCD5432`): `components/esp_app_format/include/esp_app_desc.h`
//!   (`version[32]` at 16, `project_name[32]` at 48). In a raw app image it sits at
//!   `sizeof(esp_image_header_t) + sizeof(esp_image_segment_header_t)` = 24 + 8 = 32
//!   (`bootloader_common_get_partition_description` in `bootloader_utility.c`; header sizes in
//!   `components/bootloader_support/include/esp_app_format.h`).

/// Default flash offset of the partition table (`CONFIG_PARTITION_TABLE_OFFSET`).
pub const PARTITION_TABLE_OFFSET: usize = 0x8000;
/// `ESP_PARTITION_TABLE_MAX_LEN`: table image size including the terminating entry.
pub const PARTITION_TABLE_MAX_LEN: usize = 0xC00;
/// `sizeof(esp_partition_info_t)`.
pub const PARTITION_ENTRY_SIZE: usize = 32;

const PARTITION_MAGIC: u16 = 0x50AA;
const PARTITION_MAGIC_MD5: u16 = 0xEBEB;

/// `PART_TYPE_APP`.
pub const TYPE_APP: u8 = 0x00;
/// `PART_TYPE_DATA`.
pub const TYPE_DATA: u8 = 0x01;
/// `PART_SUBTYPE_FACTORY` (app).
pub const SUBTYPE_FACTORY: u8 = 0x00;
/// `PART_SUBTYPE_OTA_FLAG`: OTA app subtypes are `0x10..=0x1f`.
pub const SUBTYPE_OTA_FLAG: u8 = 0x10;
/// `PART_SUBTYPE_OTA_MASK`.
pub const SUBTYPE_OTA_MASK: u8 = 0x0f;
/// `PART_SUBTYPE_TEST` (app).
pub const SUBTYPE_APP_TEST: u8 = 0x20;
/// `PART_SUBTYPE_DATA_OTA` (data): the otadata partition.
pub const SUBTYPE_DATA_OTA: u8 = 0x00;

/// One `esp_partition_info_t` entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Partition {
    pub typ: u8,
    pub subtype: u8,
    pub offset: u32,
    pub size: u32,
    pub label: String,
    pub flags: u32,
}

impl Partition {
    /// Factory app: type app, subtype `0x00`.
    pub fn is_factory_app(&self) -> bool { self.typ == TYPE_APP && self.subtype == SUBTYPE_FACTORY }
    /// OTA slot index (`subtype & 0x0f`) for app subtypes `0x10..=0x1f`, else `None`.
    pub fn ota_index(&self) -> Option<usize> {
        if self.typ == TYPE_APP && self.subtype & !SUBTYPE_OTA_MASK == SUBTYPE_OTA_FLAG {
            Some((self.subtype & SUBTYPE_OTA_MASK) as usize)
        } else { None }
    }
    pub fn is_ota_app(&self) -> bool { self.ota_index().is_some() }
    /// Test app: type app, subtype `0x20`.
    pub fn is_test_app(&self) -> bool { self.typ == TYPE_APP && self.subtype == SUBTYPE_APP_TEST }
    /// Otadata: type data (`0x01`), subtype `0x00` (`PART_SUBTYPE_DATA_OTA`).
    pub fn is_ota_data(&self) -> bool { self.typ == TYPE_DATA && self.subtype == SUBTYPE_DATA_OTA }
}

fn fixed_str(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

/// Parse an `esp_partition_info_t` table image (the bytes at [`PARTITION_TABLE_OFFSET`]).
///
/// Mirrors `esp_partition_table_verify`: entries must carry magic `0x50AA`, at most one MD5 entry
/// (`0xEBEB`, skipped — see the module docs), and a terminating `0xFFFF`/`0xff`/`0xff` entry after
/// at least one real entry. An empty first record or a missing terminator is an error.
pub fn parse_partition_table(data: &[u8]) -> Result<Vec<Partition>, String> {
    let mut partitions = Vec::new();
    let mut md5_seen = false;
    let max_entries = PARTITION_TABLE_MAX_LEN / PARTITION_ENTRY_SIZE;
    for i in 0..max_entries {
        let Some(entry) = data.get(i * PARTITION_ENTRY_SIZE..(i + 1) * PARTITION_ENTRY_SIZE) else {
            return Err("partition table has no terminating entry".into());
        };
        let magic = u16::from_le_bytes(entry[..2].try_into().unwrap());
        let (typ, subtype) = (entry[2], entry[3]);
        if magic == PARTITION_MAGIC {
            partitions.push(Partition {
                typ,
                subtype,
                offset: u32::from_le_bytes(entry[4..8].try_into().unwrap()),
                size: u32::from_le_bytes(entry[8..12].try_into().unwrap()),
                label: fixed_str(&entry[12..28]),
                flags: u32::from_le_bytes(entry[28..32].try_into().unwrap()),
            });
        } else if magic == PARTITION_MAGIC_MD5 {
            if md5_seen { return Err("partition table has more than one MD5 entry".into()); }
            md5_seen = true;
        } else if magic == 0xffff && typ == 0xff && subtype == 0xff {
            if i == 0 { return Err("partition table is empty".into()); }
            return Ok(partitions);
        } else {
            return Err(format!("partition {i} has invalid magic {magic:#x}"));
        }
    }
    Err("partition table has no terminating entry".into())
}

/// A parsed partition table.
#[derive(Clone, Debug, Default)]
pub struct PartitionTable {
    partitions: Vec<Partition>,
}

impl PartitionTable {
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        Ok(Self { partitions: parse_partition_table(data)? })
    }

    /// The table at [`PARTITION_TABLE_OFFSET`] in a whole flash image; `None` if absent/invalid.
    pub fn from_flash(flash: &[u8]) -> Option<Self> {
        Self::parse(flash.get(PARTITION_TABLE_OFFSET..PARTITION_TABLE_OFFSET + PARTITION_TABLE_MAX_LEN)?).ok()
    }

    pub fn partitions(&self) -> &[Partition] { &self.partitions }

    pub fn factory(&self) -> Option<&Partition> { self.partitions.iter().find(|p| p.is_factory_app()) }
    pub fn test_app(&self) -> Option<&Partition> { self.partitions.iter().find(|p| p.is_test_app()) }
    pub fn ota_data(&self) -> Option<&Partition> { self.partitions.iter().find(|p| p.is_ota_data()) }

    /// OTA app partitions ordered by slot index (a repeated subtype keeps the last entry, as the
    /// bootloader's `bs->ota[subtype & mask] = pos` assignment does).
    pub fn ota_slots(&self) -> Vec<&Partition> {
        let mut slots: Vec<Option<&Partition>> = vec![None; 16];
        for p in &self.partitions {
            if let Some(index) = p.ota_index() { slots[index] = Some(p); }
        }
        slots.into_iter().flatten().collect()
    }

    /// Number of OTA slots present — the bootloader's `bs->app_count` for dense tables
    /// (`ota_0..ota_n` without gaps, which is what IDF generates), counted over present slots here
    /// so a sparse table still maps `(ota_seq - 1) % app_count` onto a slot that exists.
    pub fn app_count(&self) -> usize { self.ota_slots().len() }

    /// Boot candidates in the order `bootloader_utility_load_boot_image` tries them: from the
    /// selected index (`(ota_seq - 1) % app_count` of the active otadata copy, or factory when
    /// otadata is absent/both-invalid — `bootloader_utility_get_selected_boot_partition`)
    /// backwards down to and including factory, then the remaining OTA slots forwards, then the
    /// test app. Zero-size/missing slots are skipped, as `index_to_partition` + `try_load_partition`
    /// skip them. `otadata` is `None` when the flash carries no readable otadata partition.
    pub fn boot_candidates(&self, otadata: Option<&[OtaSelectEntry; 2]>) -> Vec<Partition> {
        let factory = self.factory();
        let otas = self.ota_slots();
        let app_count = otas.len();
        // FACTORY_INDEX (-1) in the bootloader; OTA slots are 0..app_count.
        let start: i32 = match otadata {
            Some(entries) if !(entries.iter().all(|e| e.is_invalid()) || app_count == 0) => {
                match active_otadata(entries) {
                    Some(active) => (entries[active].ota_seq.wrapping_sub(1) % app_count as u32) as i32,
                    // No valid copy (e.g. CRC mismatch on both): the bootloader falls back to
                    // FACTORY_INDEX, whose forward sweep still reaches every OTA slot.
                    None => -1,
                }
            }
            // Both copies invalid/empty: factory if present, else OTA slot 0 (and ota_has_initial_contents).
            Some(_) if factory.is_none() => 0,
            // No otadata partition (ota_info.offset == 0), or factory is the default.
            _ => -1,
        };
        let at = |index: i32| -> Option<&Partition> {
            if index == -1 { factory } else if index >= 0 { otas.get(index as usize).copied() } else { None }
        };
        let mut candidates = Vec::new();
        let push = |partition: Option<&Partition>, candidates: &mut Vec<Partition>| {
            if let Some(p) = partition.filter(|p| p.size != 0) { candidates.push((*p).clone()); }
        };
        let mut index = start;
        while index >= -1 {
            push(at(index), &mut candidates);
            index -= 1;
        }
        for index in (start + 1)..app_count as i32 {
            push(at(index), &mut candidates);
        }
        push(self.test_app(), &mut candidates);
        candidates
    }

    /// [`PartitionTable::boot_candidates`] for a whole flash image (table at
    /// [`PARTITION_TABLE_OFFSET`], otadata from its partition when present and >= 2 sectors).
    /// `None` when the flash holds no valid partition table.
    pub fn boot_candidates_from_flash(flash: &[u8]) -> Option<Vec<Partition>> {
        let table = Self::from_flash(flash)?;
        let otadata = table.ota_data().filter(|p| (p.size as usize) >= 2 * OTADATA_SECTOR_SIZE).and_then(|p| {
            let off = p.offset as usize;
            flash.get(off..off + OTADATA_SECTOR_SIZE + OtaSelectEntry::SIZE).and_then(parse_otadata)
        });
        Some(table.boot_candidates(otadata.as_ref()))
    }
}

// --------------------------------------------------------------------------- otadata

/// `SPI_SEC_SIZE`: the two otadata copies sit one sector apart.
pub const OTADATA_SECTOR_SIZE: usize = 0x1000;

/// `ESP_OTA_IMG_NEW`.
pub const OTA_IMG_NEW: u32 = 0x0;
/// `ESP_OTA_IMG_PENDING_VERIFY`.
pub const OTA_IMG_PENDING_VERIFY: u32 = 0x1;
/// `ESP_OTA_IMG_VALID`.
pub const OTA_IMG_VALID: u32 = 0x2;
/// `ESP_OTA_IMG_INVALID`.
pub const OTA_IMG_INVALID: u32 = 0x3;
/// `ESP_OTA_IMG_ABORTED`.
pub const OTA_IMG_ABORTED: u32 = 0x4;
/// `ESP_OTA_IMG_UNDEFINED` (never written by the app; still bootable).
pub const OTA_IMG_UNDEFINED: u32 = u32::MAX;

/// One 32-byte `esp_ota_select_entry_t` copy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OtaSelectEntry {
    pub ota_seq: u32,
    pub seq_label: [u8; 20],
    pub ota_state: u32,
    pub crc: u32,
}

impl OtaSelectEntry {
    pub const SIZE: usize = 32;

    pub fn parse(data: &[u8]) -> Option<Self> {
        let d = data.get(..Self::SIZE)?;
        Some(Self {
            ota_seq: u32::from_le_bytes(d[0..4].try_into().unwrap()),
            seq_label: d[4..24].try_into().unwrap(),
            ota_state: u32::from_le_bytes(d[24..28].try_into().unwrap()),
            crc: u32::from_le_bytes(d[28..32].try_into().unwrap()),
        })
    }

    /// An erased-flash copy (all `0xff`): sequence `UINT32_MAX`, hence invalid.
    pub fn erased() -> Self { Self { ota_seq: u32::MAX, seq_label: [0xff; 20], ota_state: u32::MAX, crc: u32::MAX } }

    pub fn computed_crc(&self) -> u32 { ota_select_crc(self.ota_seq) }

    /// `bootloader_common_ota_select_invalid`: erased sequence, or a state that must not boot.
    pub fn is_invalid(&self) -> bool {
        self.ota_seq == u32::MAX || self.ota_state == OTA_IMG_INVALID || self.ota_state == OTA_IMG_ABORTED
    }

    /// `bootloader_common_ota_select_valid`: not invalid and the CRC over `ota_seq` matches.
    pub fn is_valid(&self) -> bool { !self.is_invalid() && self.crc == self.computed_crc() }
}

/// The two otadata copies at the start of the otadata partition (copy 1 one sector in), as
/// `bootloader_common_read_otadata` reads them. Needs at least sector + one entry of bytes.
pub fn parse_otadata(data: &[u8]) -> Option<[OtaSelectEntry; 2]> {
    let first = OtaSelectEntry::parse(data)?;
    let second = OtaSelectEntry::parse(data.get(OTADATA_SECTOR_SIZE..)?)?;
    Some([first, second])
}

/// `bootloader_common_select_otadata(..., max=true)` via `bootloader_common_get_active_otadata`:
/// the valid copy with the larger `ota_seq` (copy 0 on a tie), else the only valid copy.
pub fn active_otadata(entries: &[OtaSelectEntry; 2]) -> Option<usize> {
    match (entries[0].is_valid(), entries[1].is_valid()) {
        (true, true) => Some(if entries[1].ota_seq > entries[0].ota_seq { 1 } else { 0 }),
        (true, false) => Some(0),
        (false, true) => Some(1),
        (false, false) => None,
    }
}

/// Reflected CRC-32 table for polynomial `0x04c11db7` (`esp_rom_crc.h`); the entries are the ones
/// in the ROM's `crc32_le_table` (`components/esp_rom/linux/esp_rom_crc.c`).
const fn crc32_le_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
}
const CRC32_LE_TABLE: [u32; 256] = crc32_le_table();

/// `esp_rom_crc32_le(crc, buf, len)`: invert, run the reflected table, invert.
fn rom_crc32_le(crc: u32, buf: &[u8]) -> u32 {
    let mut crc = !crc;
    for &b in buf {
        crc = CRC32_LE_TABLE[((crc ^ b as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

/// `bootloader_common_ota_select_crc`: CRC-32 (ROM LE variant, initial `UINT32_MAX`) of the
/// four little-endian bytes of `ota_seq` only — *not* of the whole 32-byte entry.
pub fn ota_select_crc(ota_seq: u32) -> u32 {
    rom_crc32_le(u32::MAX, &ota_seq.to_le_bytes())
}

// --------------------------------------------------------------------------- app descriptor

/// `ESP_APP_DESC_MAGIC_WORD`.
pub const APP_DESC_MAGIC: u32 = 0xABCD_5432;
/// Offset of `esp_app_desc_t` in a raw app image: image header (24) + first segment header (8),
/// per `bootloader_common_get_partition_description`.
pub const APP_DESC_OFFSET_IN_IMAGE: usize = 32;
/// `sizeof(esp_app_desc_t)`.
pub const APP_DESC_SIZE: usize = 256;

/// The `version` / `project_name` strings of an `esp_app_desc_t`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppDesc {
    pub version: String,
    pub project_name: String,
}

impl AppDesc {
    /// The descriptor bytes themselves (from an ELF's `esp_app_desc` symbol or a raw image):
    /// magic at 0, `version[32]` at 16, `project_name[32]` at 48.
    pub fn from_desc_bytes(data: &[u8]) -> Option<Self> {
        let d = data.get(..80)?;
        if d[..4] != APP_DESC_MAGIC.to_le_bytes() { return None; }
        Some(Self { version: fixed_str(&d[16..48]), project_name: fixed_str(&d[48..80]) })
    }

    /// Same project and version (an empty project name matches nothing).
    pub fn matches(&self, other: &AppDesc) -> bool {
        !self.project_name.is_empty() && self.project_name == other.project_name && self.version == other.version
    }
}

/// The app descriptor at [`APP_DESC_OFFSET_IN_IMAGE`] in a raw app image starting at `image[0]`,
/// `None` when the bytes are too short or the magic word is wrong (erased flash included).
pub fn app_desc_from_image(image: &[u8]) -> Option<AppDesc> {
    let desc = image.get(APP_DESC_OFFSET_IN_IMAGE..APP_DESC_OFFSET_IN_IMAGE + APP_DESC_SIZE)?;
    AppDesc::from_desc_bytes(desc)
}

/// Index of the first available descriptor matching `target` (`project_name` + `version`).
pub fn select_elf_index(target: &AppDesc, available: &[Option<AppDesc>]) -> Option<usize> {
    available.iter().position(|d| d.as_ref().is_some_and(|d| d.matches(target)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(typ: u8, subtype: u8, offset: u32, size: u32, label: &str) -> [u8; 32] {
        let mut e = [0u8; 32];
        e[..2].copy_from_slice(&PARTITION_MAGIC.to_le_bytes());
        e[2] = typ;
        e[3] = subtype;
        e[4..8].copy_from_slice(&offset.to_le_bytes());
        e[8..12].copy_from_slice(&size.to_le_bytes());
        e[12..12 + label.len()].copy_from_slice(label.as_bytes());
        e
    }

    fn table(entries: &[[u8; 32]]) -> Vec<u8> {
        let mut t = Vec::new();
        for e in entries { t.extend_from_slice(e); }
        let mut end = [0xffu8; 32];
        end[..2].copy_from_slice(&0xffffu16.to_le_bytes());
        t.extend_from_slice(&end);
        t
    }

    fn table_with_factory_otas() -> PartitionTable {
        PartitionTable::parse(&table(&[
            entry(TYPE_DATA, 0x02, 0x9000, 0x6000, "nvs"),
            entry(TYPE_DATA, SUBTYPE_DATA_OTA, 0xe000, 0x2000, "otadata"),
            entry(TYPE_APP, SUBTYPE_FACTORY, 0x10000, 0x100000, "factory"),
            entry(TYPE_APP, 0x10, 0x110000, 0x100000, "ota_0"),
            entry(TYPE_APP, 0x11, 0x210000, 0x100000, "ota_1"),
            entry(TYPE_APP, SUBTYPE_APP_TEST, 0x310000, 0x100000, "test"),
        ])).unwrap()
    }

    fn otadata_entry(seq: u32, state: u32) -> OtaSelectEntry {
        OtaSelectEntry { ota_seq: seq, seq_label: [0; 20], ota_state: state, crc: ota_select_crc(seq) }
    }

    fn labels(candidates: &[Partition]) -> Vec<&str> {
        candidates.iter().map(|p| p.label.as_str()).collect()
    }

    #[test]
    fn parses_entries_and_classifies_them() {
        let t = table_with_factory_otas();
        assert_eq!(t.partitions().len(), 6);
        assert_eq!(t.factory().unwrap().offset, 0x10000);
        assert_eq!(t.factory().unwrap().label, "factory");
        assert_eq!(t.ota_data().unwrap().offset, 0xe000);
        assert!(t.ota_data().unwrap().is_ota_data());
        let otas: Vec<String> = t.ota_slots().iter().map(|p| p.label.clone()).collect();
        assert_eq!(otas, ["ota_0", "ota_1"]);
        assert_eq!(t.app_count(), 2);
        assert_eq!(t.test_app().unwrap().offset, 0x310000);
        // A data partition with subtype 0x01 is RF data, not otadata.
        let nvs = &t.partitions()[0];
        assert!(!nvs.is_ota_data() && nvs.ota_index().is_none() && !nvs.is_factory_app());
    }

    #[test]
    fn skips_the_md5_entry_and_rejects_bad_tables() {
        let mut t = table(&[entry(TYPE_APP, SUBTYPE_FACTORY, 0x10000, 0x1000, "factory")]);
        // Insert an MD5 entry before the terminator.
        let mut md5 = [0u8; 32];
        md5[..2].copy_from_slice(&PARTITION_MAGIC_MD5.to_le_bytes());
        t.splice(t.len() - 32..t.len() - 32, md5);
        assert_eq!(parse_partition_table(&t).unwrap().len(), 1);

        assert!(parse_partition_table(&[]).is_err());
        let mut bad = table(&[entry(TYPE_APP, 0, 0x10000, 0x1000, "x")]);
        bad[0] = 0x34; // corrupt the magic
        assert!(parse_partition_table(&bad).is_err());
        let no_end: Vec<u8> = table(&[entry(TYPE_APP, 0, 0x10000, 0x1000, "x")])[..32].to_vec();
        assert!(parse_partition_table(&no_end).is_err());
        let mut empty = vec![0xffu8; 32];
        empty[..2].copy_from_slice(&0xffffu16.to_le_bytes());
        assert!(parse_partition_table(&empty).is_err());
    }

    #[test]
    fn ota_crc_matches_the_rom_vectors() {
        // esp_rom_crc32_le(UINT32_MAX, seq_le) computed from the ROM algorithm (reflected
        // 0x04c11db7, invert-in/out): seq 0 -> 0xffffffff, 1 -> 0x4743989a, 2 -> 0x55f63774.
        assert_eq!(ota_select_crc(0), 0xffff_ffff);
        assert_eq!(ota_select_crc(1), 0x4743_989a);
        assert_eq!(ota_select_crc(2), 0x55f6_3774);
    }

    #[test]
    fn otadata_validity_and_active_copy_follow_idf() {
        let erased = OtaSelectEntry { ota_seq: u32::MAX, seq_label: [0xff; 20], ota_state: u32::MAX, crc: u32::MAX };
        assert!(erased.is_invalid() && !erased.is_valid());

        // Aborted/invalid states never validate, even with a correct CRC.
        assert!(!otadata_entry(1, OTA_IMG_ABORTED).is_valid());
        assert!(!otadata_entry(1, OTA_IMG_INVALID).is_valid());
        assert!(otadata_entry(1, OTA_IMG_VALID).is_valid());
        assert!(otadata_entry(1, OTA_IMG_UNDEFINED).is_valid());

        // A corrupted CRC invalidates the copy.
        let mut bad = otadata_entry(2, OTA_IMG_VALID);
        bad.crc ^= 1;
        assert!(!bad.is_valid() && !bad.is_invalid());

        // Both valid: larger seq wins; tie picks copy 0. One valid: that copy. None: None.
        assert_eq!(active_otadata(&[otadata_entry(1, OTA_IMG_VALID), otadata_entry(2, OTA_IMG_VALID)]), Some(1));
        assert_eq!(active_otadata(&[otadata_entry(2, OTA_IMG_VALID), otadata_entry(1, OTA_IMG_VALID)]), Some(0));
        assert_eq!(active_otadata(&[otadata_entry(1, OTA_IMG_VALID), otadata_entry(1, OTA_IMG_VALID)]), Some(0));
        assert_eq!(active_otadata(&[bad, otadata_entry(1, OTA_IMG_VALID)]), Some(1));
        assert_eq!(active_otadata(&[bad, erased]), None);
    }

    #[test]
    fn parses_both_otadata_copies_a_sector_apart() {
        let mut data = vec![0xffu8; 0x2000];
        let put = |data: &mut [u8], at: usize, e: &OtaSelectEntry| {
            data[at..at + 4].copy_from_slice(&e.ota_seq.to_le_bytes());
            data[at + 24..at + 28].copy_from_slice(&e.ota_state.to_le_bytes());
            data[at + 28..at + 32].copy_from_slice(&e.crc.to_le_bytes());
        };
        put(&mut data, 0, &otadata_entry(3, OTA_IMG_VALID));
        put(&mut data, OTADATA_SECTOR_SIZE, &otadata_entry(2, OTA_IMG_VALID));
        let [a, b] = parse_otadata(&data).unwrap();
        assert_eq!((a.ota_seq, a.ota_state), (3, OTA_IMG_VALID));
        assert_eq!(b.ota_seq, 2);
        assert_eq!(active_otadata(&[a, b]), Some(0));
        assert!(parse_otadata(&data[..64]).is_none());
    }

    #[test]
    fn boot_order_starts_at_the_otadata_slot_then_walks_back_and_forwards() {
        let t = table_with_factory_otas();
        // seq 2 -> (2-1) % 2 = 1 -> ota_1, then backwards ota_0, factory, then test.
        let entries = [otadata_entry(2, OTA_IMG_VALID), otadata_entry(u32::MAX, OTA_IMG_UNDEFINED)];
        // The erased second copy is invalid, so copy 0 is active.
        assert_eq!(labels(&t.boot_candidates(Some(&entries))), ["ota_1", "ota_0", "factory", "test"]);
        // seq wraps modulo app_count: seq 5 -> (5-1) % 2 = 0 -> ota_0 first.
        let entries = [otadata_entry(5, OTA_IMG_VALID), otadata_entry(u32::MAX, OTA_IMG_UNDEFINED)];
        assert_eq!(labels(&t.boot_candidates(Some(&entries))), ["ota_0", "factory", "ota_1", "test"]);
        // No otadata at all: factory first, then OTA slots forwards, then test.
        assert_eq!(labels(&t.boot_candidates(None)), ["factory", "ota_0", "ota_1", "test"]);
    }

    #[test]
    fn boot_order_falls_back_when_otadata_is_erased_or_corrupt() {
        let t = table_with_factory_otas();
        let erased = [OtaSelectEntry::erased(), OtaSelectEntry::erased()];
        assert_eq!(labels(&t.boot_candidates(Some(&erased))), ["factory", "ota_0", "ota_1", "test"]);
        // Bad CRC on both (but states not invalid): no active copy -> factory first, then forwards.
        let mut corrupt = otadata_entry(2, OTA_IMG_VALID);
        corrupt.crc ^= 0x8000_0000;
        let entries = [corrupt, corrupt];
        assert_eq!(labels(&t.boot_candidates(Some(&entries))), ["factory", "ota_0", "ota_1", "test"]);

        // Without factory, erased otadata starts at ota_0.
        let no_factory = PartitionTable::parse(&table(&[
            entry(TYPE_DATA, SUBTYPE_DATA_OTA, 0xe000, 0x2000, "otadata"),
            entry(TYPE_APP, 0x10, 0x10000, 0x100000, "ota_0"),
            entry(TYPE_APP, 0x11, 0x110000, 0x100000, "ota_1"),
        ])).unwrap();
        assert_eq!(labels(&no_factory.boot_candidates(Some(&erased))), ["ota_0", "ota_1"]);
        assert_eq!(labels(&no_factory.boot_candidates(None)), ["ota_0", "ota_1"]);
    }

    #[test]
    fn app_desc_comes_from_image_offset_32() {
        let mut image = vec![0xffu8; APP_DESC_OFFSET_IN_IMAGE + APP_DESC_SIZE];
        image[0] = 0xe9;
        let desc = APP_DESC_OFFSET_IN_IMAGE;
        image[desc..desc + 4].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
        image[desc + 16..desc + 22].copy_from_slice(b"2.0.1\0");
        image[desc + 48..desc + 56].copy_from_slice(b"myproj\0\0");
        let found = app_desc_from_image(&image).unwrap();
        assert_eq!(found.project_name, "myproj");
        assert_eq!(found.version, "2.0.1");

        image[desc] = 0;
        assert!(app_desc_from_image(&image).is_none());
        assert!(app_desc_from_image(&image[..40]).is_none());
    }

    #[test]
    fn elf_selection_matches_project_and_version() {
        let desc = |project: &str, version: &str| Some(AppDesc { project_name: project.into(), version: version.into() });
        let available = vec![desc("factory-app", "1.0"), desc("ota-app", "2.0"), None];
        let target = AppDesc { project_name: "ota-app".into(), version: "2.0".into() };
        assert_eq!(select_elf_index(&target, &available), Some(1));
        // Same project, different version: no match.
        let target = AppDesc { project_name: "ota-app".into(), version: "3.0".into() };
        assert_eq!(select_elf_index(&target, &available), None);
        assert!(!AppDesc::default().matches(&AppDesc::default()));
    }
}
