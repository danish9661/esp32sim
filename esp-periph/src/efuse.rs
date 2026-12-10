use crate::device::{Device, WriteEffect};
use crate::regram::RegRam;

// ------------------------------------------------------------------ classic ESP32 eFuse coding schemes
//
// Pure helpers shared by the classic `ClassicEfuse` (esp32 crate) and the
// hardware-key derivations for flash encryption / Secure Boot V1.
// Sources: IDF v5.5.4 components/efuse/esp32/esp_efuse_utility.c
// (`esp_efuse_utility_apply_34_encoding`, `apply_repeat_encoding`) and
// components/efuse/esp32/esp_efuse_table.c (block lengths by scheme);
// espefuse (esptool) `efuse/esp32/fields.py` / `emulate_efuse_controller.py`
// for the host-side encode/decode and DEC_STATUS semantics. On the classic
// chip BLK0 always uses scheme NONE; BLK1..3 use the scheme in BLK0
// RDATA6 bits [1:0] CODING_SCHEME (IDF v5.5.4
// soc/esp32/register/soc/efuse_reg.h:292-298): 0 = NONE (256-bit logical),
// 1 = 3/4 (192-bit logical), 2 = REPEAT (128-bit logical), 3 = NONE recovery
// (treated as NONE, espefuse `read_raw_coding_scheme`).

/// Encode one 24-byte logical block: every 6 data bytes become 8 physical
/// bytes (6 data + XOR of the 6 + weighted popcount sum), as in
/// `esp_efuse_utility_apply_34_encoding` (IDF v5.5.4
/// components/efuse/esp32/esp_efuse_utility.c:176-205).
pub fn coding34_encode(logical: &[u8; 24]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for g in 0..4 {
        let src = &logical[g * 6..g * 6 + 6];
        let mut xor = 0u8;
        let mut mul = 0u8;
        for (i, b) in src.iter().enumerate() {
            xor ^= b;
            mul = mul.wrapping_add(((i + 1) as u8).wrapping_mul(b.count_ones() as u8));
        }
        out[g * 8..g * 8 + 6].copy_from_slice(src);
        out[g * 8 + 6] = xor;
        out[g * 8 + 7] = mul;
    }
    out
}

/// Decode a 32-byte physical 3/4 block to its 24 logical bytes. The second
/// result is false when any group's parity bytes do not match the data
/// (the hardware DEC_STATUS warning condition); the data bytes are still
/// returned, as the hardware presents them.
pub fn coding34_decode(physical: &[u8; 32]) -> ([u8; 24], bool) {
    let mut out = [0u8; 24];
    let mut ok = true;
    for g in 0..4 {
        let grp = &physical[g * 8..g * 8 + 8];
        let mut xor = 0u8;
        let mut mul = 0u8;
        for (i, b) in grp[..6].iter().enumerate() {
            xor ^= b;
            mul = mul.wrapping_add(((i + 1) as u8).wrapping_mul(b.count_ones() as u8));
        }
        if xor != grp[6] || mul != grp[7] {
            ok = false;
        }
        out[g * 6..g * 6 + 6].copy_from_slice(&grp[..6]);
    }
    (out, ok)
}

/// REPEAT scheme physical encoding: the 16 logical bytes twice
/// (`apply_repeat_encoding`, IDF v5.5.4 esp_efuse_utility.c:207-214).
pub fn coding_repeat_encode(logical: &[u8; 16]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[..16].copy_from_slice(logical);
    out[16..].copy_from_slice(logical);
    out
}

/// Decode a REPEAT physical block; false when the two halves differ.
pub fn coding_repeat_decode(physical: &[u8; 32]) -> ([u8; 16], bool) {
    let mut out = [0u8; 16];
    out.copy_from_slice(&physical[..16]);
    (out, physical[..16] == physical[16..])
}

