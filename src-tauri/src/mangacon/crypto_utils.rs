//! Shared self-contained decryption, decompression, script unpacking, and payload
//! normalization utilities used by `parser.rs` and `discover.rs`:
//! - CopyManga AES-128-CBC + PKCS#7 / Hex decryptor
//! - MangaCon 3-LFSR package stream cipher
//! - LZString `decompressFromBase64` (for Manhuagui `__VIEWSTATE` & packed dicts)
//! - Dean Edwards `eval(function(p,a,c,k,e,d)...)` JS unpacker
//! - Python-style single-quoted dict list -> JSON converter

use anyhow::{anyhow, bail, Context, Result};
use std::collections::HashMap;

/// MangaCon's 3-LFSR stream cipher at VA `0x00472A50..0x00472F20` (seed = GBK `"参数错误"`).
pub fn decrypt_mangacon_package_entry(buf: &[u8]) -> Vec<u8> {
    const SEED_RAW: &[u8] = b"\xb2\xce\xca\xfd\xb4\xed\xce\xf3";
    let mut seed = [0u8; 12];
    for i in 0..12 {
        seed[i] = SEED_RAW[i % SEED_RAW.len()];
    }

    let mut r0: u32 = 0x1357_9BDF;
    let mut r1: u32 = 0x2468_ACE0;
    let mut r2: u32 = 0xFDB9_7531;
    for i in 0..4 {
        r0 = (r0 << 8) | (seed[i] as u32);
        r1 = (r1 << 8) | (seed[i + 4] as u32);
        r2 = (r2 << 8) | (seed[i + 8] as u32);
    }
    if r0 == 0 {
        r0 = 0x1357_9BDF;
    }
    if r1 == 0 {
        r1 = 0x2468_ACE0;
    }
    if r2 == 0 {
        r2 = 0xFDB9_7531;
    }

    let (m0, m1, m2) = (0x8000_0062u32, 0x4000_0020u32, 0x1000_0002u32);
    let (a0, a1, a2) = (0x7FFF_FFFFu32, 0x3FFF_FFFFu32, 0x0FFF_FFFFu32);
    let (o0, o1, o2) = (0x8000_0000u32, 0xC000_0000u32, 0xF000_0000u32);

    let mut out = Vec::with_capacity(buf.len());
    for &byte in buf {
        let mut b1 = r1 & 1;
        let mut b2 = r2 & 1;
        let mut bl = 0u8;
        for _ in 0..8 {
            if (r0 & 1) != 0 {
                r0 = ((m0 >> 1) ^ r0) | o0;
                if (r1 & 1) != 0 {
                    r1 = ((m1 >> 1) ^ r1) | o1;
                    b1 = 1;
                } else {
                    r1 = (r1 >> 1) & a1;
                    b1 = 0;
                }
            } else {
                r0 = (r0 >> 1) & a0;
                if (r2 & 1) != 0 {
                    r2 = ((m2 >> 1) ^ r2) | o2;
                    b2 = 1;
                } else {
                    r2 = (r2 >> 1) & a2;
                    b2 = 0;
                }
            }
            bl = (bl << 1) | ((b1 ^ b2) as u8);
        }
        out.push(byte ^ bl);
    }
    out
}

// ============================================================================
// Self-Contained AES-128-CBC + PKCS#7 & Hex Decryptor (CopyManga)
// ============================================================================

