//! AES-CBC, AES-CTR, AES-GCM and AES-KW primitives for SubtleCrypto.

use aes::cipher::{
    Array, BlockCipherEncrypt, BlockModeDecrypt, BlockModeEncrypt, KeyInit, KeyIvInit,
    block_padding::Pkcs7,
};
use aes::{Aes128, Aes192, Aes256};
use ghash::{GHash, universal_hash::UniversalHash};
use w3cos_core::Value;

use super::{Kind, buffer_source, dom, optional_unsigned, required_member, type_error};

type OutcomeBytes = Result<Vec<u8>, Value>;

enum AesCipher {
    Aes128(Aes128),
    Aes192(Aes192),
    Aes256(Aes256),
}

impl AesCipher {
    fn new(key: &[u8]) -> Result<Self, Value> {
        match key.len() {
            16 => Aes128::new_from_slice(key)
                .map(Self::Aes128)
                .map_err(|_| dom("OperationError", "Invalid AES-128 key")),
            24 => Aes192::new_from_slice(key)
                .map(Self::Aes192)
                .map_err(|_| dom("OperationError", "Invalid AES-192 key")),
            32 => Aes256::new_from_slice(key)
                .map(Self::Aes256)
                .map_err(|_| dom("OperationError", "Invalid AES-256 key")),
            _ => Err(dom(
                "OperationError",
                "AES key data must be 128, 192 or 256 bits long",
            )),
        }
    }

    fn encrypt_block(&self, block: &mut [u8; 16]) {
        let mut array = Array::from(*block);
        match self {
            Self::Aes128(cipher) => cipher.encrypt_block(&mut array),
            Self::Aes192(cipher) => cipher.encrypt_block(&mut array),
            Self::Aes256(cipher) => cipher.encrypt_block(&mut array),
        }
        block.copy_from_slice(&array);
    }
}

pub(super) fn aes_key_bytes_supported(len: usize) -> Result<(), Value> {
    match len {
        16 | 24 | 32 => Ok(()),
        _ => Err(dom(
            "DataError",
            "AES key data must be 128, 192 or 256 bits long",
        )),
    }
}

pub(super) fn aes_length(dict: &Value, algorithm: &str) -> Result<usize, Value> {
    let length = optional_unsigned(dict, "length")?.ok_or_else(|| {
        type_error(&format!(
            "{algorithm} parameters require the 'length' member"
        ))
    })?;
    match length {
        128 | 192 | 256 => Ok(length as usize / 8),
        _ => Err(dom(
            "OperationError",
            "AES key length must be 128, 192 or 256 bits",
        )),
    }
}

pub(super) fn jwk_aes_alg(kind: Kind, bits: usize) -> Result<&'static str, Value> {
    Ok(match (kind, bits) {
        (Kind::AesGcm, 128) => "A128GCM",
        (Kind::AesGcm, 192) => "A192GCM",
        (Kind::AesGcm, 256) => "A256GCM",
        (Kind::AesCbc, 128) => "A128CBC",
        (Kind::AesCbc, 192) => "A192CBC",
        (Kind::AesCbc, 256) => "A256CBC",
        (Kind::AesCtr, 128) => "A128CTR",
        (Kind::AesCtr, 192) => "A192CTR",
        (Kind::AesCtr, 256) => "A256CTR",
        (Kind::AesKw, 128) => "A128KW",
        (Kind::AesKw, 192) => "A192KW",
        (Kind::AesKw, 256) => "A256KW",
        _ => return Err(dom("DataError", "Unsupported AES JWK alg")),
    })
}

// ── AES-CBC ───────────────────────────────────────────────────────────────

pub(super) struct CbcParams {
    pub iv: Vec<u8>,
}

pub(super) fn cbc_params(algorithm: &Value, operation: &str) -> Result<CbcParams, Value> {
    let (dict, name) = super::algorithm_identifier(algorithm)?;
    if name != "AES-CBC" {
        return Err(super::unsupported_algorithm(&name, operation));
    }
    let iv = buffer_source(&required_member(&dict, "iv", "AES-CBC")?, "iv")?;
    if iv.len() != 16 {
        return Err(dom(
            "OperationError",
            "The AES-CBC iv must be 16 bytes long",
        ));
    }
    Ok(CbcParams { iv })
}