/// The AES key the classic flash-encryption / secure-boot hardware derives
/// from a stored key block. The hardware reads the key in reversed byte
/// order relative to eFuse storage (espefuse reverses `flash_encryption`
/// and `secure_boot_v1` keyfiles on burn, espefuse
/// `efuse/esp32/operations.py` burn_key), and a 192-bit (3/4) key is
/// extended to 256 bits as `key || key[8..16]` after un-reversing
/// (IDF flash-encryption docs "Flash Encryption Algorithm"; espsecure
/// `_load_hardware_key`). `storage` is the *decoded logical* block bytes:
/// 32 for scheme NONE, 24 for 3/4 (scheme value 1), 16 for REPEAT (2) —
/// REPEAT keys are not used by flash encryption, but extend the same way
/// (the first 16 logical bytes twice; documented model choice,
/// REPEAT+flash-encryption is not an IDF-supported combination).
pub fn hardware_key(storage: &[u8], coding_scheme: u32) -> [u8; 32] {
    let mut key = [0u8; 32];
    let n = storage.len().min(32);
    for i in 0..n {
        key[i] = storage[n - 1 - i];
    }
    match coding_scheme {
        1 if n == 24 => {
            let ext: [u8; 8] = key[8..16].try_into().unwrap();
            key[24..].copy_from_slice(&ext);
        }
        2 if n == 16 => {
            let ext: [u8; 16] = key[..16].try_into().unwrap();
            key[16..].copy_from_slice(&ext);
        }
        _ => {}
    }
    key
}

// ------------------------------------------------------------------ classic flash encryption (AES-256, tweaked key)
//
// IDF v5.5.4 components/hal/esp32/include/hal/spi_flash_encrypted_ll.h and
// the "Flash Encryption Algorithm" in the IDF programming guide; the exact
// tweak arithmetic is espsecure `_flash_encryption_operation_esp32` /
// `_flash_encryption_tweak_key` (esptool espsecure), ported here: each
// 32-byte flash block is encrypted with the 256-bit key XOR-tweaked by the
// block offset (FLASH_CRYPT_CONFIG selects which key bit ranges the tweak
// applies to), AES is used inverted (flash "encrypt" = AES decrypt) and
// each 16-byte block is byte-reversed in and out.

const MUL1: [u64; 4] = [0x0000040000800010, 0x0000020000400008, 0x0000040000800010, 0x0000200004000080];
const MUL2: [u64; 4] = [0x2000000000000001, 0x1000000000000000, 0x2000000000000000, 0x0000000000000000];
const MUL2_MASK: [u64; 4] = [0xe00000000000000f, 0xf000000000000007, 0xe00000000000000f, 0x000000000000007f];
const TWEAK_RANGE: [[u64; 4]; 4] = [
    [0x0000000000000000, 0x0000000000000000, 0xe000000000000000, 0xffffffffffffffff],
    [0x0000000000000000, 0xf000000000000000, 0x1fffffffffffffff, 0x0000000000000000],
    [0xe000000000000000, 0x0fffffffffffffff, 0x0000000000000000, 0x0000000000000000],
    [0x1fffffffffffffff, 0x0000000000000000, 0x0000000000000000, 0x0000000000000000],
];

fn mul256x32(limbs: &[u64; 4], m: u32) -> [u64; 4] {
    let mut out = [0u64; 4];
    let mut carry = 0u128;
    for i in 0..4 {
        let cur = limbs[i] as u128 * m as u128 + carry;
        out[i] = cur as u64;
        carry = cur >> 64;
    }
    out
}

/// The per-block tweaked key for flash offset `offset` (32-byte aligned),
/// ported from espsecure `_flash_encryption_tweak_key`:
/// `key ^= ((mul1 * addr) | ((mul2 * addr) & mul2_mask)) & tweak_range`
/// with `addr = offset >> 5`, all arithmetic mod 2^256 big-endian.
pub fn flash_tweaked_key(key: &[u8; 32], offset: u32, crypt_config: u32) -> [u8; 32] {
    let addr = offset >> 5;
    let p1 = mul256x32(&MUL1, addr);
    let p2 = mul256x32(&MUL2, addr);
    let mut range = [0u64; 4];
    for (bit, range_bits) in TWEAK_RANGE.iter().enumerate() {
        if crypt_config & (1 << bit) != 0 {
            for (r, t) in range.iter_mut().zip(range_bits.iter()) {
                *r |= *t;
            }
        }
    }
    let tweak: [u64; 4] = std::array::from_fn(|i| (p1[i] | (p2[i] & MUL2_MASK[i])) & range[i]);
    // key integer is big-endian; LE limb 0 is the last 8 bytes
    let mut out = [0u8; 32];
    for ((out_chunk, key_chunk), t) in out.as_chunks_mut::<8>().0.iter_mut().rev().zip(key.as_chunks::<8>().0.iter().rev()).zip(tweak.iter()) {
        let k = u64::from_be_bytes(*key_chunk) ^ t;
        out_chunk.copy_from_slice(&k.to_be_bytes());
    }
    out
}