const AES_SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const AES_INV_SBOX: [u8; 256] = [
    0x52, 0x09, 0x6a, 0xd5, 0x30, 0x36, 0xa5, 0x38, 0xbf, 0x40, 0xa3, 0x9e, 0x81, 0xf3, 0xd7, 0xfb,
    0x7c, 0xe3, 0x39, 0x82, 0x9b, 0x2f, 0xff, 0x87, 0x34, 0x8e, 0x43, 0x44, 0xc4, 0xde, 0xe9, 0xcb,
    0x54, 0x7b, 0x94, 0x32, 0xa6, 0xc2, 0x23, 0x3d, 0xee, 0x4c, 0x95, 0x0b, 0x42, 0xfa, 0xc3, 0x4e,
    0x08, 0x2e, 0xa1, 0x66, 0x28, 0xd9, 0x24, 0xb2, 0x76, 0x5b, 0xa2, 0x49, 0x6d, 0x8b, 0xd1, 0x25,
    0x72, 0xf8, 0xf6, 0x64, 0x86, 0x68, 0x98, 0x16, 0xd4, 0xa4, 0x5c, 0xcc, 0x5d, 0x65, 0xb6, 0x92,
    0x6c, 0x70, 0x48, 0x50, 0xfd, 0xed, 0xb9, 0xda, 0x5e, 0x15, 0x46, 0x57, 0xa7, 0x8d, 0x9d, 0x84,
    0x90, 0xd8, 0xab, 0x00, 0x8c, 0xbc, 0xd3, 0x0a, 0xf7, 0xe4, 0x58, 0x05, 0xb8, 0xb3, 0x45, 0x06,
    0xd0, 0x2c, 0x1e, 0x8f, 0xca, 0x3f, 0x0f, 0x02, 0xc1, 0xaf, 0xbd, 0x03, 0x01, 0x13, 0x8a, 0x6b,
    0x3a, 0x91, 0x11, 0x41, 0x4f, 0x67, 0xdc, 0xea, 0x97, 0xf2, 0xcf, 0xce, 0xf0, 0xb4, 0xe6, 0x73,
    0x96, 0xac, 0x74, 0x22, 0xe7, 0xad, 0x35, 0x85, 0xe2, 0xf9, 0x37, 0xe8, 0x1c, 0x75, 0xdf, 0x6e,
    0x47, 0xf1, 0x1a, 0x71, 0x1d, 0x29, 0xc5, 0x89, 0x6f, 0xb7, 0x62, 0x0e, 0xaa, 0x18, 0xbe, 0x1b,
    0xfc, 0x56, 0x3e, 0x4b, 0xc6, 0xd2, 0x79, 0x20, 0x9a, 0xdb, 0xc0, 0xfe, 0x78, 0xcd, 0x5a, 0xf4,
    0x1f, 0xdd, 0xa8, 0x33, 0x88, 0x07, 0xc7, 0x31, 0xb1, 0x12, 0x10, 0x59, 0x27, 0x80, 0xec, 0x5f,
    0x60, 0x51, 0x7f, 0xa9, 0x19, 0xb5, 0x4a, 0x0d, 0x2d, 0xe5, 0x7a, 0x9f, 0x93, 0xc9, 0x9c, 0xef,
    0xa0, 0xe0, 0x3b, 0x4d, 0xae, 0x2a, 0xf5, 0xb0, 0xc8, 0xeb, 0xbb, 0x3c, 0x83, 0x53, 0x99, 0x61,
    0x17, 0x2b, 0x04, 0x7e, 0xba, 0x77, 0xd6, 0x26, 0xe1, 0x69, 0x14, 0x63, 0x55, 0x21, 0x0c, 0x7d,
];

const AES_RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1b;
        }
        b >>= 1;
    }
    p
}

fn expand_key_128(key: &[u8; 16]) -> [[u8; 16]; 11] {
    let mut round_keys = [[0u8; 16]; 11];
    round_keys[0].copy_from_slice(key);
    for r in 1..=10 {
        let prev = round_keys[r - 1];
        let mut cur = [0u8; 16];
        let t0 = AES_SBOX[prev[13] as usize] ^ AES_RCON[r - 1];
        let t1 = AES_SBOX[prev[14] as usize];
        let t2 = AES_SBOX[prev[15] as usize];
        let t3 = AES_SBOX[prev[12] as usize];
        cur[0] = prev[0] ^ t0;
        cur[1] = prev[1] ^ t1;
        cur[2] = prev[2] ^ t2;
        cur[3] = prev[3] ^ t3;
        for i in 4..16 {
            cur[i] = prev[i] ^ cur[i - 4];
        }
        round_keys[r] = cur;
    }
    round_keys
}

