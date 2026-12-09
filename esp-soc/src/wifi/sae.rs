//! SAE (WPA3-Personal, IEEE 802.11-2020 12.3) on the authenticator side: the commit and
//! confirm exchange of the Dragonfly key exchange over the prime-order elliptic groups the
//! ESP-IDF supplicant offers. ESP-IDF 5.5.4's `esp_supplicant/src/esp_wpa3.c` offers group 19
//! (ECP-256) only (`g_allowed_groups = { IANA_SECP256R1, 0 }`), so that is the group this
//! authenticator answers in H2E mode; group 20 (ECP-384) is answered for hunting-and-pecking
//! (its H2E form would need SHA-384 HKDF and an SSWU Z for P-384, neither of which IDF's
//! `sae.c` implements either: `sswu_curve_param` knows group 19 only). FFC groups (14/15/16)
//! and SAE-PK are not answered (the commit is refused with status 77, Finite Cyclic Group
//! Not Supported / unspecified failure, as hostapd does for a group it does not enable).
//!
//! Password element derivation follows hostapd's `src/common/sae.c` and `dragonfly.c`
//! (ESP-IDF 5.5.4 `components/wpa_supplicant`, from wpa_supplicant 2.11):
//! - H2E (`status 126` in the commit authentication frame): PT from HKDF over the SSID,
//!   SSWU for P-256 with Z = -10 (`sswu_curve_param`), then PWE = val * PT with
//!   `val = H(0^n, MAX(MACs) || MIN(MACs)) mod (r-1) + 1`.
//! - Hunting-and-pecking (`status 0`): pwd-seed = HMAC-SHA256(MAX||MIN MACs, password ||
//!   counter), pwd-value = the SHA-256 PRF of the seed, x = pwd-value while y^2 = x^3+ax+b
//!   is a quadratic residue, the y parity matched to the seed's last bit.
//!
//! Field and scalar arithmetic reuse `esp_periph::crypto`'s bignum multiply/divide/modexp
//! (the RSA accelerator's limb code); no external crate. Points are Jacobian coordinates
//! for the a = -3 curves, so a scalar multiplication needs one field inversion.
//!
//! Randomness: the emulator is deterministic run to run (as its WPA2 nonces are), so the
//! commit rand/mask are derived from SHA-256 over the password, SSID and both addresses.
//! That is right for a test access point and wrong for a production one; it is not a
//! timing side channel either (the hostapd loop's constant-time selection is not copied).
//!
//! Known answers in the tests were generated with a Python implementation of the same
//! hostapd formulas (hashlib/hmac and Python integers), so they pin the Rust bignum/SSWU
//! code against an independent implementation of the spec formulas; the firmware proof
//! is the end-to-end check.

use esp_periph::crypto::{bn_divmod, bn_modexp, bn_mod, bn_mul, hkdf_expand_sha256, hkdf_extract_sha256, hmac_sha256, sha256, sha256_prf_bits};

/// Authentication status `126`: SAE Hash-to-Element is used (IEEE 802.11-2020 Table 9-48).
pub const STATUS_SAE_H2E: u16 = 126;
/// Authentication status `77`: Finite Cyclic Group Not Supported.
pub const STATUS_GROUP_UNSUPPORTED: u16 = 77;
/// Authentication status `123`: Unknown Password Identifier.
pub const STATUS_UNKNOWN_PASSWORD_ID: u16 = 123;
/// Authentication status `15`: Challenge Failure (a confirm that does not verify).
pub const STATUS_CHALLENGE_FAIL: u16 = 15;
/// Authentication status `1`: Unspecified Failure.
pub const STATUS_UNSPECIFIED: u16 = 1;
/// Returned in place of a status when a commit must be dropped without a reply.
pub const STATUS_SILENT_DISCARD: u16 = u16::MAX;

/// Little-endian u32 limbs, trimmed to one zero limb. Field and scalar values alike.
type Bn = Vec<u32>;