fn flash_block32(key: &[u8; 32], offset: u32, crypt_config: u32, block: &[u8; 32], encrypt: bool) -> [u8; 32] {
    let bk = flash_tweaked_key(key, offset, crypt_config);
    let mut out = [0u8; 32];
    for half in 0..2 {
        let mut b = [0u8; 16];
        b.copy_from_slice(&block[half * 16..half * 16 + 16]);
        b.reverse();
        // AES inverted: flash encrypt = AES decrypt and vice versa.
        let r = crate::crypto::aes_block(&bk, &b, encrypt);
        let mut r = r;
        r.reverse();
        out[half * 16..half * 16 + 16].copy_from_slice(&r);
    }
    out
}

/// Encrypt one 32-byte flash block at `offset` (the bootloader's in-place
/// encryption, `esp_flash_encrypt_region` with write_encrypted).
pub fn flash_encrypt_block(key: &[u8; 32], offset: u32, crypt_config: u32, plain: &[u8; 32]) -> [u8; 32] {
    flash_block32(key, offset, crypt_config, plain, true)
}

/// Decrypt one 32-byte flash block at `offset` (the cache path).
pub fn flash_decrypt_block(key: &[u8; 32], offset: u32, crypt_config: u32, cipher: &[u8; 32]) -> [u8; 32] {
    flash_block32(key, offset, crypt_config, cipher, false)
}

// ------------------------------------------------------------------ classic Secure Boot V1 digest (host-side calculation)
//
// IDF programming guide "Secure Bootloader Digest Algorithm" and espsecure
// `digest_secure_bootloader`: prefix the image with the 128-byte IV, pad
// the image to a 128-byte boundary with 0xFF, per 16-byte block reverse /
// AES-256-ECB encrypt / reverse, byte-swap each 4-byte word of the
// ciphertext, SHA-512, byte-swap each word of the digest. The hardware
// engine in the DPORT (registers at DPORT+0x4000) computes the same value
// incrementally; `sbv1_abstract` is its one-shot form, used by the engine
// model chunk by chunk (the engine feeds the same permuted ciphertext into
// its SHA-512). `image` must already be padded to a multiple of 128 and
// exclude any appended SHA-256 hash segment, exactly as the ROM does.

/// Feed one 32-byte chunk through the SBv1 permutation into `sha`
/// (chunk = two AES blocks: reverse, ECB-encrypt, reverse, word-swap).
pub fn sbv1_feed(sha: &mut crate::sha::Sha512, key: &[u8; 32], chunk: &[u8; 32]) {
    for half in 0..2 {
        let mut b = [0u8; 16];
        b.copy_from_slice(&chunk[half * 16..half * 16 + 16]);
        b.reverse();
        let r = crate::crypto::aes_block(key, &b, false);
        let mut r = r;
        r.reverse();
        for w in r.as_chunks::<4>().0 {
            let mut x = *w;
            x.reverse();
            sha.update(&x);
        }
    }
}

/// One-shot SBv1 abstract (digest) for `iv || image_padded`, returned in
/// stored (word-swapped) order as it appears in the flash digest file and
/// in the engine's abstract registers.
pub fn sbv1_abstract(key: &[u8; 32], iv: &[u8; 128], image_padded: &[u8]) -> [u8; 64] {
    let mut sha = crate::sha::Sha512::new();
    let mut chunk = [0u8; 32];
    for part in [&iv[..], image_padded] {
        for c in part.chunks(32) {
            chunk[..c.len()].copy_from_slice(c);
            sbv1_feed(&mut sha, key, &chunk);
        }
    }
    let digest = sha.finish();
    let mut out = [0u8; 64];
    for (i, w) in digest.as_chunks::<4>().0.iter().enumerate() {
        let mut x = *w;
        x.reverse();
        out[i * 4..i * 4 + 4].copy_from_slice(&x);
    }
    out
}