fn aes128_decrypt_block(block: &mut [u8; 16], round_keys: &[[u8; 16]; 11]) {
    for i in 0..16 {
        block[i] ^= round_keys[10][i];
    }
    for r in (1..=9).rev() {
        inv_shift_rows(block);
        for b in block.iter_mut() {
            *b = AES_INV_SBOX[*b as usize];
        }
        for i in 0..16 {
            block[i] ^= round_keys[r][i];
        }
        inv_mix_columns(block);
    }
    inv_shift_rows(block);
    for b in block.iter_mut() {
        *b = AES_INV_SBOX[*b as usize];
    }
    for i in 0..16 {
        block[i] ^= round_keys[0][i];
    }
}

fn inv_shift_rows(s: &mut [u8; 16]) {
    let tmp = *s;
    s[1] = tmp[13];
    s[5] = tmp[1];
    s[9] = tmp[5];
    s[13] = tmp[9];

    s[2] = tmp[10];
    s[6] = tmp[14];
    s[10] = tmp[2];
    s[14] = tmp[6];

    s[3] = tmp[7];
    s[7] = tmp[11];
    s[11] = tmp[15];
    s[15] = tmp[3];
}

fn inv_mix_columns(s: &mut [u8; 16]) {
    for c in 0..4 {
        let i = c * 4;
        let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
        s[i] = gf_mul(a0, 0x0e) ^ gf_mul(a1, 0x0b) ^ gf_mul(a2, 0x0d) ^ gf_mul(a3, 0x09);
        s[i + 1] = gf_mul(a0, 0x09) ^ gf_mul(a1, 0x0e) ^ gf_mul(a2, 0x0b) ^ gf_mul(a3, 0x0d);
        s[i + 2] = gf_mul(a0, 0x0d) ^ gf_mul(a1, 0x09) ^ gf_mul(a2, 0x0e) ^ gf_mul(a3, 0x0b);
        s[i + 3] = gf_mul(a0, 0x0b) ^ gf_mul(a1, 0x0d) ^ gf_mul(a2, 0x09) ^ gf_mul(a3, 0x0e);
    }
}

pub fn aes128_cbc_decrypt_pkcs7(
    key: &[u8; 16],
    iv: &[u8; 16],
    ciphertext: &[u8],
) -> Result<Vec<u8>> {
    if ciphertext.is_empty() || !ciphertext.len().is_multiple_of(16) {
        bail!("AES-128-CBC 密文长度必须是 16 字节的整数倍");
    }
    let round_keys = expand_key_128(key);
    let mut out = Vec::with_capacity(ciphertext.len());
    let mut prev_block = *iv;

    for chunk in ciphertext.chunks_exact(16) {
        let mut block = [0u8; 16];
        block.copy_from_slice(chunk);
        let cipher_copy = block;
        aes128_decrypt_block(&mut block, &round_keys);
        for i in 0..16 {
            block[i] ^= prev_block[i];
        }
        out.extend_from_slice(&block);
        prev_block = cipher_copy;
    }

    if let Some(&pad) = out.last() {
        let pad_len = pad as usize;
        if (1..=16).contains(&pad_len)
            && out.len() >= pad_len
            && out[out.len() - pad_len..].iter().all(|&b| b == pad)
        {
            out.truncate(out.len() - pad_len);
        }
    }
    Ok(out)
}

pub fn decode_hex(hex_str: &str) -> Result<Vec<u8>> {
    let clean = hex_str.trim();
    if !clean.len().is_multiple_of(2) {
        bail!("十六进制数据长度不是偶数");
    }
    let mut out = Vec::with_capacity(clean.len() / 2);
    let bytes = clean.as_bytes();
    for i in (0..bytes.len()).step_by(2) {
        let hi = hex_nibble(bytes[i])?;
        let lo = hex_nibble(bytes[i + 1])?;
        out.push((hi << 4) | lo);
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => bail!("非法十六进制字符: {}", b as char),
    }
}

