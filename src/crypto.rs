//! Native Windows CNG (`bcrypt.dll`) cryptography for E2E peer sync and SHA-256 update verification.
//! Implements NIST SP 800-38D AES-256-GCM over `bcrypt.dll` AES-ECB, HKDF-SHA256, CSPRNG, hex, and base64.

use std::ffi::c_void;
use std::ptr;

type NtStatus = i32;
type Handle = *mut c_void;

const HMAC_FLAG: u32 = 0x0000_0008;
const SYS_RNG: u32 = 0x0000_0002;

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptOpenAlgorithmProvider(
        out: *mut Handle,
        id: *const u16,
        imp: *const u16,
        flags: u32,
    ) -> NtStatus;
    fn BCryptCloseAlgorithmProvider(alg: Handle, flags: u32) -> NtStatus;
    fn BCryptSetProperty(
        obj: Handle,
        prop: *const u16,
        val: *const u8,
        len: u32,
        flags: u32,
    ) -> NtStatus;
    fn BCryptCreateHash(
        alg: Handle,
        out: *mut Handle,
        obj: *mut u8,
        obj_len: u32,
        key: *const u8,
        key_len: u32,
        flags: u32,
    ) -> NtStatus;
    fn BCryptHashData(h: Handle, data: *const u8, len: u32, flags: u32) -> NtStatus;
    fn BCryptFinishHash(h: Handle, out: *mut u8, len: u32, flags: u32) -> NtStatus;
    fn BCryptDestroyHash(h: Handle) -> NtStatus;
    fn BCryptGenerateSymmetricKey(
        alg: Handle,
        out: *mut Handle,
        obj: *mut u8,
        obj_len: u32,
        key: *const u8,
        key_len: u32,
        flags: u32,
    ) -> NtStatus;
    fn BCryptDestroyKey(k: Handle) -> NtStatus;
    fn BCryptEncrypt(
        k: Handle,
        inp: *const u8,
        in_len: u32,
        pad: *const c_void,
        iv: *mut u8,
        iv_len: u32,
        out: *mut u8,
        out_len: u32,
        res: *mut u32,
        flags: u32,
    ) -> NtStatus;
    fn BCryptGenRandom(alg: Handle, buf: *mut u8, len: u32, flags: u32) -> NtStatus;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn ok(st: NtStatus, ctx: &str) -> Result<(), String> {
    if st >= 0 {
        Ok(())
    } else {
        Err(format!("{ctx} failed (0x{:08X})", st as u32))
    }
}

struct Alg(Handle);
impl Drop for Alg {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                BCryptCloseAlgorithmProvider(self.0, 0);
            }
        }
    }
}

struct Key(Handle);
impl Drop for Key {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                BCryptDestroyKey(self.0);
            }
        }
    }
}

struct Hash(Handle);
impl Drop for Hash {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                BCryptDestroyHash(self.0);
            }
        }
    }
}

pub fn random_bytes(out: &mut [u8]) -> Result<(), String> {
    if out.is_empty() {
        return Ok(());
    }
    let st =
        unsafe { BCryptGenRandom(ptr::null_mut(), out.as_mut_ptr(), out.len() as u32, SYS_RNG) };
    ok(st, "BCryptGenRandom")
}

fn hash_sha256_inner(key: Option<&[u8]>, msg: &[u8]) -> Result<[u8; 32], String> {
    let mut alg = ptr::null_mut();
    let id = wide("SHA256");
    let flags = if key.is_some() { HMAC_FLAG } else { 0 };
    ok(
        unsafe { BCryptOpenAlgorithmProvider(&raw mut alg, id.as_ptr(), ptr::null(), flags) },
        "Open SHA256",
    )?;
    let _alg = Alg(alg);

    let mut h = ptr::null_mut();
    let dummy = [0u8; 1];
    let (kptr, klen) = match key {
        Some([]) => (dummy.as_ptr(), 0),
        Some(k) => (k.as_ptr(), k.len() as u32),
        None => (ptr::null(), 0),
    };
    ok(
        unsafe { BCryptCreateHash(alg, &raw mut h, ptr::null_mut(), 0, kptr, klen, 0) },
        "CreateHash",
    )?;
    let _h = Hash(h);

    if !msg.is_empty() {
        ok(
            unsafe { BCryptHashData(h, msg.as_ptr(), msg.len() as u32, 0) },
            "HashData",
        )?;
    }
    let mut out = [0u8; 32];
    ok(
        unsafe { BCryptFinishHash(h, out.as_mut_ptr(), 32, 0) },
        "FinishHash",
    )?;
    Ok(out)
}

pub fn sha256(data: &[u8]) -> Result<[u8; 32], String> {
    hash_sha256_inner(None, data)
}