// ------------------------------------------------------------------ shared (S3/C3/C6) eFuse controller, S3 register layout
//
// IDF v5.5.4 soc/esp32s3/register/soc/efuse_reg.h: PGM_DATA0..7 at 0x00
// (shared programming window), PGM_CHECK_VALUE0..2 at 0x20, RD_WR_DIS at
// 0x2c, RD_REPEAT_DATA0..4 at 0x30, RD_* block data from 0x44, CONF at
// 0x1cc, STATUS 0x1d0, CMD 0x1d4 (PGM_CMD bit 1, BLK_NUM bits [5:2],
// READ_CMD bit 0). Block read ranges and block WR_DIS bits (in RD_WR_DIS)
// from IDF v5.5.4 components/efuse/esp32s3/esp_efuse_utility.c:22-34 and
// the espefuse esp32s3 block table. RS coding for key blocks is *not*
// validated: PGM_CHECK_VALUE words are stored but the RS syndrome is not
// computed (documented scope cut); burns OR the data words as the driver
// presents them, like the 3/4 driver-side encoding on the classic chip.
//
// The C3/C6 mount this same model with their MAC/revision fields at the
// same offsets (existing behaviour); their block counts above BLOCK3
// differ, so block-level WP/RP past BLOCK3 follows the S3 table there.
const S3_BLOCKS: [(u32, usize, u32); 11] = [
    // (rd base offset, words, wr_dis bit in RD_WR_DIS; u32::MAX = none)
    (0x2c, 6, u32::MAX),   // BLK0: RD_WR_DIS + REPEAT_DATA0..4
    (0x44, 6, 20),         // BLK1 MAC_SPI_SYS
    (0x5c, 8, 21),         // BLK2 SYS_PART1
    (0x7c, 8, 22),         // BLK3 USR_DATA
    (0x9c, 8, 23),         // BLK4 KEY0
    (0xbc, 8, 24),         // BLK5 KEY1
    (0xdc, 8, 25),         // BLK6 KEY2
    (0xfc, 8, 26),         // BLK7 KEY3
    (0x11c, 8, 27),        // BLK8 KEY4
    (0x13c, 8, 28),        // BLK9 KEY5
    (0x15c, 8, 29),        // BLK10 SYS_PART2
];
/// RD_DIS bits in RD_REPEAT_DATA0 [6:0] protect BLK4..BLK10 read-out.
const S3_RD_DIS_BIT0: u32 = 0x30;

pub struct Efuse { pub ram: RegRam, cmd: u32 }
impl Efuse {
    pub fn new(mac: [u8; 6]) -> Self {
        let mut e = Efuse { ram: RegRam::new(), cmd: 0 };
        e.ram.write(0x44, u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]));
        e.ram.write(0x48, ((mac[0] as u32) << 8 | mac[1] as u32) | (2 << 18));   // wafer_version_minor_lo = 2 (rev v0.2)
        e.ram.write(0x6c, 1);                                                    // blk_version_major = 1
        e.ram.write(0x1cc, 0x8c);
        e.ram.write(0x1d0, 0);
        e
    }
    /// RD_DIS-masked read: blocks 4..10 read as zero when their
    /// RD_REPEAT_DATA0 bit is set (espefuse emulate controller read
    /// protection). Host-side `ram.read` bypasses this, as the raw dump
    /// load path requires.
    pub fn read(&self, off: u32) -> u32 {
        if off == 0x1d4 {
            return self.cmd; // host peek; Device::read takes it (busy-once)
        }
        let rd_dis = self.ram.read(S3_RD_DIS_BIT0) & 0x7f;
        if rd_dis != 0 {
            for (blk, &(base, words, _)) in S3_BLOCKS.iter().enumerate().skip(4) {
                if rd_dis & (1 << (blk - 4)) != 0 && (base..base + 4 * words as u32).contains(&off) {
                    return 0;
                }
            }
        }
        self.ram.read(off)
    }
    /// Burn the PGM_DATA window into block `blk` (OR, eFuse bits only go
    /// 0->1), unless the block's WR_DIS bit is set.
    fn burn(&mut self, blk: usize) {
        let Some(&(base, words, wr_bit)) = S3_BLOCKS.get(blk) else { return };
        if wr_bit != u32::MAX && self.ram.read(0x2c) & (1 << wr_bit) != 0 {
            return;
        }
        for i in 0..words {
            let v = self.ram.read(4 * i as u32);
            let off = base + 4 * i as u32;
            self.ram.write(off, self.ram.read(off) | v);
        }
    }
    pub fn write(&mut self, off: u32, v: u32) {
        match off {
            0x1d4 => {
                self.cmd = v;
                // CMD: PGM_CMD burns synchronously; READ_CMD clears the
                // programming window (espefuse emulate controller).
                if v & 2 != 0 {
                    self.burn(((v >> 2) & 0xf) as usize);
                }
                if v & 1 != 0 {
                    for i in 0..8 {
                        self.ram.write(4 * i, 0);
                    }
                }
            }
            _ => self.ram.write(off, v),
        }
    }
}