pub fn decrypt_copymanga_results(encrypted_results: &str, ccz_key: &str) -> Result<String> {
    if encrypted_results.len() <= 16 || !encrypted_results.is_char_boundary(16) {
        bail!("拷贝漫画加密章节数据长度不足或格式异常");
    }
    let key_bytes = ccz_key.as_bytes();
    if key_bytes.len() < 16 {
        bail!("拷贝漫画解密密钥 (ccz) 长度不足 16 字节");
    }
    let mut key = [0u8; 16];
    key.copy_from_slice(&key_bytes[..16]);

    let mut iv = [0u8; 16];
    iv.copy_from_slice(&encrypted_results.as_bytes()[..16]);

    let ciphertext = decode_hex(&encrypted_results[16..])?;
    let plaintext = aes128_cbc_decrypt_pkcs7(&key, &iv, &ciphertext)?;
    String::from_utf8(plaintext).context("拷贝漫画解密后的章节 JSON 不是有效 UTF-8")
}

#[cfg(test)]
fn shift_rows(s: &mut [u8; 16]) {
    let tmp = *s;
    s[1] = tmp[5];
    s[5] = tmp[9];
    s[9] = tmp[13];
    s[13] = tmp[1];

    s[2] = tmp[10];
    s[6] = tmp[14];
    s[10] = tmp[2];
    s[14] = tmp[6];

    s[3] = tmp[15];
    s[7] = tmp[3];
    s[11] = tmp[7];
    s[15] = tmp[11];
}

#[cfg(test)]
fn mix_columns(s: &mut [u8; 16]) {
    for c in 0..4 {
        let i = c * 4;
        let (a0, a1, a2, a3) = (s[i], s[i + 1], s[i + 2], s[i + 3]);
        s[i] = gf_mul(a0, 0x02) ^ gf_mul(a1, 0x03) ^ a2 ^ a3;
        s[i + 1] = a0 ^ gf_mul(a1, 0x02) ^ gf_mul(a2, 0x03) ^ a3;
        s[i + 2] = a0 ^ a1 ^ gf_mul(a2, 0x02) ^ gf_mul(a3, 0x03);
        s[i + 3] = gf_mul(a0, 0x03) ^ a1 ^ a2 ^ gf_mul(a3, 0x02);
    }
}

#[cfg(test)]
fn aes128_encrypt_block(block: &mut [u8; 16], round_keys: &[[u8; 16]; 11]) {
    for i in 0..16 {
        block[i] ^= round_keys[0][i];
    }
    for round_key in &round_keys[1..=9] {
        for b in block.iter_mut() {
            *b = AES_SBOX[*b as usize];
        }
        shift_rows(block);
        mix_columns(block);
        for i in 0..16 {
            block[i] ^= round_key[i];
        }
    }
    for b in block.iter_mut() {
        *b = AES_SBOX[*b as usize];
    }
    shift_rows(block);
    for i in 0..16 {
        block[i] ^= round_keys[10][i];
    }
}

#[cfg(test)]
pub(crate) fn encrypt_copymanga_results_for_test(
    plaintext: &str,
    ccz_key: &str,
    iv_prefix: &str,
) -> String {
    assert!(ccz_key.len() >= 16);
    assert_eq!(iv_prefix.len(), 16);
    let mut key = [0u8; 16];
    key.copy_from_slice(&ccz_key.as_bytes()[..16]);
    let mut iv = [0u8; 16];
    iv.copy_from_slice(iv_prefix.as_bytes());

    let round_keys = expand_key_128(&key);
    let mut padded = plaintext.as_bytes().to_vec();
    let pad_len = 16 - (padded.len() % 16);
    padded.resize(padded.len() + pad_len, pad_len as u8);

    let mut hex_out = String::with_capacity(16 + padded.len() * 2);
    hex_out.push_str(iv_prefix);
    let mut prev = iv;
    for chunk in padded.chunks_exact(16) {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ prev[i];
        }
        aes128_encrypt_block(&mut block, &round_keys);
        for b in block {
            hex_out.push_str(&format!("{b:02x}"));
        }
        prev = block;
    }
    hex_out
}