fn trim(mut a: Bn) -> Bn {
    while a.len() > 1 && *a.last().unwrap() == 0 { a.pop(); }
    if a.is_empty() { a.push(0); }
    a
}
fn bn_cmp(a: &[u32], b: &[u32]) -> std::cmp::Ordering {
    let (a, b) = (trim(a.to_vec()), trim(b.to_vec()));
    if a.len() != b.len() { return a.len().cmp(&b.len()); }
    for i in (0..a.len()).rev() {
        if a[i] != b[i] { return a[i].cmp(&b[i]); }
    }
    std::cmp::Ordering::Equal
}
fn bn_is_zero(a: &[u32]) -> bool { trim(a.to_vec()) == [0] }
fn bn_add(a: &[u32], b: &[u32]) -> Bn {
    let mut out = vec![0u32; a.len().max(b.len()) + 1];
    let mut carry = 0u64;
    for i in 0..out.len() {
        let t = *a.get(i).unwrap_or(&0) as u64 + *b.get(i).unwrap_or(&0) as u64 + carry;
        out[i] = t as u32;
        carry = t >> 32;
    }
    trim(out)
}
/// `a - b`; the caller guarantees `a >= b`.
fn bn_sub(a: &[u32], b: &[u32]) -> Bn {
    let mut out = vec![0u32; a.len()];
    let mut borrow = 0i64;
    for i in 0..a.len() {
        let t = a[i] as i64 - *b.get(i).unwrap_or(&0) as i64 - borrow;
        out[i] = t as u32;
        borrow = if t < 0 { 1 } else { 0 };
    }
    trim(out)
}
fn bn_from_be(bytes: &[u8]) -> Bn {
    let mut limbs = Vec::new();
    for chunk in bytes.rchunks(4) {
        let mut w = [0u8; 4];
        w[4 - chunk.len()..].copy_from_slice(chunk);
        limbs.push(u32::from_be_bytes(w));
    }
    trim(limbs)
}
fn bn_to_be(a: &[u32], len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    for (i, &limb) in trim(a.to_vec()).iter().enumerate() {
        let be = limb.to_be_bytes();
        let at = len as isize - 4 * (i as isize + 1);
        if at + 4 < 0 { continue; }
        for k in 0..4 {
            if at + k as isize >= 0 { out[(at + k as isize) as usize] = be[k as usize]; }
        }
    }
    out
}
fn bn_from_hex(s: &str) -> Bn {
    let bytes: Vec<u8> = (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect();
    bn_from_be(&bytes)
}
fn bn_low_bit(a: &[u32]) -> bool { a.first().is_some_and(|w| w & 1 != 0) }

struct Curve {
    group: u16,
    prime: Bn,
    b: Bn,
    order: Bn,
    prime_len: usize,
}

fn curve(group: u16) -> Option<Curve> {
    let (p, b, gx, gy, order) = match group {
        19 => (
            "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
            "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
            "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
            "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
            "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
        ),
        20 => (
            "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
            "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
            "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
            "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
            "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
        ),
        _ => return None,
    };
    let c = Curve { group, prime: bn_from_hex(p), b: bn_from_hex(b), order: bn_from_hex(order), prime_len: p.len() / 2 };
    debug_assert!(on_curve(&c, &bn_from_hex(gx), &bn_from_hex(gy)));
    Some(c)
}

#[derive(Clone, Debug, PartialEq)]
struct Pt { x: Bn, y: Bn }

fn f_add(c: &Curve, a: &[u32], b: &[u32]) -> Bn {
    let s = bn_add(a, b);
    if bn_cmp(&s, &c.prime) != std::cmp::Ordering::Less { bn_sub(&s, &c.prime) } else { s }
}
fn f_sub(c: &Curve, a: &[u32], b: &[u32]) -> Bn {
    if bn_cmp(a, b) == std::cmp::Ordering::Less { bn_sub(&bn_add(a, &c.prime), b) } else { bn_sub(a, b) }
}
fn f_neg(c: &Curve, a: &[u32]) -> Bn { if bn_is_zero(a) { vec![0] } else { bn_sub(&c.prime, &trim(a.to_vec())) } }
fn f_mul(c: &Curve, a: &[u32], b: &[u32]) -> Bn { bn_mod(&bn_mul(a, b), &c.prime) }
fn f_pow(c: &Curve, a: &[u32], e: &[u32]) -> Bn { bn_modexp(a, e, &c.prime) }
fn f_inv(c: &Curve, a: &[u32]) -> Option<Bn> {
    if bn_is_zero(a) { return None; }
    Some(f_pow(c, a, &bn_sub(&c.prime, &[2])))
}
fn f_eq(a: &[u32], b: &[u32]) -> bool { trim(a.to_vec()) == trim(b.to_vec()) }
fn is_qr(c: &Curve, a: &[u32]) -> bool {
    if bn_is_zero(a) { return true; }
    let e = bn_divmod(&bn_sub(&c.prime, &[1]), &[2]).0;
    f_eq(&f_pow(c, a, &e), &[1])
}
/// x^3 - 3x + b (mod p), for both curves (a = p - 3).
fn y_sqr(c: &Curve, x: &[u32]) -> Bn {
    let x3 = f_mul(c, &f_mul(c, x, x), x);
    f_add(c, &f_sub(c, &x3, &f_mul(c, &[3], x)), &c.b)
}
fn on_curve(c: &Curve, x: &[u32], y: &[u32]) -> bool {
    f_eq(&f_mul(c, y, y), &y_sqr(c, x))
}
/// Tonelli-Shanks square root of `a` modulo p; `None` when `a` is a non-residue.
fn f_sqrt(c: &Curve, a: &[u32]) -> Option<Bn> {
    let a = trim(bn_mod(a, &c.prime));
    if bn_is_zero(&a) { return Some(vec![0]); }
    if !is_qr(c, &a) { return None; }
    // p - 1 = q * 2^s with q odd
    let mut q = bn_sub(&c.prime, &[1]);
    let mut s = 0u32;
    while !bn_low_bit(&q) { q = bn_divmod(&q, &[2]).0; s += 1; }
    if s == 1 {
        let e = bn_divmod(&bn_add(&c.prime, &[1]), &[4]).0;
        return Some(f_pow(c, &a, &e));
    }
    let mut z = vec![2u32];
    while is_qr(c, &z) { z = bn_add(&z, &[1]); }
    let mut m = s;
    let mut cc = f_pow(c, &z, &q);
    let mut t = f_pow(c, &a, &q);
    let q1 = bn_add(&q, &[1]);
    let mut r = f_pow(c, &a, &bn_divmod(&q1, &[2]).0);
    while !f_eq(&t, &[1]) {
        let mut i = 1u32;
        let mut t2 = f_mul(c, &t, &t);
        while i < m && !f_eq(&t2, &[1]) { t2 = f_mul(c, &t2, &t2); i += 1; }
        if i >= m { return None; }
        let e = bn_from_be(&[1u8 << (m - i - 1)]);
        let bb = f_pow(c, &cc, &e);
        m = i;
        cc = f_mul(c, &bb, &bb);
        t = f_mul(c, &t, &cc);
        r = f_mul(c, &r, &bb);
        if m == 0 { break; }
    }
    Some(r)
}

#[derive(Clone)]
struct Jac { x: Bn, y: Bn, z: Bn }

fn jac_infinity() -> Jac { Jac { x: vec![1], y: vec![1], z: vec![0] } }
fn jac_from(p: &Pt) -> Jac { Jac { x: p.x.clone(), y: p.y.clone(), z: vec![1] } }
/// Doubling, `dbl-2001-b` of EFD for a = -3.
fn jac_double(c: &Curve, p: &Jac) -> Jac {
    if bn_is_zero(&p.z) || bn_is_zero(&p.y) { return jac_infinity(); }
    let delta = f_mul(c, &p.z, &p.z);
    let gamma = f_mul(c, &p.y, &p.y);
    let beta = f_mul(c, &p.x, &gamma);
    let alpha = f_mul(c, &[3], &f_mul(c, &f_sub(c, &p.x, &delta), &f_add(c, &p.x, &delta)));
    let x3 = f_sub(c, &f_mul(c, &alpha, &alpha), &f_mul(c, &[8], &beta));
    let gamma2 = f_mul(c, &gamma, &gamma);
    let y3 = f_sub(c, &f_mul(c, &alpha, &f_sub(c, &f_mul(c, &[4], &beta), &x3)), &f_mul(c, &[8], &gamma2));
    let z3 = f_sub(c, &f_mul(c, &f_add(c, &p.y, &p.z), &f_add(c, &p.y, &p.z)), &f_add(c, &gamma, &delta));
    Jac { x: x3, y: y3, z: z3 }
}
/// Addition, `add-2001-b` of EFD.
fn jac_add(c: &Curve, p: &Jac, q: &Jac) -> Jac {
    if bn_is_zero(&p.z) { return q.clone(); }
    if bn_is_zero(&q.z) { return p.clone(); }
    let z1z1 = f_mul(c, &p.z, &p.z);
    let z2z2 = f_mul(c, &q.z, &q.z);
    let u1 = f_mul(c, &p.x, &z2z2);
    let u2 = f_mul(c, &q.x, &z1z1);
    let s1 = f_mul(c, &f_mul(c, &p.y, &q.z), &z2z2);
    let s2 = f_mul(c, &f_mul(c, &q.y, &p.z), &z1z1);
    if f_eq(&u1, &u2) {
        if f_eq(&s1, &s2) { return jac_double(c, p); }
        return jac_infinity();
    }
    let h = f_sub(c, &u2, &u1);
    let h2 = f_mul(c, &[2], &h);
    let ii = f_mul(c, &h2, &h2);
    let j = f_mul(c, &h, &ii);
    let r = f_mul(c, &[2], &f_sub(c, &s2, &s1));
    let v = f_mul(c, &u1, &ii);
    let x3 = f_sub(c, &f_sub(c, &f_mul(c, &r, &r), &j), &f_mul(c, &[2], &v));
    let y3 = f_sub(c, &f_mul(c, &r, &f_sub(c, &v, &x3)), &f_mul(c, &[2], &f_mul(c, &s1, &j)));
    let zsum = f_add(c, &p.z, &q.z);
    let z3 = f_mul(c, &f_sub(c, &f_sub(c, &f_mul(c, &zsum, &zsum), &z1z1), &z2z2), &h);
    Jac { x: x3, y: y3, z: z3 }
}
fn jac_to_affine(c: &Curve, p: &Jac) -> Option<Pt> {
    if bn_is_zero(&p.z) { return None; }
    let zi = f_inv(c, &p.z)?;
    let zi2 = f_mul(c, &zi, &zi);
    let x = f_mul(c, &p.x, &zi2);
    let y = f_mul(c, &p.y, &f_mul(c, &zi2, &zi));
    Some(Pt { x, y })
}
fn pt_add(c: &Curve, a: &Pt, b: &Pt) -> Option<Pt> {
    jac_to_affine(c, &jac_add(c, &jac_from(a), &jac_from(b)))
}
fn pt_mul(c: &Curve, a: &Pt, k: &[u32]) -> Option<Pt> {
    let k = bn_mod(k, &c.order);
    let mut r = jac_infinity();
    let mut base = jac_from(a);
    let bits = if bn_is_zero(&k) { 0 } else { (k.len() - 1) * 32 + (32 - k.last().unwrap().leading_zeros() as usize) };
    for i in 0..bits {
        if k[i / 32] >> (i % 32) & 1 != 0 { r = jac_add(c, &r, &base); }
        base = jac_double(c, &base);
    }
    jac_to_affine(c, &r)
}
fn pt_neg(c: &Curve, a: &Pt) -> Pt { Pt { x: a.x.clone(), y: f_neg(c, &a.y) } }
fn pt_bytes(c: &Curve, a: &Pt) -> Vec<u8> {
    let mut out = bn_to_be(&a.x, c.prime_len);
    out.extend_from_slice(&bn_to_be(&a.y, c.prime_len));
    out
}
fn pt_from_bytes(c: &Curve, bytes: &[u8]) -> Option<Pt> {
    if bytes.len() != 2 * c.prime_len { return None; }
    let x = bn_from_be(&bytes[..c.prime_len]);
    let y = bn_from_be(&bytes[c.prime_len..]);
    if bn_cmp(&x, &c.prime) != std::cmp::Ordering::Less || bn_cmp(&y, &c.prime) != std::cmp::Ordering::Less { return None; }
    if !on_curve(c, &x, &y) { return None; }
    Some(Pt { x, y })
}

/// Simplified SWU straight-line form (RFC 9380 section 6.6.2 / hostapd `sswu`), Z = -10, P-256 only.
fn sswu(c: &Curve, u: &[u32]) -> Option<Pt> {
    if c.group != 19 { return None; }
    let z = bn_sub(&c.prime, &[10]);
    let a = bn_sub(&c.prime, &[3]);
    let u2 = f_mul(c, u, u);
    let zu2 = f_mul(c, &z, &u2);
    let m = f_add(c, &f_mul(c, &zu2, &zu2), &zu2);
    let t = if bn_is_zero(&m) { vec![0] } else { f_inv(c, &m)? };
    let x1a = f_mul(c, &c.b, &f_inv(c, &f_mul(c, &z, &a))?);
    let x1b = f_mul(c, &f_neg(c, &f_mul(c, &c.b, &f_inv(c, &a)?)), &f_add(c, &[1], &t));
    let x1 = if bn_is_zero(&m) { x1a } else { x1b };
    let gx1 = f_add(c, &f_add(c, &f_mul(c, &f_mul(c, &x1, &x1), &x1), &f_mul(c, &a, &x1)), &c.b);
    let x2 = f_mul(c, &zu2, &x1);
    let gx2 = f_add(c, &f_add(c, &f_mul(c, &f_mul(c, &x2, &x2), &x2), &f_mul(c, &a, &x2)), &c.b);
    let (x, g) = if is_qr(c, &gx1) { (x1, gx1) } else { (x2, gx2) };
    let mut y = f_sqrt(c, &g)?;
    if bn_low_bit(&y) != bn_low_bit(u) { y = f_neg(c, &y); }
    Some(Pt { x, y })
}

fn max_min(a: &[u8; 6], b: &[u8; 6]) -> ([u8; 6], [u8; 6]) { if a > b { (*a, *b) } else { (*b, *a) } }

/// H2E password-to-element PT for P-256 (hostapd `sae_derive_pt_ecc`).
fn derive_pt(c: &Curve, ssid: &[u8], password: &[u8], identifier: Option<&[u8]>) -> Option<Pt> {
    if c.prime_len != 32 { return None; }
    let mut ikm = password.to_vec();
    if let Some(id) = identifier { if !id.is_empty() { ikm.extend_from_slice(id); } }
    let seed = hkdf_extract_sha256(ssid, &[&ikm]);
    let len = c.prime_len + (c.prime_len + 1) / 2;
    let mut pt: Option<Pt> = None;
    for label in ["SAE Hash to Element u1 P1", "SAE Hash to Element u2 P2"] {
        let v = hkdf_expand_sha256(&seed, label.as_bytes(), len);
        let u = bn_mod(&bn_from_be(&v), &c.prime);
        let p = sswu(c, &u)?;
        pt = Some(match pt { None => p, Some(prev) => pt_add(c, &prev, &p)? });
    }
    pt
}

/// PWE = scalar-op(val, PT) with val from the two addresses (hostapd `sae_derive_pwe_from_pt_ecc`).
fn pwe_from_pt(c: &Curve, pt: &Pt, a: &[u8; 6], b: &[u8; 6]) -> Option<Pt> {
    let (hi, lo) = max_min(a, b);
    let h = hkdf_extract_sha256(&[0u8; 32], &[&hi, &lo]);
    let r_minus_1 = bn_sub(&c.order, &[1]);
    let val = bn_add(&bn_mod(&bn_from_be(&h), &r_minus_1), &[1]);
    pt_mul(c, pt, &val)
}

/// Hunting-and-pecking PWE (hostapd `sae_derive_pwe_ecc`). Both groups; the counter loop
/// stops at the first usable seed (the hostapd minimum-iteration loop is a side-channel
/// measure this host does not need, see the module note).
fn derive_pwe_hunting_pecking(c: &Curve, sta: &[u8; 6], ap: &[u8; 6], password: &[u8]) -> Option<Pt> {
    let (hi, lo) = max_min(ap, sta);
    let mut seed_key = hi.to_vec();
    seed_key.extend_from_slice(&lo);
    let prime_bytes = bn_to_be(&c.prime, c.prime_len);
    for counter in 1u8..=200 {
        let seed = hmac_sha256(&seed_key, &[password, &[counter]]);
        let v = sha256_prf_bits(&seed, "SAE Hunting and Pecking", &prime_bytes, c.prime_len * 8);
        let x = bn_from_be(&v);
        if bn_cmp(&x, &c.prime) != std::cmp::Ordering::Less { continue; }
        let ys = y_sqr(c, &x);
        if let Some(mut y) = f_sqrt(c, &ys) {
            if bn_low_bit(&y) != (seed[31] & 1 != 0) { y = f_neg(c, &y); }
            return Some(Pt { x, y });
        }
    }
    None
}

/// `commit-scalar = rand + mask (mod r)`, `commit-element = -(mask * PWE)`
/// (hostapd `sae_derive_commit` / `dragonfly_generate_scalar`).
fn derive_commit(c: &Curve, pwe: &Pt, rand: &[u32], mask: &[u32]) -> Option<(Bn, Pt)> {
    let scalar = bn_mod(&bn_add(&bn_mod(rand, &c.order), &bn_mod(mask, &c.order)), &c.order);
    let element = pt_neg(c, &pt_mul(c, pwe, mask)?);
    Some((scalar, element))
}

/// `K = rand * (peer_scalar * PWE + peer_element)`, `k = K.x` (hostapd `sae_derive_k_ecc`).
fn derive_k(c: &Curve, pwe: &Pt, rand: &[u32], peer_scalar: &[u32], peer_element: &Pt) -> Option<Bn> {
    let inner = pt_add(c, &pt_mul(c, pwe, peer_scalar)?, peer_element)?;
    let k = pt_mul(c, &inner, rand)?;
    Some(k.x)
}

/// A scalar in 2..r-1 from a hash binding (the emulator's deterministic rand/mask).
fn scalar_from_hash(c: &Curve, hash: &[u8]) -> Bn {
    let r_minus_2 = bn_sub(&c.order, &[2]);
    bn_add(&bn_mod(&bn_from_be(hash), &r_minus_2), &[2])
}
fn deterministic_scalars(c: &Curve, password: &[u8], ssid: &[u8], sta: &[u8; 6], ap: &[u8; 6], h2e: bool) -> (Bn, Bn) {
    let scalar_of = |tag: &[u8]| {
        let mut binding = password.to_vec();
        binding.extend_from_slice(ssid);
        binding.extend_from_slice(ap);
        binding.extend_from_slice(sta);
        binding.extend_from_slice(&c.group.to_le_bytes());
        binding.push(u8::from(h2e));
        binding.extend_from_slice(tag);
        scalar_from_hash(c, &sha256(&binding))
    };
    (scalar_of(b"sae-rand"), scalar_of(b"sae-mask"))
}
fn sum_mod(c: &Curve, a: &[u32], b: &[u32]) -> Bn { bn_mod(&bn_add(a, b), &c.order) }

/// KCK || PMK from `k` and the scalar sum (hostapd `sae_derive_keys`, non-PK, hash_len 32):
/// the sum is reduced modulo the curve order and padded to the order length.
fn derive_keys_ordered(c: &Curve, k: &[u8], own_scalar: &[u32], peer_scalar: &[u32], rejected_salt: Option<&[u8]>) -> ([u8; 32], [u8; 32], [u8; 16]) {
    let salt: Vec<u8> = rejected_salt.map_or_else(|| vec![0u8; 32], <[u8]>::to_vec);
    let keyseed = hkdf_extract_sha256(&salt, &[k]);
    let sum = sum_mod(c, own_scalar, peer_scalar);
    let context = bn_to_be(&sum, c.prime_len);
    let keys = sha256_prf_bits(&keyseed, "SAE KCK and PMK", &context, 64 * 8);
    let mut kck = [0u8; 32];
    let mut pmk = [0u8; 32];
    let mut pmkid = [0u8; 16];
    kck.copy_from_slice(&keys[..32]);
    pmk.copy_from_slice(&keys[32..64]);
    pmkid.copy_from_slice(&context[..16]);
    (kck, pmk, pmkid)
}

/// The CN confirm value (hostapd `sae_cn_confirm`): HMAC-SHA256(KCK, sc || scalar1 ||
/// element1 || scalar2 || element2) with every scalar/element in fixed-width bytes.
fn cn_confirm(kck: &[u8; 32], sc: &[u8; 2], scalar1: &[u8], element1: &[u8], scalar2: &[u8], element2: &[u8]) -> [u8; 32] {
    hmac_sha256(kck, &[sc, scalar1, element1, scalar2, element2])
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SaeState { Idle, Committed, Accepted }

/// The authenticator's SAE session with one station.
#[derive(Clone, Debug)]
pub struct SaeAp {
    pub state: SaeState,
    group: u16,
    h2e: bool,
    prime_len: usize,
    own_scalar: Vec<u8>,
    own_element: Vec<u8>,
    peer_scalar: Vec<u8>,
    peer_element: Vec<u8>,
    peer_rejected: Vec<u8>,
    kck: [u8; 32],
    pmk: [u8; 32],
    pmkid: [u8; 16],
    send_confirm: u16,
    own_confirm: Option<Vec<u8>>,
    pub password_id: Option<Vec<u8>>,
}

impl Default for SaeAp {
    fn default() -> Self {
        SaeAp { state: SaeState::Idle, group: 0, h2e: false, prime_len: 0, own_scalar: Vec::new(), own_element: Vec::new(),
                peer_scalar: Vec::new(), peer_element: Vec::new(), peer_rejected: Vec::new(), kck: [0; 32], pmk: [0; 32],
                pmkid: [0; 16], send_confirm: 0, own_confirm: None, password_id: None }
    }
}

impl SaeAp {
    pub fn new() -> Self { Self::default() }
    pub fn reset(&mut self) { *self = Self::default(); }
    /// The PMK the exchange derived, once Accepted.
    pub fn pmk(&self) -> Option<[u8; 32]> { (self.state == SaeState::Accepted).then_some(self.pmk) }
    pub fn pmkid(&self) -> [u8; 16] { self.pmkid }

    /// Parse a commit message and answer it: on success `(reply_status, reply_body)`,
    /// the body being group || commit-scalar || commit-element (x || y). `status_in`
    /// is the authentication frame's status field (126 for H2E, 0 for hunting-and-pecking).
    /// `expected_id` is the configured password identifier (non-empty): a commit naming
    /// another, or none where one is configured, is refused with status 123.
    #[allow(clippy::too_many_arguments)]
    pub fn process_commit(&mut self, msg: &[u8], status_in: u16, sta: &[u8; 6], ap: &[u8; 6], ssid: &[u8], password: &[u8], expected_id: Option<&[u8]>) -> Result<(u16, Vec<u8>), u16> {
        if status_in == 127 { return Err(STATUS_UNSPECIFIED); } // SAE-PK: not answered, see the module note
        if msg.len() < 2 { return Err(STATUS_UNSPECIFIED); }
        let group = u16::from_le_bytes([msg[0], msg[1]]);
        let h2e = status_in == STATUS_SAE_H2E;
        if status_in != 0 && !h2e { return Err(STATUS_UNSPECIFIED); }
        // ESP-IDF offers group 19; group 20 is answered for hunting-and-pecking only.
        let c = match (group, h2e) {
            (19, _) | (20, false) => curve(group).ok_or(STATUS_GROUP_UNSUPPORTED)?,
            _ => return Err(STATUS_GROUP_UNSUPPORTED),
        };
        let plen = c.prime_len;
        if msg.len() < 2 + 3 * plen { return Err(STATUS_UNSPECIFIED); }
        // Hunting-and-pecking commit-scalar follows the optional anti-clogging token; this
        // authenticator never asks for one (hostapd's threshold 0), so a token only appears
        // if a peer sends one unasked. Guest frames here also carry the MAC's 4-byte FCS
        // slot after the body, so length alone cannot locate the scalar: try the no-token
        // layout first (scalar and element where they belong, trailing bytes ignored) and
        // fall back to the token layout (scalar and element at the end of the message).
        let parse_at = |at: usize| -> Option<(Bn, Pt)> {
            let scalar = bn_from_be(&msg[at..at + plen]);
            if bn_is_zero(&scalar) || f_eq(&scalar, &[1]) || bn_cmp(&scalar, &c.order) != std::cmp::Ordering::Less { return None; }
            let element = pt_from_bytes(&c, &msg[at + plen..at + 3 * plen])?;
            Some((scalar, element))
        };
        let (scalar_at, peer_scalar, peer_element) = match parse_at(2) {
            Some((scalar, element)) => (2, scalar, element),
            None if !h2e && msg.len() > 2 + 3 * plen => {
                let at = msg.len() - 3 * plen;
                match parse_at(at) {
                    Some((scalar, element)) => (at, scalar, element),
                    None => return Err(STATUS_UNSPECIFIED),
                }
            }
            None => return Err(STATUS_UNSPECIFIED),
        };
        let elem_at = scalar_at + plen;
        // Trailing extension elements (H2E): password identifier, rejected groups.
        let mut pw_id: Option<Vec<u8>> = None;
        let mut rejected: Vec<u8> = Vec::new();
        if h2e {
            let mut i = elem_at + 2 * plen;
            while i + 2 < msg.len() {
                let (id, len) = (msg[i], msg[i + 1] as usize);
                if len == 0 || i + 2 + len > msg.len() { break; }
                if id == 255 && len >= 1 {
                    let ext = msg[i + 2];
                    let data = &msg[i + 3..i + 2 + len];
                    match ext {
                        33 => pw_id = Some(data.to_vec()),
                        92 => rejected = data.to_vec(),
                        _ => {}
                    }
                }
                i += 2 + len;
            }
        }
        if let Some(expected) = expected_id {
            if !expected.is_empty() && pw_id.as_deref() != Some(expected) { return Err(STATUS_UNKNOWN_PASSWORD_ID); }
        }
        // The password element, from the peer's mode.
        let pwe = if h2e {
            let pt = derive_pt(&c, ssid, password, pw_id.as_deref()).ok_or(STATUS_UNSPECIFIED)?;
            pwe_from_pt(&c, &pt, sta, ap).ok_or(STATUS_UNSPECIFIED)?
        } else {
            derive_pwe_hunting_pecking(&c, sta, ap, password).ok_or(STATUS_UNSPECIFIED)?
        };
        let (rand, mask) = deterministic_scalars(&c, password, ssid, sta, ap, h2e);
        let (own_scalar, own_element) = derive_commit(&c, &pwe, &rand, &mask).ok_or(STATUS_UNSPECIFIED)?;
        // Reflection: the peer sent our own scalar and element (hostapd drops it silently).
        if f_eq(&peer_scalar, &own_scalar) && pt_bytes(&c, &peer_element) == pt_bytes(&c, &own_element) {
            return Err(STATUS_SILENT_DISCARD);
        }
        let k_elem = derive_k(&c, &pwe, &rand, &peer_scalar, &peer_element).ok_or(STATUS_UNSPECIFIED)?;
        let k = bn_to_be(&k_elem, plen);
        // Rejected-groups salt (hostapd `sae_derive_keys`): our own list is always empty
        // here, so the salt is the peer's list alone (either address order gives it).
        let rejected_salt: Option<Vec<u8>> = if h2e && !rejected.is_empty() { Some(rejected.clone()) } else { None };
        let (kck, pmk, pmkid) = derive_keys_ordered(&c, &k, &own_scalar, &peer_scalar, rejected_salt.as_deref());
        self.group = group;
        self.h2e = h2e;
        self.prime_len = plen;
        self.own_scalar = bn_to_be(&own_scalar, plen);
        self.own_element = pt_bytes(&c, &own_element);
        self.peer_scalar = bn_to_be(&peer_scalar, plen);
        self.peer_element = pt_bytes(&c, &peer_element);
        self.peer_rejected = rejected;
        self.password_id = pw_id;
        self.kck = kck;
        self.pmk = pmk;
        self.pmkid = pmkid;
        self.send_confirm = 0;
        self.own_confirm = None;
        self.state = SaeState::Committed;
        let mut body = group.to_le_bytes().to_vec();
        body.extend_from_slice(&self.own_scalar);
        body.extend_from_slice(&self.own_element);
        Ok((if h2e { STATUS_SAE_H2E } else { 0 }, body))
    }

    /// Check a confirm message and answer it with our own confirm body. A retransmitted
    /// confirm after acceptance gets the same answer again.
    pub fn process_confirm(&mut self, msg: &[u8]) -> Result<Vec<u8>, u16> {
        if self.state == SaeState::Accepted {
            if let Some(body) = &self.own_confirm { return Ok(body.clone()); }
            return Err(STATUS_UNSPECIFIED);
        }
        if self.state != SaeState::Committed { return Err(STATUS_UNSPECIFIED); }
        if msg.len() < 2 + 32 { return Err(STATUS_UNSPECIFIED); }
        let mut sc = [0u8; 2];
        sc.copy_from_slice(&msg[..2]);
        let verifier = cn_confirm(&self.kck, &sc, &self.peer_scalar, &self.peer_element, &self.own_scalar, &self.own_element);
        if verifier[..] != msg[2..34] { return Err(STATUS_CHALLENGE_FAIL); }
        self.send_confirm = self.send_confirm.wrapping_add(1).max(1);
        let sc = self.send_confirm.to_le_bytes();
        let mut body = sc.to_vec();
        let confirm = cn_confirm(&self.kck, &sc, &self.own_scalar, &self.own_element, &self.peer_scalar, &self.peer_element);
        body.extend_from_slice(&confirm);
        self.own_confirm = Some(body.clone());
        self.state = SaeState::Accepted;
        Ok(body)
    }
    pub fn uses_h2e(&self) -> bool { self.h2e }
    pub fn group(&self) -> u16 { self.group }
    pub fn prime_len(&self) -> usize { self.prime_len }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hx(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }

    #[test]
    fn generator_doubling_and_order() {
        // 2*G on P-256 (computed independently in Python) and r*G = infinity, (r-1)*G = -G.
        let c = curve(19).unwrap();
        let g = Pt { x: bn_from_hex("6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296"), y: bn_from_hex("4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5") };
        let two = pt_mul(&c, &g, &[2]).unwrap();
        assert_eq!(bn_to_be(&two.x, 32)[..], hx("7cf27b188d034f7e8a52380304b51ac3c08969e277f21b35a60b48fc47669978")[..]);
        assert_eq!(bn_to_be(&two.y, 32)[..], hx("07775510db8ed040293d9ac69f7430dbba7dade63ce982299e04b79d227873d1")[..]);
        assert!(pt_mul(&c, &g, &c.order).is_none(), "r*G is the identity");
        assert_eq!(pt_mul(&c, &g, &bn_sub(&c.order, &[1])).unwrap(), pt_neg(&c, &g));
        let c384 = curve(20).unwrap();
        let g384 = Pt { x: bn_from_hex("aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7"), y: bn_from_hex("3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f") };
        assert!(on_curve(&c384, &g384.x, &g384.y));
        assert!(pt_mul(&c384, &g384, &c384.order).is_none());
    }


    #[test]
    fn sqrt_and_legendre() {
        let c = curve(19).unwrap();
        for v in [2u32, 3, 5, 12345] {
            let sq = f_mul(&c, &[v], &[v]);
            let r = f_sqrt(&c, &sq).unwrap();
            assert_eq!(f_mul(&c, &r, &r), trim(sq));
        }
        // 2 is a quadratic residue mod P-256's p (p = 1 mod 8)
        assert!(is_qr(&c, &[2]));
        assert!(f_sqrt(&c, &[2]).is_some());
    }

    #[test]
    fn h2e_pt_and_pwe_known_answers() {
        // Python-generated (see the module note): ssid "esp32sim", password "esp32sim-pass".
        let c = curve(19).unwrap();
        let pt = derive_pt(&c, b"esp32sim", b"esp32sim-pass", None).unwrap();
        assert_eq!(bn_to_be(&pt.x, 32)[..], hx("3a1d64d2cfa6bd29f6385a70e1345b5a5fe9176922dde89f5d3aad05c1bd951a")[..]);
        assert_eq!(bn_to_be(&pt.y, 32)[..], hx("64cd6d46707aebbc64c4d818aa2ae5f3a63624e5a4741beecafd17debc3d5fa4")[..]);
        let sta = [2, 0x53, 0x54, 0x41, 0, 1];
        let ap = [2, 0x53, 0x49, 0x4d, 0, 1];
        let pwe = pwe_from_pt(&c, &pt, &sta, &ap).unwrap();
        assert_eq!(bn_to_be(&pwe.x, 32)[..], hx("1cbc85b414afe824269daab2f442c19b4d454169661950b6676ffb4da34e8dfa")[..]);
        assert_eq!(bn_to_be(&pwe.y, 32)[..], hx("4d60633c6c00c452b9684520dc809ac0a47493fcde894b0476cb58bfe86959f4")[..]);
    }

    #[test]
    fn hunting_and_pecking_pwe_known_answer() {
        let c = curve(19).unwrap();
        let sta = [2, 0x53, 0x54, 0x41, 0, 1];
        let ap = [2, 0x53, 0x49, 0x4d, 0, 1];
        let pwe = derive_pwe_hunting_pecking(&c, &sta, &ap, b"esp32sim-pass").unwrap();
        assert_eq!(bn_to_be(&pwe.x, 32)[..], hx("36a413bf4b8ba6d2565180475c6b15e2269b666ad58af6691ab3b6415c9a9608")[..]);
        assert_eq!(bn_to_be(&pwe.y, 32)[..], hx("c3ac483dbc4d73f251ab6dcc9cf8fc21228a1a22979476bfe3d2135064e4f648")[..]);
    }

    /// One full exchange against the Python vectors: fixed rand/mask on both sides,
    /// through the same primitives the authenticator uses, checked end to end.
    #[allow(clippy::too_many_arguments)]
    fn exchange_kat(pwe: Pt, sta_elem_hex: &str, ap_elem_hex: &str, k_hex: &str, kck_hex: &str, pmk_hex: &str, sta_confirm_hex: &str, ap_confirm_hex: &str) {
        let c = curve(19).unwrap();
        let rand_of = |hex: &str| bn_from_be(&hx(hex));
        let sta_rand = rand_of("1111111111111111111111111111111111111111111111111111111111111111");
        let sta_mask = rand_of("2222222222222222222222222222222222222222222222222222222222222222");
        let ap_rand = rand_of("3333333333333333333333333333333333333333333333333333333333333333");
        let ap_mask = rand_of("4444444444444444444444444444444444444444444444444444444444444444");
        let (sta_scalar, sta_elem) = derive_commit(&c, &pwe, &sta_rand, &sta_mask).unwrap();
        let (ap_scalar, ap_elem) = derive_commit(&c, &pwe, &ap_rand, &ap_mask).unwrap();
        assert_eq!(bn_to_be(&sta_scalar, 32)[..], hx("3333333333333333333333333333333333333333333333333333333333333333")[..]);
        assert_eq!(bn_to_be(&ap_scalar, 32)[..], hx("7777777777777777777777777777777777777777777777777777777777777777")[..]);
        assert_eq!(pt_bytes(&c, &sta_elem)[..], hx(sta_elem_hex)[..]);
        assert_eq!(pt_bytes(&c, &ap_elem)[..], hx(ap_elem_hex)[..]);
        let ks = derive_k(&c, &pwe, &sta_rand, &ap_scalar, &ap_elem).unwrap();
        let ka = derive_k(&c, &pwe, &ap_rand, &sta_scalar, &sta_elem).unwrap();
        assert_eq!(ks, ka);
        let k = bn_to_be(&ks, 32);
        assert_eq!(k[..], hx(k_hex)[..]);
        let (kck, pmk, _pmkid) = derive_keys_ordered(&c, &k, &ap_scalar, &sta_scalar, None);
        assert_eq!(kck[..], hx(kck_hex)[..]);
        assert_eq!(pmk[..], hx(pmk_hex)[..]);
        let sta_b = bn_to_be(&sta_scalar, 32);
        let ap_b = bn_to_be(&ap_scalar, 32);
        let sta_e = pt_bytes(&c, &sta_elem);
        let ap_e = pt_bytes(&c, &ap_elem);
        let sc: [u8; 2] = 1u16.to_le_bytes();
        assert_eq!(cn_confirm(&kck, &sc, &sta_b, &sta_e, &ap_b, &ap_e)[..], hx(sta_confirm_hex)[..]);
        assert_eq!(cn_confirm(&kck, &sc, &ap_b, &ap_e, &sta_b, &sta_e)[..], hx(ap_confirm_hex)[..]);
    }

    // ---- VirtualAp integration: a fake supplicant drives the whole exchange ----

    fn sta_frame(fc: u16, payload: &[u8], bssid: [u8; 6], sta: [u8; 6]) -> Vec<u8> {
        let mut frame = vec![0; 24];
        frame[..2].copy_from_slice(&fc.to_le_bytes());
        frame[4..10].copy_from_slice(&bssid);
        frame[10..16].copy_from_slice(&sta);
        frame[16..22].copy_from_slice(&bssid);
        frame.extend_from_slice(payload);
        frame
    }

    /// Drive a VirtualAp (WPA3 mode) through SAE + association + the 4-way handshake as a
    /// supplicant holding `password` does. `h2e` selects the commit status/derivation.
    fn virtual_ap_sae(h2e: bool, sta_password: &str) -> (crate::wifi::VirtualAp, [u8; 32]) {
        use crate::wifi::{ApConfig, ApSecurity, VirtualAp};
        let bssid = [2, 0x53, 0x49, 0x4d, 0, 1];
        let sta = [2, 0x53, 0x54, 0x41, 0, 1];
        let mode = if h2e { "wpa3-psk" } else { "wpa3-psk" };
        let cfg = ApConfig::parse(&format!("ssid=esp32sim,psk=esp32sim-pass,mode={mode}")).unwrap();
        assert_eq!(cfg.security, ApSecurity::Wpa3Psk);
        let mut ap = VirtualAp::new(cfg, false);
        let c = curve(19).unwrap();
        let pwe = if h2e {
            let pt = derive_pt(&c, b"esp32sim", sta_password.as_bytes(), None).unwrap();
            pwe_from_pt(&c, &pt, &sta, &bssid).unwrap()
        } else {
            derive_pwe_hunting_pecking(&c, &sta, &bssid, sta_password.as_bytes()).unwrap()
        };
        let rand = bn_from_be(&hx("5555555555555555555555555555555555555555555555555555555555555555"));
        let mask = bn_from_be(&hx("6666666666666666666666666666666666666666666666666666666666666666"));
        let (sta_scalar, sta_elem) = derive_commit(&c, &pwe, &rand, &mask).unwrap();
        let sta_scalar_b = bn_to_be(&sta_scalar, 32);
        let sta_elem_b = pt_bytes(&c, &sta_elem);
        // commit: auth alg 3, transaction 1, status 126 (H2E) or 0 (hunting-and-pecking)
        let mut commit = 19u16.to_le_bytes().to_vec();
        commit.extend_from_slice(&sta_scalar_b);
        commit.extend_from_slice(&sta_elem_b);
        let mut auth = 3u16.to_le_bytes().to_vec();
        auth.extend_from_slice(&1u16.to_le_bytes());
        auth.extend_from_slice(&(if h2e { STATUS_SAE_H2E } else { 0 }).to_le_bytes());
        auth.extend_from_slice(&commit);
        ap.on_station_tx(&sta_frame(11 << 4, &auth, bssid, sta), 0);
        let reply = ap.queue.pop().expect("commit reply").frame;
        assert_eq!(u16::from_le_bytes([reply[24], reply[25]]), 3, "SAE alg");
        assert_eq!(u16::from_le_bytes([reply[26], reply[27]]), 1, "commit transaction");
        assert_eq!(u16::from_le_bytes([reply[28], reply[29]]), if h2e { STATUS_SAE_H2E } else { 0 }, "reply status");
        let ap_body = &reply[30..];
        assert_eq!(ap_body.len(), 2 + 32 + 64);
        let ap_scalar = bn_from_be(&ap_body[2..34]);
        let ap_elem = pt_from_bytes(&c, &ap_body[34..98]).unwrap();
        // station keys + confirm (transaction 2)
        let k = bn_to_be(&derive_k(&c, &pwe, &rand, &ap_scalar, &ap_elem).unwrap(), 32);
        let (kck, pmk, _pmkid) = derive_keys_ordered(&c, &k, &ap_scalar, &sta_scalar, None);
        let sc: [u8; 2] = 1u16.to_le_bytes();
        let mut confirm = sc.to_vec();
        confirm.extend_from_slice(&cn_confirm(&kck, &sc, &sta_scalar_b, &sta_elem_b, &ap_body[2..34], &ap_body[34..98]));
        let mut auth2 = 3u16.to_le_bytes().to_vec();
        auth2.extend_from_slice(&2u16.to_le_bytes());
        auth2.extend_from_slice(&0u16.to_le_bytes());
        auth2.extend_from_slice(&confirm);
        ap.on_station_tx(&sta_frame(11 << 4, &auth2, bssid, sta), 10_000);
        let reply = ap.queue.pop().expect("confirm reply").frame;
        assert_eq!(u16::from_le_bytes([reply[26], reply[27]]), 2, "confirm transaction");
        assert_eq!(u16::from_le_bytes([reply[28], reply[29]]), 0, "confirm status");
        let ap_confirm = &reply[30..];
        assert_eq!(ap_confirm.len(), 34);
        let verifier = cn_confirm(&kck, &ap_confirm[..2].try_into().unwrap(), &ap_body[2..34], &ap_body[34..98], &sta_scalar_b, &sta_elem_b);
        assert_eq!(verifier[..], ap_confirm[2..34], "AP confirm verifies under the station KCK");
        assert_eq!(ap.sae.pmk(), Some(pmk), "both sides derived the same PMK");
        // association with an SAE RSN element (AKM 8)
        let mut assoc = vec![0x21, 0x04, 10, 0, 0, b"esp32sim".len() as u8];
        assoc[5] = 8;
        assoc.extend_from_slice(b"esp32sim");
        assoc.extend_from_slice(&[48, 20, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 8, 0xc0, 0, 0, 0, 0, 0, 0x0f, 0xac, 6, 0, 0]);
        // fix the RSN length byte to the real element size
        assoc[14] = 26;
        ap.on_station_tx(&sta_frame(0, &assoc, bssid, sta), 20_000);
        assert_eq!(ap.state, crate::wifi::StaState::Associated);
        let m1 = ap.queue.iter().find(|a| a.frame.len() > 40 && a.frame[30..32] == [0x88, 0x8e]).expect("message 1").frame.clone();
        let m1_body = &m1[32..];
        let key_info = u16::from_be_bytes([m1_body[5], m1_body[6]]);
        assert_eq!(key_info & 7, 0, "SAE descriptor version 0 (AKM-defined), got {key_info:#x}");
        let mut anonce = [0u8; 32];
        anonce.copy_from_slice(&m1_body[17..49]);
        // message 2: PTK by SHA-256 PRF, MIC by AES-CMAC
        let snonce = [0x5au8; 32];
        let ptk = crate::wifi::pairwise_keys_sha256(&pmk, bssid, sta, anonce, snonce);
        let mut m2 = vec![0u8; 99];
        m2[0] = 2; m2[1] = 3;
        m2[2..4].copy_from_slice(&(95u16 + 26).to_be_bytes());
        m2[4] = 2;
        // the AP's RSN element as sent in message 3 must be parseable; message 2 carries the sta RSN + nonce
        m2[5..7].copy_from_slice(&0x0108u16.to_be_bytes());
        m2[9..17].copy_from_slice(&m1_body[9..17]);
        m2[17..49].copy_from_slice(&snonce);
        m2[97..99].copy_from_slice(&26u16.to_be_bytes());
        m2.extend_from_slice(&assoc[14..14 + 26]);
        let mut key = [0u8; 16];
        key.copy_from_slice(&ptk[..16]);
        let mic = esp_periph::crypto::aes_cmac(&key, &m2);
        m2[81..97].copy_from_slice(&mic);
        let mut payload = vec![0xaa, 0xaa, 3, 0, 0, 0, 0x88, 0x8e];
        payload.extend_from_slice(&m2);
        ap.queue.clear();
        ap.on_station_tx(&sta_frame(0x0108, &payload, bssid, sta), 30_000);
        let m3 = ap.queue.iter().find(|a| a.frame.len() > 40 && a.frame[30..32] == [0x88, 0x8e]).expect("message 3").frame.clone();
        let m3_body = &m3[32..];
        let ki3 = u16::from_be_bytes([m3_body[5], m3_body[6]]);
        assert_eq!(ki3 & 7, 0, "message 3 descriptor version 0, got {ki3:#x}");
        let mut probe = m3_body.to_vec();
        let mic_recv: [u8; 16] = probe[81..97].try_into().unwrap();
        probe[81..97].fill(0);
        assert_eq!(esp_periph::crypto::aes_cmac(&key, &probe), mic_recv, "message 3 MIC verifies");
        assert_eq!(ap.wpa.state, crate::wifi::WpaState::AwaitingMessage4);
        // message 4: secure + MIC bits set
        let mut m4 = vec![0u8; 99];
        m4[0] = 2; m4[1] = 3;
        m4[2..4].copy_from_slice(&95u16.to_be_bytes());
        m4[4] = 2;
        m4[5..7].copy_from_slice(&0x0308u16.to_be_bytes());
        m4[9..17].copy_from_slice(&m3_body[9..17]);
        let mic4 = esp_periph::crypto::aes_cmac(&key, &m4);
        m4[81..97].copy_from_slice(&mic4);
        let mut payload = vec![0xaa, 0xaa, 3, 0, 0, 0, 0x88, 0x8e];
        payload.extend_from_slice(&m4);
        ap.on_station_tx(&sta_frame(0x0108, &payload, bssid, sta), 40_000);
        assert_eq!(ap.wpa.state, crate::wifi::WpaState::Installed, "keys installed after message 4");
        (ap, pmk)
    }

    #[test]
    fn virtual_ap_sae_h2e_and_hunting_and_pecking_end_to_end() {
        let (_ap, pmk) = virtual_ap_sae(true, "esp32sim-pass");
        assert_ne!(pmk, [0; 32]);
        let (_ap2, pmk_hp) = virtual_ap_sae(false, "esp32sim-pass");
        assert_ne!(pmk_hp, pmk, "H2E and hunting-and-pecking derive different PMKs for the same password");
    }

    #[test]
    fn virtual_ap_sae_wrong_password_never_accepts() {
        use crate::wifi::ApConfig;
        // the supplicant derives its keys from the wrong password: its confirm must fail
        let bssid = [2, 0x53, 0x49, 0x4d, 0, 1];
        let sta = [2, 0x53, 0x54, 0x41, 0, 1];
        let cfg = ApConfig::parse("ssid=esp32sim,psk=esp32sim-pass,mode=wpa3-psk").unwrap();
        let mut ap = crate::wifi::VirtualAp::new(cfg, false);
        let c = curve(19).unwrap();
        let pt = derive_pt(&c, b"esp32sim", b"wrong-password", None).unwrap();
        let pwe = pwe_from_pt(&c, &pt, &sta, &bssid).unwrap();
        let rand = bn_from_be(&hx("5555555555555555555555555555555555555555555555555555555555555555"));
        let mask = bn_from_be(&hx("6666666666666666666666666666666666666666666666666666666666666666"));
        let (s_scalar, s_elem) = derive_commit(&c, &pwe, &rand, &mask).unwrap();
        let mut commit = 19u16.to_le_bytes().to_vec();
        commit.extend_from_slice(&bn_to_be(&s_scalar, 32));
        commit.extend_from_slice(&pt_bytes(&c, &s_elem));
        let mut auth = 3u16.to_le_bytes().to_vec();
        auth.extend_from_slice(&1u16.to_le_bytes());
        auth.extend_from_slice(&126u16.to_le_bytes());
        auth.extend_from_slice(&commit);
        ap.on_station_tx(&sta_frame(11 << 4, &auth, bssid, sta), 0);
        let reply = ap.queue.pop().unwrap().frame;
        let ap_body = reply[30..].to_vec();
        let ap_scalar = bn_from_be(&ap_body[2..34]);
        let ap_elem = pt_from_bytes(&c, &ap_body[34..98]).unwrap();
        let k = bn_to_be(&derive_k(&c, &pwe, &rand, &ap_scalar, &ap_elem).unwrap(), 32);
        let (kck, _pmk, _) = derive_keys_ordered(&c, &k, &ap_scalar, &s_scalar, None);
        let sc: [u8; 2] = 1u16.to_le_bytes();
        let mut confirm = sc.to_vec();
        confirm.extend_from_slice(&cn_confirm(&kck, &sc, &bn_to_be(&s_scalar, 32), &pt_bytes(&c, &s_elem), &ap_body[2..34], &ap_body[34..98]));
        let mut auth2 = 3u16.to_le_bytes().to_vec();
        auth2.extend_from_slice(&2u16.to_le_bytes());
        auth2.extend_from_slice(&0u16.to_le_bytes());
        auth2.extend_from_slice(&confirm);
        ap.on_station_tx(&sta_frame(11 << 4, &auth2, bssid, sta), 10_000);
        let reply = ap.queue.pop().unwrap().frame;
        assert_eq!(u16::from_le_bytes([reply[28], reply[29]]), STATUS_CHALLENGE_FAIL, "wrong-password confirm refused");
        assert!(ap.sae.pmk().is_none());
    }

    #[test]
    fn full_exchange_kat_h2e_and_hunting_and_pecking() {
        let c = curve(19).unwrap();
        let sta = [2, 0x53, 0x54, 0x41, 0, 1];
        let ap = [2, 0x53, 0x49, 0x4d, 0, 1];
        let pt = derive_pt(&c, b"esp32sim", b"esp32sim-pass", None).unwrap();
        let pwe_h2e = pwe_from_pt(&c, &pt, &sta, &ap).unwrap();
        exchange_kat(pwe_h2e,
            "a61b61c3f6902352af2f54125461024b94ee25a20932e6c047d5db64e5707d4cd188df3ab742a90440121c5b8e37aaf827d98c293f029bf2a13649f6b2212a1c",
            "fd3b80d14f9cf1ec1c36678b89bfc66b1d616472d523ba35654f429e3bba1d6ae84274683b3975181aae1970443c2de56e818a72b454a9d2da78e89883c9764f",
            "e9be484b6fa1c63f5838167a647438eb9eb7742d3fc61c6f06bbd6d859b8aa93",
            "46e90c1c56180f535ea2bbd0da4b9fd43b88bf662123008ba173cc4352cf5578",
            "10faff8c23e9b1054e783c8eb4b98a2a4a7c40716495dbd0fb9c76cfb1f21ac6",
            "513d5f052aad2c6f06c3cdaa23e858d2b8fa8e4e6c8d074544b9d253e160186b",
            "111f03e751d3d6763f711122a8780401990fd7010b1524622e868317fb52dad3");
        let pwe_hp = derive_pwe_hunting_pecking(&c, &sta, &ap, b"esp32sim-pass").unwrap();
        exchange_kat(pwe_hp,
            "d67cd295bd3cd3da414ac833347f2c9d9bdc5664ff6369a574bc6990d37c9eda79ad9b148fb3e90b3028c8e836c1de5e7b3dde0fd8b4f0bf11f0f5f00189c0ec",
            "8ba385f6ad7746b54ff68d3068c17b5e986080414ffcb1fc4956f60df0d2159add0b355cebef3a760e44692c393dacbed776499af9da1af205bfdcc541966b75",
            "8738ed5f2a7e38d7148f174aa8fc3730cd3c5d53fe081aa275a38fbd34e3dcce",
            "72fdc5f37b63a801e52bc9ecb672030542a5e2a0d4c43a6a300be4cd6c69fd1d",
            "5e562b9129367ebfb20eb8f295b9e83684a9d541700b36650f282e5d6c620f0e",
            "8529428fdc10720da578c07db131f97d8435fd37ce530bdbcd2bde5c75175fee",
            "ec50537dfcfffec465f9bbaa7c00b296c8658e00efb7b512d52d859887703bc5");
    }
}