impl Device for Efuse {
    fn read(&mut self, off: u32) -> u32 {
        if off == 0x1d4 {
            return std::mem::take(&mut self.cmd);
        }
        Efuse::read(self, off)
    }
    fn write(&mut self, off: u32, v: u32) -> WriteEffect { Efuse::write(self, off, v); WriteEffect::NONE }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
    fn hex32(s: &str) -> [u8; 32] {
        let v = hex(s);
        assert_eq!(v.len(), 32);
        v.try_into().unwrap()
    }

    #[test]
    fn coding34_roundtrips_and_detects_parity_damage() {
        let logical: [u8; 24] = std::array::from_fn(|i| (i * 11 + 5) as u8);
        let physical = coding34_encode(&logical);
        assert_eq!(coding34_decode(&physical), (logical, true));
        let mut damaged = physical;
        damaged[7] ^= 1;
        assert!(!coding34_decode(&damaged).1);
        let mut damaged = physical;
        damaged[0] ^= 0x80;
        let (data, ok) = coding34_decode(&damaged);
        assert!(!ok && data[0] != logical[0]);
    }

    #[test]
    fn coding34_matches_idf_utility_encoding_for_a_known_block() {
        // IDF v5.5.4 esp_efuse_utility_apply_34_encoding on 24 bytes
        // 0x00..0x17: XOR and weighted-popcount bytes per 6-byte group.
        let logical: [u8; 24] = std::array::from_fn(|i| i as u8);
        let physical = coding34_encode(&logical);
        let expected: [u8; 8] = [0, 1, 2, 3, 4, 5, 1, 30];
        assert_eq!(physical[..8], expected);
    }

    #[test]
    fn repeat_roundtrips_and_detects_mismatch() {
        let logical: [u8; 16] = std::array::from_fn(|i| (255 - i) as u8);
        let physical = coding_repeat_encode(&logical);
        assert_eq!(coding_repeat_decode(&physical), (logical, true));
        let mut damaged = physical;
        damaged[20] ^= 1;
        assert!(!coding_repeat_decode(&damaged).1);
    }

    #[test]
    fn hardware_key_reverses_and_extends_192_bit_keys() {
        let storage: Vec<u8> = (0..32).collect();
        let key = hardware_key(&storage, 0);
        let expected: [u8; 32] = std::array::from_fn(|i| (31 - i) as u8);
        assert_eq!(key, expected);
        let storage24: Vec<u8> = (0..24).collect();
        let key = hardware_key(&storage24, 1);
        // un-reversed 24 bytes (23..0), then bytes [8..16] of that (15..8)
        let mut expected = [0u8; 32];
        for (i, slot) in expected.iter_mut().take(24).enumerate() {
            *slot = (23 - i) as u8;
        }
        expected[24..].copy_from_slice(&[15, 14, 13, 12, 11, 10, 9, 8]);
        assert_eq!(key, expected);
    }

    #[test]
    fn flash_encryption_matches_espsecure_vectors() {
        // espsecure `_flash_encryption_operation_esp32`, key = 0x00..0x1f,
        // plaintext = 0x00..0x3f, FLASH_CRYPT_CONFIG 0xF / 0x0.
        let key: [u8; 32] = std::array::from_fn(|i| i as u8);
        let plain: [u8; 32] = std::array::from_fn(|i| i as u8);
        let ct1000 = hex32("a354ea55e9d9d83cd027e80a6b03a53cfc3886d3f8090e2da27c51dbc4a61351");
        assert_eq!(flash_encrypt_block(&key, 0x1000, 0xf, &plain), ct1000);
        assert_eq!(flash_decrypt_block(&key, 0x1000, 0xf, &ct1000), plain);
        let ct_conf0 = hex32("12a1ca1afd2e84819588f76945e0f107108c61e2db61a4ab5b13f5356eebfe15");
        assert_eq!(flash_encrypt_block(&key, 0x10000, 0, &plain), ct_conf0);
        assert_eq!(flash_encrypt_block(&key, 0x20, 0xf, &plain),
            hex32("e051a0fee672a2f97e8276cf2d7f12767f456c609d2318772b1fbe962976a128"));
        // second 32-byte half at 0x1020
        let plain2: [u8; 32] = std::array::from_fn(|i| (32 + i) as u8);
        let ct2 = flash_encrypt_block(&key, 0x1020, 0xf, &plain2);
        assert_eq!(flash_decrypt_block(&key, 0x1020, 0xf, &ct2), plain2);
    }