// ============================================================================
// Self-Contained LZString `decompressFromBase64` (for Manhuagui `__VIEWSTATE`)
// ============================================================================

pub fn lz_string_decompress_from_base64(input: &str) -> Option<String> {
    const BASE64_ALPHABET: &[u8; 65] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";
    let mut rev = [255u8; 256];
    for (idx, &ch) in BASE64_ALPHABET.iter().enumerate() {
        rev[ch as usize] = idx as u8;
    }
    let bytes: Vec<u8> = input
        .bytes()
        .filter(|&b| !b.is_ascii_whitespace())
        .collect();
    if bytes.is_empty() {
        return Some(String::new());
    }

    lz_decompress(bytes.len(), 32, |index| {
        bytes
            .get(index)
            .and_then(|&b| {
                let v = rev[b as usize];
                if v == 255 {
                    None
                } else {
                    Some(v as u32)
                }
            })
            .unwrap_or(0)
    })
}

fn lz_decompress<F>(length: usize, reset_value: u32, get_next_value: F) -> Option<String>
where
    F: Fn(usize) -> u32,
{
    let mut dictionary: Vec<Vec<u16>> = vec![vec![0], vec![1], vec![2]];
    let mut enlarge_in: usize = 4;
    let mut dict_size: usize = 4;
    let mut num_bits: usize = 3;

    let mut data_val = get_next_value(0);
    let mut data_position = reset_value;
    let mut data_index = 1usize;

    let mut read_bits = |n_bits: usize| -> Option<u32> {
        if data_index > length + 1 {
            return None;
        }
        let mut bits = 0u32;
        let mut power = 1u32;
        while power != (1u32 << n_bits) {
            let resb = data_val & data_position;
            data_position >>= 1;
            if data_position == 0 {
                data_position = reset_value;
                data_val = get_next_value(data_index);
                data_index += 1;
            }
            if resb > 0 {
                bits |= power;
            }
            power <<= 1;
        }
        Some(bits)
    };

    let first_tag = read_bits(2)?;
    let first_char = match first_tag {
        0 => read_bits(8)? as u16,
        1 => read_bits(16)? as u16,
        2 => return Some(String::new()),
        _ => return None,
    };

    let w_first = vec![first_char];
    dictionary.push(w_first.clone());
    let mut w = w_first.clone();
    let mut result_u16: Vec<u16> = w_first;

    loop {
        let mut c = read_bits(num_bits)? as usize;
        match c {
            0 => {
                let ch = read_bits(8)? as u16;
                dictionary.push(vec![ch]);
                c = dict_size;
                dict_size += 1;
                enlarge_in -= 1;
            }
            1 => {
                let ch = read_bits(16)? as u16;
                dictionary.push(vec![ch]);
                c = dict_size;
                dict_size += 1;
                enlarge_in -= 1;
            }
            2 => {
                return Some(String::from_utf16_lossy(&result_u16));
            }
            _ => {}
        }

        if enlarge_in == 0 {
            enlarge_in = 1usize << num_bits;
            num_bits += 1;
        }

        let entry = if c < dictionary.len() {
            dictionary[c].clone()
        } else if c == dict_size {
            let mut e = w.clone();
            e.push(w[0]);
            e
        } else {
            return None;
        };

        result_u16.extend_from_slice(&entry);

        let mut new_dict_entry = w;
        new_dict_entry.push(entry[0]);
        dictionary.push(new_dict_entry);
        dict_size += 1;
        enlarge_in -= 1;

        w = entry;

        if enlarge_in == 0 {
            enlarge_in = 1usize << num_bits;
            num_bits += 1;
        }
    }
}

// ============================================================================
// Dean Edwards `eval(function(p,a,c,k,e,d)...)` JS Unpacker
// ============================================================================