pub(super) fn cbc_encrypt(key: &[u8], iv: &[u8], data: &[u8]) -> OutcomeBytes {
    match key.len() {
        16 => Ok(cbc::Encryptor::<Aes128>::new_from_slices(key, iv)
            .map_err(|_| dom("OperationError", "Invalid AES-CBC key or iv"))?
            .encrypt_padded_vec::<Pkcs7>(data)),
        24 => Ok(cbc::Encryptor::<Aes192>::new_from_slices(key, iv)
            .map_err(|_| dom("OperationError", "Invalid AES-CBC key or iv"))?
            .encrypt_padded_vec::<Pkcs7>(data)),
        32 => Ok(cbc::Encryptor::<Aes256>::new_from_slices(key, iv)
            .map_err(|_| dom("OperationError", "Invalid AES-CBC key or iv"))?
            .encrypt_padded_vec::<Pkcs7>(data)),
        _ => Err(dom("OperationError", "Invalid AES key length")),
    }
}

pub(super) fn cbc_decrypt(key: &[u8], iv: &[u8], data: &[u8]) -> OutcomeBytes {
    let decrypt = |result: Result<Vec<u8>, _>| {
        result.map_err(|_| dom("OperationError", "AES-CBC decryption failed"))
    };
    match key.len() {
        16 => decrypt(
            cbc::Decryptor::<Aes128>::new_from_slices(key, iv)
                .map_err(|_| dom("OperationError", "Invalid AES-CBC key or iv"))?
                .decrypt_padded_vec::<Pkcs7>(data),
        ),
        24 => decrypt(
            cbc::Decryptor::<Aes192>::new_from_slices(key, iv)
                .map_err(|_| dom("OperationError", "Invalid AES-CBC key or iv"))?
                .decrypt_padded_vec::<Pkcs7>(data),
        ),
        32 => decrypt(
            cbc::Decryptor::<Aes256>::new_from_slices(key, iv)
                .map_err(|_| dom("OperationError", "Invalid AES-CBC key or iv"))?
                .decrypt_padded_vec::<Pkcs7>(data),
        ),
        _ => Err(dom("OperationError", "Invalid AES key length")),
    }
}

// ── AES-CTR ───────────────────────────────────────────────────────────────

pub(super) struct CtrParams {
    pub counter: [u8; 16],
    pub length: u32,
}

pub(super) fn ctr_params(algorithm: &Value, operation: &str) -> Result<CtrParams, Value> {
    let (dict, name) = super::algorithm_identifier(algorithm)?;
    if name != "AES-CTR" {
        return Err(super::unsupported_algorithm(&name, operation));
    }
    let counter = buffer_source(&required_member(&dict, "counter", "AES-CTR")?, "counter")?;
    if counter.len() != 16 {
        return Err(dom(
            "OperationError",
            "The AES-CTR counter must be 16 bytes long",
        ));
    }
    let length = optional_unsigned(&dict, "length")?
        .ok_or_else(|| type_error("AES-CTR parameters require the 'length' member"))?;
    if !(1..=128).contains(&length) {
        return Err(dom(
            "OperationError",
            "The AES-CTR length must be between 1 and 128 bits",
        ));
    }
    let mut block = [0u8; 16];
    block.copy_from_slice(&counter);
    Ok(CtrParams {
        counter: block,
        length,
    })
}

fn increment_ctr(block: &mut [u8; 16], length_bits: u32) -> Result<(), Value> {
    let mut value = 0u128;
    for byte in block.iter() {
        value = (value << 8) | *byte as u128;
    }
    let mask = if length_bits == 128 {
        u128::MAX
    } else {
        (1u128 << length_bits) - 1
    };
    let nonce = value & !mask;
    let counter = value & mask;
    if counter == mask {
        return Err(dom("OperationError", "The AES-CTR counter overflowed"));
    }
    let next = nonce | (counter + 1);
    for (index, byte) in block.iter_mut().enumerate() {
        *byte = (next >> (8 * (15 - index))) as u8;
    }
    Ok(())
}

pub(super) fn ctr_crypt(key: &[u8], params: &CtrParams, data: &[u8]) -> OutcomeBytes {
    let cipher = AesCipher::new(key)?;
    let mut counter = params.counter;
    let mut out = data.to_vec();
    let mut offset = 0;
    while offset < out.len() {
        let mut keystream = counter;
        cipher.encrypt_block(&mut keystream);
        let take = (out.len() - offset).min(16);
        for index in 0..take {
            out[offset + index] ^= keystream[index];
        }
        offset += take;
        if offset < out.len() {
            increment_ctr(&mut counter, params.length)?;
        }
    }
    Ok(out)
}

// ── AES-GCM ───────────────────────────────────────────────────────────────

pub(super) struct GcmParams {
    pub iv: Vec<u8>,
    pub aad: Vec<u8>,
    pub tag_len: usize,
}