    #[test]
    fn flash_encryption_192_bit_key_matches_espsecure_vector() {
        // espsecure with a 24-byte keyfile (extended key||key[8..16]),
        // plaintext 0x00..0x3f at 0x1000, conf 0xF.
        let key24: [u8; 24] = std::array::from_fn(|i| i as u8);
        let mut key = [0u8; 32];
        key[..24].copy_from_slice(&key24);
        key[24..].copy_from_slice(&key24[8..16]);
        let plain: [u8; 32] = std::array::from_fn(|i| i as u8);
        assert_eq!(flash_encrypt_block(&key, 0x1000, 0xf, &plain),
            hex32("9e9843fb003d20814e40efb5a89cf8964beb4fae81c7852c3190c14a066c430a"));
    }

    #[test]
    fn secure_boot_v1_abstract_matches_espsecure_algorithm() {
        // espsecure digest_secure_bootloader computation for key
        // 0x00..0x1f, IV = 0xa5*128, image = (i*7+3) for 200 bytes padded
        // with 0xff to 256 bytes.
        let key: [u8; 32] = std::array::from_fn(|i| i as u8);
        let iv = [0xa5u8; 128];
        let mut image = vec![0xffu8; 256];
        for (i, b) in image.iter_mut().take(200).enumerate() {
            *b = (i * 7 + 3) as u8;
        }
        let digest = sbv1_abstract(&key, &iv, &image);
        assert_eq!(digest.iter().map(|b| format!("{b:02x}")).collect::<String>(),
            "f6c9306d6431a96084db86e1de1338fb6e264d530e2927b68d81f639868203936fa36f80302aa7366f1af394bce9421410f61ffce84156de0182ff6503a9b723");
    }

    #[test]
    fn shared_efuse_burns_via_pgm_window_and_honours_write_protection() {
        let mut e = Efuse::new([0; 6]);
        // burn BLOCK3 (USR_DATA at 0x7c) word0 = 0xdeadbeef via PGM_DATA0
        e.write(0x00, 0xdead_beef);
        e.write(0x1d4, (3 << 2) | 2);
        assert_eq!(e.read(0x7c), 0xdead_beef);
        assert_eq!(e.ram.read(0x7c), 0xdead_beef);
        // second burn ORs more bits
        e.write(0x00, 0x0000_0001);
        e.write(0x1d4, (3 << 2) | 2);
        assert_eq!(e.read(0x7c), 0xdead_beef | 1);
        // set WR_DIS bit22 for BLOCK3: further burns are refused
        e.ram.write(0x2c, 1 << 22);
        e.write(0x00, 0x1111_1111);
        e.write(0x1d4, (3 << 2) | 2);
        assert_eq!(e.read(0x7c), 0xdead_beef | 1);
        // CMD reads back the last write once (busy), then 0; READ_CMD
        // clears the PGM window
        assert_eq!(Device::read(&mut e, 0x1d4), (3 << 2) | 2);
        assert_eq!(Device::read(&mut e, 0x1d4), 0);
        e.write(0x1d4, 1);
        assert_eq!(e.ram.read(0x00), 0);
    }

    #[test]
    fn shared_efuse_read_protection_zeroes_key_block_reads() {
        let mut e = Efuse::new([0; 6]);
        e.ram.write(0x9c, 0x1234_5678); // BLOCK4 KEY0 word0
        assert_eq!(e.read(0x9c), 0x1234_5678);
        e.ram.write(0x30, 1); // RD_DIS bit0 -> BLOCK4
        assert_eq!(e.read(0x9c), 0);
        assert_eq!(e.ram.read(0x9c), 0x1234_5678, "raw dump view is unmasked");
    }
}