pub fn unpack_dean_edwards_from_html(html: &str) -> Result<String> {
    let start_idx = html
        .find("function(p,a,c,k,e,d)")
        .ok_or_else(|| anyhow!("未找到 function(p,a,c,k,e,d) 压缩脚本"))?;
    let from_fn = &html[start_idx..];
    let payload_marker = if let Some(p) = from_fn.find("return p;}('") {
        p + "return p;}('".len()
    } else if let Some(p) = from_fn.find("return p}('") {
        p + "return p}('".len()
    } else {
        bail!("未找到 packed 脚本的 return p;}}(' 起始位置");
    };

    let after_payload_start = &from_fn[payload_marker..];
    let end_marker = after_payload_start
        .find("{})")
        .ok_or_else(|| anyhow!("未找到 packed 脚本的 {{}}) 结束位置"))?;
    let inner = &after_payload_start[..end_marker];

    let (split_pos, is_lz_base64) = if let Some(pos) = inner.rfind("['\\x73\\x70\\x6c\\x69\\x63']") {
        (pos, true)
    } else if let Some(pos) = inner.rfind(".splic(") {
        (pos, true)
    } else if let Some(pos) = inner.rfind(".split(") {
        (pos, false)
    } else {
        bail!("未找到 packed 脚本字典的分隔调用");
    };

    let before_split = inner[..split_pos].trim_end();
    let before_k_close = before_split
        .strip_suffix('\'')
        .ok_or_else(|| anyhow!("packed 字典缺少闭合单引号"))?;
    let k_open_comma = before_k_close
        .rfind(",'")
        .ok_or_else(|| anyhow!("packed 字典缺少起始单引号"))?;
    let k_raw = &before_k_close[k_open_comma + 2..];

    let before_k = &before_k_close[..k_open_comma];
    let count_comma = before_k
        .rfind(',')
        .ok_or_else(|| anyhow!("packed 脚本缺少 count 参数"))?;
    let count: usize = before_k[count_comma + 1..]
        .trim()
        .parse()
        .context("解析 packed count 失败")?;

    let before_count = &before_k[..count_comma];
    let radix_comma = before_count
        .rfind(',')
        .ok_or_else(|| anyhow!("packed 脚本缺少 radix 参数"))?;
    let radix: usize = before_count[radix_comma + 1..]
        .trim()
        .parse()
        .context("解析 packed radix 失败")?;

    let payload_quoted = before_count[..radix_comma].trim_end();
    let payload_escaped = payload_quoted
        .strip_suffix('\'')
        .ok_or_else(|| anyhow!("packed payload 缺少闭合单引号"))?;

    let dict_str = if is_lz_base64 {
        lz_string_decompress_from_base64(k_raw)
            .ok_or_else(|| anyhow!("解压漫画柜 LZString Base64 字典失败"))?
    } else {
        k_raw.to_string()
    };
    let dict: Vec<&str> = dict_str.split('|').collect();

    let mut sym_map = HashMap::with_capacity(count);
    for idx in (0..count).rev() {
        let key = encode_dean_edwards_base(idx, radix);
        let val = dict
            .get(idx)
            .copied()
            .filter(|s| !s.is_empty())
            .unwrap_or(key.as_str())
            .to_string();
        sym_map.insert(key, val);
    }

    // Unescape JS string escapes in payload (`\'` -> `'`, `\\` -> `\`)
    let mut payload = String::with_capacity(payload_escaped.len());
    let mut chars = payload_escaped.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(&next_ch) = chars.peek() {
                if next_ch == '\'' || next_ch == '"' || next_ch == '\\' {
                    payload.push(next_ch);
                    chars.next();
                    continue;
                }
            }
        }
        payload.push(ch);
    }

    // Replace word tokens `\b\w+\b` using `sym_map`
    let mut out = String::with_capacity(payload.len() * 2);
    let mut token = String::new();
    for ch in payload.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            token.push(ch);
        } else {
            if !token.is_empty() {
                if let Some(rep) = sym_map.get(&token) {
                    out.push_str(rep);
                } else {
                    out.push_str(&token);
                }
                token.clear();
            }
            out.push(ch);
        }
    }
    if !token.is_empty() {
        if let Some(rep) = sym_map.get(&token) {
            out.push_str(rep);
        } else {
            out.push_str(&token);
        }
    }

    Ok(out)
}