pub fn sha256_hex(data: &[u8]) -> Result<String, String> {
    Ok(hex_encode_lower(&sha256(data)?))
}

pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> Result<[u8; 32], String> {
    hash_sha256_inner(Some(key), msg)
}

pub fn hkdf_sha256(
    ikm: &[u8],
    salt: &[u8],
    info: &[u8],
    out_len: usize,
) -> Result<Vec<u8>, String> {
    let zeros = [0u8; 32];
    let prk = hmac_sha256(if salt.is_empty() { &zeros } else { salt }, ikm)?;
    let mut okm = Vec::with_capacity(out_len);
    let mut prev: Vec<u8> = Vec::new();
    let mut ctr: u8 = 1;
    while okm.len() < out_len {
        let mut buf = Vec::with_capacity(prev.len() + info.len() + 1);
        buf.extend_from_slice(&prev);
        buf.extend_from_slice(info);
        buf.push(ctr);
        let t = hmac_sha256(&prk, &buf)?;
        let take = (out_len - okm.len()).min(t.len());
        okm.extend_from_slice(&t[..take]);
        prev = t.to_vec();
        ctr = ctr.wrapping_add(1);
    }
    Ok(okm)
}

fn open_aes_ecb(key: &[u8]) -> Result<(Alg, Key), String> {
    if !matches!(key.len(), 16 | 24 | 32) {
        return Err(format!("Invalid AES key length {}", key.len()));
    }
    let mut alg = ptr::null_mut();
    let id = wide("AES");
    ok(
        unsafe { BCryptOpenAlgorithmProvider(&raw mut alg, id.as_ptr(), ptr::null(), 0) },
        "Open AES",
    )?;
    let ag = Alg(alg);
    let prop = wide("ChainingMode");
    let mv = wide("ChainingModeECB");
    ok(
        unsafe {
            BCryptSetProperty(
                alg,
                prop.as_ptr(),
                mv.as_ptr().cast(),
                (mv.len() * 2) as u32,
                0,
            )
        },
        "Set AES mode",
    )?;
    let mut kh = ptr::null_mut();
    ok(
        unsafe {
            BCryptGenerateSymmetricKey(
                alg,
                &raw mut kh,
                ptr::null_mut(),
                0,
                key.as_ptr(),
                key.len() as u32,
                0,
            )
        },
        "Gen AES key",
    )?;
    Ok((ag, Key(kh)))
}

fn aes_ecb(kh: Handle, blk: &[u8; 16]) -> Result<[u8; 16], String> {
    let mut out = [0u8; 16];
    let mut n = 0u32;
    ok(
        unsafe {
            BCryptEncrypt(
                kh,
                blk.as_ptr(),
                16,
                ptr::null(),
                ptr::null_mut(),
                0,
                out.as_mut_ptr(),
                16,
                &raw mut n,
                0,
            )
        },
        "AES-ECB",
    )?;
    Ok(out)
}

fn gf_mul(x: [u8; 16], mut v: [u8; 16]) -> [u8; 16] {
    let mut z = [0u8; 16];
    for i in 0..128usize {
        if ((x[i >> 3] >> (7 - (i & 7))) & 1) != 0 {
            for (zb, vb) in z.iter_mut().zip(v.iter()) {
                *zb ^= *vb;
            }
        }
        let lsb = v[15] & 1;
        for b in (1..16).rev() {
            v[b] = (v[b] >> 1) | (v[b - 1] << 7);
        }
        v[0] >>= 1;
        if lsb != 0 {
            v[0] ^= 0xE1;
        }
    }
    z
}

fn ghash_feed(h: [u8; 16], acc: &mut [u8; 16], data: &[u8]) {
    let (chunks, rem) = data.as_chunks::<16>();
    for ch in chunks {
        for (a, &b) in acc.iter_mut().zip(ch.iter()) {
            *a ^= b;
        }
        *acc = gf_mul(*acc, h);
    }
    if !rem.is_empty() {
        for (a, &b) in acc.iter_mut().zip(rem.iter()) {
            *a ^= b;
        }
        *acc = gf_mul(*acc, h);
    }
}

fn ghash(h: [u8; 16], aad: &[u8], ct: &[u8]) -> [u8; 16] {
    let mut acc = [0u8; 16];
    ghash_feed(h, &mut acc, aad);
    ghash_feed(h, &mut acc, ct);
    let mut lens = [0u8; 16];
    lens[..8].copy_from_slice(&((aad.len() as u64) * 8).to_be_bytes());
    lens[8..].copy_from_slice(&((ct.len() as u64) * 8).to_be_bytes());
    ghash_feed(h, &mut acc, &lens);
    acc
}