pub(super) fn gcm_params(algorithm: &Value, operation: &str) -> Result<GcmParams, Value> {
    let (dict, name) = super::algorithm_identifier(algorithm)?;
    if name != "AES-GCM" {
        return Err(super::unsupported_algorithm(&name, operation));
    }
    let iv = buffer_source(&required_member(&dict, "iv", "AES-GCM")?, "iv")?;
    let additional = dict.get_property("additionalData");
    let aad = if additional.is_undefined() {
        Vec::new()
    } else {
        buffer_source(&additional, "additionalData")?
    };
    let tag_bits = match optional_unsigned(&dict, "tagLength")? {
        None => 128,
        Some(bits @ (32 | 64 | 96 | 104 | 112 | 120 | 128)) => bits,
        Some(_) => return Err(dom("OperationError", "Invalid AES-GCM tag length")),
    };
    if iv.is_empty() {
        return Err(dom("OperationError", "The AES-GCM iv must not be empty"));
    }
    Ok(GcmParams {
        iv,
        aad,
        tag_len: tag_bits as usize / 8,
    })
}

fn ghash_padded(h: &[u8; 16], parts: &[&[u8]]) -> [u8; 16] {
    let mut hasher = GHash::new(&ghash::Key::from(*h));
    for part in parts {
        hasher.update_padded(part);
    }
    let tag = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&tag);
    out
}

fn gcm_j0(cipher: &AesCipher, iv: &[u8]) -> [u8; 16] {
    let mut h = [0u8; 16];
    cipher.encrypt_block(&mut h);
    if iv.len() == 12 {
        let mut j0 = [0u8; 16];
        j0[..12].copy_from_slice(iv);
        j0[15] = 1;
        j0
    } else {
        let bit_len = (iv.len() as u64).wrapping_mul(8).to_be_bytes();
        let mut len_block = [0u8; 16];
        len_block[8..].copy_from_slice(&bit_len);
        ghash_padded(&h, &[iv, &len_block])
    }
}

fn gctr(cipher: &AesCipher, mut counter: [u8; 16], data: &[u8]) -> Vec<u8> {
    let mut out = data.to_vec();
    let mut offset = 0;
    while offset < out.len() {
        let mut keystream = counter;
        cipher.encrypt_block(&mut keystream);
        let take = (out.len() - offset).min(16);
        for index in 0..take {
            out[offset + index] ^= keystream[index];
        }
        offset += take;
        if offset < out.len() {
            let _ = increment_ctr(&mut counter, 32);
        }
    }
    out
}

fn gcm_tag(
    cipher: &AesCipher,
    h: &[u8; 16],
    j0: &[u8; 16],
    aad: &[u8],
    ciphertext: &[u8],
) -> [u8; 16] {
    let mut len_block = [0u8; 16];
    len_block[..8].copy_from_slice(&(aad.len() as u64 * 8).to_be_bytes());
    len_block[8..].copy_from_slice(&(ciphertext.len() as u64 * 8).to_be_bytes());
    let s = ghash_padded(h, &[aad, ciphertext, &len_block]);
    let mut t = *j0;
    cipher.encrypt_block(&mut t);
    for (left, right) in t.iter_mut().zip(s) {
        *left ^= right;
    }
    t
}

pub(super) fn gcm_seal(params: &GcmParams, key: &[u8], data: &[u8]) -> OutcomeBytes {
    let cipher = AesCipher::new(key)?;
    let mut h = [0u8; 16];
    cipher.encrypt_block(&mut h);
    let j0 = gcm_j0(&cipher, &params.iv);
    let mut counter = j0;
    increment_ctr(&mut counter, 32)?;
    let ciphertext = gctr(&cipher, counter, data);
    let tag = gcm_tag(&cipher, &h, &j0, &params.aad, &ciphertext);
    let mut out = ciphertext;
    out.extend_from_slice(&tag[..params.tag_len]);
    Ok(out)
}

pub(super) fn gcm_open(params: &GcmParams, key: &[u8], data: &[u8]) -> OutcomeBytes {
    if data.len() < params.tag_len {
        return Err(dom(
            "OperationError",
            "The AES-GCM ciphertext is shorter than its tag",
        ));
    }
    let (ciphertext, tag) = data.split_at(data.len() - params.tag_len);
    let cipher = AesCipher::new(key)?;
    let mut h = [0u8; 16];
    cipher.encrypt_block(&mut h);
    let j0 = gcm_j0(&cipher, &params.iv);
    let expected = gcm_tag(&cipher, &h, &j0, &params.aad, ciphertext);
    if expected[..params.tag_len] != *tag {
        return Err(dom("OperationError", "AES-GCM decryption failed"));
    }
    let mut counter = j0;
    increment_ctr(&mut counter, 32)?;
    Ok(gctr(&cipher, counter, ciphertext))
}