fn encode_dean_edwards_base(num: usize, radix: usize) -> String {
    if radix == 0 {
        return "0".to_string();
    }
    let prefix = if num < radix {
        String::new()
    } else {
        encode_dean_edwards_base(num / radix, radix)
    };
    let rem = num % radix;
    let ch = if rem > 35 {
        char::from_u32((rem as u32) + 29).unwrap_or('?')
    } else {
        const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        DIGITS[rem] as char
    };
    format!("{prefix}{ch}")
}

// ============================================================================
// Python Single-Quoted Dict List -> JSON Converter (CopyManga Catalog HTML)
// ============================================================================

/// Converts Python-style single-quoted dict literals (`[{'name': 'foo', 'flag': True, 'x': None}]`)
/// into valid JSON so `serde_json` can parse CopyManga's inline `list="..."` attribute cleanly.
pub fn python_dict_list_to_json(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 32);
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;

    while i < chars.len() {
        let ch = chars[i];
        if in_single {
            if ch == '\\' && i + 1 < chars.len() {
                let next = chars[i + 1];
                match next {
                    '\'' => out.push('\''),
                    '"' => out.push_str("\\\""),
                    other => {
                        out.push('\\');
                        out.push(other);
                    }
                }
                i += 2;
                continue;
            }
            if ch == '\'' {
                out.push('"');
                in_single = false;
            } else if ch == '"' {
                out.push_str("\\\"");
            } else {
                out.push(ch);
            }
            i += 1;
        } else if in_double {
            out.push(ch);
            if ch == '\\' && i + 1 < chars.len() {
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if ch == '"' {
                in_double = false;
            }
            i += 1;
        } else if ch == '\'' {
            out.push('"');
            in_single = true;
            i += 1;
        } else if ch == '"' {
            out.push('"');
            in_double = true;
            i += 1;
        } else {
            // Outside quotes: replace Python `True`/`False`/`None` literals
            if ch == 'T'
                && i + 4 <= chars.len()
                && chars[i..i + 4] == ['T', 'r', 'u', 'e']
                && !chars.get(i + 4).is_some_and(|c| c.is_alphanumeric())
            {
                out.push_str("true");
                i += 4;
            } else if ch == 'F'
                && i + 5 <= chars.len()
                && chars[i..i + 5] == ['F', 'a', 'l', 's', 'e']
                && !chars.get(i + 5).is_some_and(|c| c.is_alphanumeric())
            {
                out.push_str("false");
                i += 5;
            } else if ch == 'N'
                && i + 4 <= chars.len()
                && chars[i..i + 4] == ['N', 'o', 'n', 'e']
                && !chars.get(i + 4).is_some_and(|c| c.is_alphanumeric())
            {
                out.push_str("null");
                i += 4;
            } else {
                out.push(ch);
                i += 1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_dict_list_converts_booleans_none_and_escaped_quotes() {
        let src = r#"[{'name': 'It\'s a \"Test\"', 'flag': True, 'done': False, 'extra': None}]"#;
        let json = python_dict_list_to_json(src);
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid json");
        assert_eq!(parsed[0]["name"], "It's a \"Test\"");
        assert_eq!(parsed[0]["flag"], true);
        assert_eq!(parsed[0]["done"], false);
        assert!(parsed[0]["extra"].is_null());
    }

    #[test]
    fn decode_hex_rejects_odd_and_invalid_chars() {
        assert_eq!(decode_hex("4a6f").unwrap(), vec![0x4a, 0x6f]);
        assert!(decode_hex("abc").is_err());
        assert!(decode_hex("zz").is_err());
    }
}