fn gcm_j0(h: [u8; 16], nonce: &[u8]) -> [u8; 16] {
    if nonce.len() == 12 {
        let mut j0 = [0u8; 16];
        j0[..12].copy_from_slice(nonce);
        j0[15] = 1;
        j0
    } else {
        ghash(h, &[], nonce)
    }
}

fn ctr_xor(kh: Handle, mut ctr: [u8; 16], src: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(src.len() + 16);
    for ch in src.chunks(16) {
        let next = u32::from_be_bytes([ctr[12], ctr[13], ctr[14], ctr[15]]).wrapping_add(1);
        ctr[12..16].copy_from_slice(&next.to_be_bytes());
        let ks = aes_ecb(kh, &ctr)?;
        for (&b, &k) in ch.iter().zip(ks.iter()) {
            out.push(b ^ k);
        }
    }
    Ok(out)
}

pub fn aes_gcm_encrypt(
    key: &[u8],
    nonce: &[u8],
    plain: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, String> {
    if nonce.len() != 12 {
        return Err("GCM requires 12-byte nonce".into());
    }
    let (_a, kh) = open_aes_ecb(key)?;
    let h = aes_ecb(kh.0, &[0u8; 16])?;
    let j0 = gcm_j0(h, nonce);
    let mut out = ctr_xor(kh.0, j0, plain)?;
    let s = ghash(h, aad, &out);
    let ej0 = aes_ecb(kh.0, &j0)?;
    for (sb, eb) in s.iter().zip(ej0.iter()) {
        out.push(sb ^ eb);
    }
    Ok(out)
}

pub fn aes_gcm_decrypt(
    key: &[u8],
    nonce: &[u8],
    ct_tag: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, String> {
    if nonce.len() != 12 || ct_tag.len() < 16 {
        return Err("Invalid GCM ciphertext".into());
    }
    let (ct, tag) = ct_tag.split_at(ct_tag.len() - 16);
    let (_a, kh) = open_aes_ecb(key)?;
    let h = aes_ecb(kh.0, &[0u8; 16])?;
    let j0 = gcm_j0(h, nonce);
    let s = ghash(h, aad, ct);
    let ej0 = aes_ecb(kh.0, &j0)?;
    let diff = s
        .iter()
        .zip(ej0.iter())
        .zip(tag.iter())
        .fold(0u8, |d, ((sb, eb), tb)| d | ((sb ^ eb) ^ tb));
    if diff != 0 {
        return Err("AES-GCM tag mismatch".into());
    }
    ctr_xor(kh.0, j0, ct)
}

pub fn hex_encode_lower(data: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(data.len() * 2);
    for &b in data {
        out.push(H[(b >> 4) as usize] as char);
        out.push(H[(b & 0x0F) as usize] as char);
    }
    out
}

pub fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    let (pairs, _) = bytes.as_chunks::<2>();
    let nibble = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(pairs.len());
    for &[a, b] in pairs {
        out.push((nibble(a)? << 4) | nibble(b)?);
    }
    Some(out)
}

pub fn b64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for ch in data.chunks(3) {
        let b0 = ch[0] as u32;
        let b1 = *ch.get(1).unwrap_or(&0) as u32;
        let b2 = *ch.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if ch.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if ch.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

pub fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    };
    let clean: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for ch in clean.as_chunks::<4>().0 {
        let a = val(ch[0])? as u32;
        let b = val(ch[1])? as u32;
        let pad2 = ch[2] == b'=';
        let pad3 = ch[3] == b'=';
        if pad2 && !pad3 {
            return None;
        }
        let c = if pad2 { 0 } else { val(ch[2])? as u32 };
        let d = if pad3 { 0 } else { val(ch[3])? as u32 };
        let n = (a << 18) | (b << 12) | (c << 6) | d;
        out.push((n >> 16) as u8);
        if !pad2 {
            out.push(((n >> 8) & 0xFF) as u8);
        }
        if !pad3 {
            out.push((n & 0xFF) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_hkdf_aes_gcm_and_b64_round_trip() {
        assert_eq!(
            sha256_hex(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let key = hkdf_sha256(b"test-secret", b"quota-watch-sync-v1", b"key", 32).unwrap();
        let mut nonce = [0u8; 12];
        random_bytes(&mut nonce).unwrap();
        let plain = br#"{"name":"Alice","you":24.5}"#;
        let aad = b"qw-v1:room:dev";
        let ct = aes_gcm_encrypt(&key, &nonce, plain, aad).unwrap();
        assert_eq!(aes_gcm_decrypt(&key, &nonce, &ct, aad).unwrap(), plain);
        assert!(aes_gcm_decrypt(&key, &nonce, &ct, b"wrong-aad").is_err());

        let b64 = b64_encode(&ct);
        assert_eq!(b64_decode(&b64).unwrap(), ct);
    }
}