// ── AES-KW (RFC 3394) ─────────────────────────────────────────────────────

const KW_IV: u64 = 0xA6A6_A6A6_A6A6_A6A6;

fn aes_encrypt_block(cipher: &AesCipher, block: &[u8; 16]) -> [u8; 16] {
    let mut out = *block;
    cipher.encrypt_block(&mut out);
    out
}

fn aes_decrypt_block(key: &[u8], block: &[u8; 16]) -> Result<[u8; 16], Value> {
    use aes::cipher::BlockCipherDecrypt;
    let mut array = Array::from(*block);
    match key.len() {
        16 => Aes128::new_from_slice(key)
            .map_err(|_| dom("OperationError", "Invalid AES key"))?
            .decrypt_block(&mut array),
        24 => Aes192::new_from_slice(key)
            .map_err(|_| dom("OperationError", "Invalid AES key"))?
            .decrypt_block(&mut array),
        32 => Aes256::new_from_slice(key)
            .map_err(|_| dom("OperationError", "Invalid AES key"))?
            .decrypt_block(&mut array),
        _ => return Err(dom("OperationError", "Invalid AES key length")),
    }
    Ok(array.into())
}

pub(super) fn kw_wrap(key: &[u8], data: &[u8]) -> OutcomeBytes {
    if !data.len().is_multiple_of(8) {
        return Err(dom(
            "DataError",
            "AES-KW can only wrap data whose length is a multiple of 8 bytes",
        ));
    }
    if data.len() < 16 {
        return Err(dom(
            "OperationError",
            "AES-KW requires at least 16 bytes of key data",
        ));
    }
    let cipher = AesCipher::new(key)?;
    let n = data.len() / 8;
    let mut a = KW_IV;
    let mut r: Vec<u64> = data
        .chunks_exact(8)
        .map(|chunk| u64::from_be_bytes(chunk.try_into().expect("8-byte chunk")))
        .collect();
    for j in 0..6 {
        for i in 0..n {
            let mut block = [0u8; 16];
            block[..8].copy_from_slice(&a.to_be_bytes());
            block[8..].copy_from_slice(&r[i].to_be_bytes());
            let encrypted = aes_encrypt_block(&cipher, &block);
            let t = (n * j + i + 1) as u64;
            a = u64::from_be_bytes(encrypted[..8].try_into().expect("8 bytes")) ^ t;
            r[i] = u64::from_be_bytes(encrypted[8..].try_into().expect("8 bytes"));
        }
    }
    let mut out = Vec::with_capacity(8 + data.len());
    out.extend_from_slice(&a.to_be_bytes());
    for word in r {
        out.extend_from_slice(&word.to_be_bytes());
    }
    Ok(out)
}

pub(super) fn kw_unwrap(key: &[u8], data: &[u8]) -> OutcomeBytes {
    if !data.len().is_multiple_of(8) || data.len() < 24 {
        return Err(dom(
            "DataError",
            "AES-KW wrapped data must be at least 24 bytes and a multiple of 8",
        ));
    }
    let n = data.len() / 8 - 1;
    let mut a = u64::from_be_bytes(data[..8].try_into().expect("8-byte iv"));
    let mut r: Vec<u64> = data[8..]
        .chunks_exact(8)
        .map(|chunk| u64::from_be_bytes(chunk.try_into().expect("8-byte chunk")))
        .collect();
    for j in (0..6).rev() {
        for i in (0..n).rev() {
            let t = (n * j + i + 1) as u64;
            let mut block = [0u8; 16];
            block[..8].copy_from_slice(&(a ^ t).to_be_bytes());
            block[8..].copy_from_slice(&r[i].to_be_bytes());
            let decrypted = aes_decrypt_block(key, &block)?;
            a = u64::from_be_bytes(decrypted[..8].try_into().expect("8 bytes"));
            r[i] = u64::from_be_bytes(decrypted[8..].try_into().expect("8 bytes"));
        }
    }
    if a != KW_IV {
        return Err(dom("OperationError", "AES-KW integrity check failed"));
    }
    let mut out = Vec::with_capacity(n * 8);
    for word in r {
        out.extend_from_slice(&word.to_be_bytes());
    }
    Ok(out)
}

pub(super) fn kw_algorithm(algorithm: &Value, operation: &str) -> Result<(), Value> {
    let (_, name) = super::algorithm_identifier(algorithm)?;
    if name != "AES-KW" {
        return Err(super::unsupported_algorithm(&name, operation));
    }
    Ok(())
}
