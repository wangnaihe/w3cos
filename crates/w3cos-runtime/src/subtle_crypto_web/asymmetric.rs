//! RSA, ECDSA, ECDH, Ed25519 and X25519 for SubtleCrypto.

use rand_core::{CryptoRng, RngCore};
use rsa::traits::{PrivateKeyParts, PublicKeyParts, SignatureScheme};
use rsa::{
    BigUint, Oaep, Pkcs1v15Sign, Pss, RsaPrivateKey, RsaPublicKey,
    pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey},
};
use w3cos_core::Value;

use super::{
    EcCurve, Hash, KeyRecord, KeyType, Kind, algorithm_identifier, base64url_decode,
    base64url_encode, buffer_source, digest_bytes, dom, hash_member, jwk_string, not_supported,
    optional_unsigned, required_member, type_error,
};

pub(super) struct SysRng;

impl RngCore for SysRng {
    fn next_u32(&mut self) -> u32 {
        let mut bytes = [0u8; 4];
        self.fill_bytes(&mut bytes);
        u32::from_le_bytes(bytes)
    }

    fn next_u64(&mut self) -> u64 {
        let mut bytes = [0u8; 8];
        self.fill_bytes(&mut bytes);
        u64::from_le_bytes(bytes)
    }

    fn fill_bytes(&mut self, dest: &mut [u8]) {
        let _ = getrandom::fill(dest);
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core::Error> {
        getrandom::fill(dest).map_err(|_| rand_core::Error::new("getrandom failed"))
    }
}

impl CryptoRng for SysRng {}

fn rng() -> Result<SysRng, Value> {
    let mut probe = [0u8; 1];
    getrandom::fill(&mut probe).map_err(|_| {
        dom(
            "OperationError",
            "The system random generator is unavailable",
        )
    })?;
    Ok(SysRng)
}

fn op_err(message: &str) -> Value {
    dom("OperationError", message)
}

fn data_err(message: &str) -> Value {
    dom("DataError", message)
}

fn pkcs1_sign(hash: Hash) -> Pkcs1v15Sign {
    match hash {
        Hash::Sha1 => Pkcs1v15Sign::new::<sha1::Sha1>(),
        Hash::Sha256 => Pkcs1v15Sign::new::<sha2::Sha256>(),
        Hash::Sha384 => Pkcs1v15Sign::new::<sha2::Sha384>(),
        Hash::Sha512 => Pkcs1v15Sign::new::<sha2::Sha512>(),
    }
}

fn pss_padding(hash: Hash, salt_len: usize) -> Pss {
    match hash {
        Hash::Sha1 => Pss::new_with_salt::<sha1::Sha1>(salt_len),
        Hash::Sha256 => Pss::new_with_salt::<sha2::Sha256>(salt_len),
        Hash::Sha384 => Pss::new_with_salt::<sha2::Sha384>(salt_len),
        Hash::Sha512 => Pss::new_with_salt::<sha2::Sha512>(salt_len),
    }
}

fn oaep_padding(hash: Hash, label: Option<String>) -> Oaep {
    let mut padding = match hash {
        Hash::Sha1 => Oaep::new::<sha1::Sha1>(),
        Hash::Sha256 => Oaep::new::<sha2::Sha256>(),
        Hash::Sha384 => Oaep::new::<sha2::Sha384>(),
        Hash::Sha512 => Oaep::new::<sha2::Sha512>(),
    };
    padding.label = label;
    padding
}

fn parse_rsa_private(der: &[u8]) -> Result<RsaPrivateKey, Value> {
    RsaPrivateKey::from_pkcs8_der(der).map_err(|_| data_err("Invalid RSA PKCS8 key"))
}

fn parse_rsa_public(der: &[u8]) -> Result<RsaPublicKey, Value> {
    RsaPublicKey::from_public_key_der(der).map_err(|_| data_err("Invalid RSA SPKI key"))
}

fn encode_rsa_private(key: &RsaPrivateKey) -> Result<Vec<u8>, Value> {
    key.to_pkcs8_der()
        .map(|doc| doc.as_bytes().to_vec())
        .map_err(|_| op_err("Failed to encode RSA private key"))
}

fn encode_rsa_public(key: &RsaPublicKey) -> Result<Vec<u8>, Value> {
    key.to_public_key_der()
        .map(|doc| doc.to_vec())
        .map_err(|_| op_err("Failed to encode RSA public key"))
}

fn rsa_public_from_record(record: &KeyRecord) -> Result<RsaPublicKey, Value> {
    match record.key_type {
        KeyType::Private => Ok(RsaPublicKey::from(&parse_rsa_private(&record.secret)?)),
        KeyType::Public => parse_rsa_public(&record.secret),
        KeyType::Secret => Err(type_error("Expected an RSA key")),
    }
}

fn rsa_private_from_record(record: &KeyRecord) -> Result<RsaPrivateKey, Value> {
    if record.key_type != KeyType::Private {
        return Err(dom(
            "InvalidAccessError",
            "The key is not an RSA private key",
        ));
    }
    parse_rsa_private(&record.secret)
}

pub(super) fn rsa_public_exponent(record: &KeyRecord) -> Result<Vec<u8>, Value> {
    let public = rsa_public_from_record(record)?;
    Ok(public.e().to_bytes_be())
}

fn parse_public_exponent(dict: &Value) -> Result<BigUint, Value> {
    let bytes = buffer_source(
        &required_member(dict, "publicExponent", "RSA")?,
        "publicExponent",
    )?;
    if bytes.is_empty() {
        return Err(data_err("publicExponent must not be empty"));
    }
    let exp = BigUint::from_bytes_be(&bytes);
    if exp != BigUint::from(3u32) && exp != BigUint::from(65537u32) {
        return Err(not_supported(
            "Only publicExponent values 3 and 65537 are supported",
        ));
    }
    Ok(exp)
}

fn rsa_modulus_length(dict: &Value) -> Result<usize, Value> {
    let length = optional_unsigned(dict, "modulusLength")?
        .ok_or_else(|| type_error("RSA parameters require the 'modulusLength' member"))?;
    if !length.is_multiple_of(8) {
        return Err(op_err("RSA modulusLength must be a multiple of 8"));
    }
    if !(2048..=4096).contains(&length) {
        return Err(not_supported(
            "RSA generateKey supports modulusLength values from 2048 to 4096 bits",
        ));
    }
    Ok(length as usize)
}

pub(super) fn generate_rsa(
    kind: Kind,
    extractable: bool,
    private_usages: Vec<&'static str>,
    public_usages: Vec<&'static str>,
    dict: &Value,
) -> Result<(KeyRecord, KeyRecord), Value> {
    let bits = rsa_modulus_length(dict)?;
    let exp = parse_public_exponent(dict)?;
    let mut rng = rng()?;
    let private = RsaPrivateKey::new_with_exp(&mut rng, bits, &exp)
        .map_err(|_| op_err("RSA key generation failed"))?;
    let public = RsaPublicKey::from(&private);
    let private_record = KeyRecord {
        kind,
        key_type: KeyType::Private,
        secret: encode_rsa_private(&private)?,
        extractable,
        usages: private_usages,
    };
    let public_record = KeyRecord {
        kind,
        key_type: KeyType::Public,
        secret: encode_rsa_public(&public)?,
        extractable: true,
        usages: public_usages,
    };
    Ok((private_record, public_record))
}

pub(super) fn pss_salt_length(algorithm: &Value) -> Result<usize, Value> {
    let (dict, _) = algorithm_identifier(algorithm)?;
    optional_unsigned(&dict, "saltLength")?
        .ok_or_else(|| type_error("RSA-PSS parameters require the 'saltLength' member"))
        .map(|length| length as usize)
}

pub(super) fn oaep_label(algorithm: &Value) -> Result<Option<String>, Value> {
    let (dict, _) = algorithm_identifier(algorithm)?;
    let label = dict.get_property("label");
    if label.is_undefined() {
        return Ok(None);
    }
    let bytes = buffer_source(&label, "label")?;
    // rsa 0.9 hashes `label.as_bytes()`. Web Crypto labels are opaque octets,
    // so keep the original byte sequence even when it is not UTF-8.
    // SAFETY: the String is only hashed as bytes; it is never displayed or
    // interpreted as Unicode.
    Ok(Some(unsafe { String::from_utf8_unchecked(bytes) }))
}

pub(super) fn sign_rsa(
    record: &KeyRecord,
    data: &[u8],
    salt_length: Option<usize>,
) -> Result<Vec<u8>, Value> {
    let hashed = match record.kind {
        Kind::RsaPkcs1 { hash, .. } | Kind::RsaPss { hash, .. } => digest_bytes(hash, data),
        _ => return Err(type_error("Expected an RSA signing key")),
    };
    let private = rsa_private_from_record(record)?;
    match record.kind {
        Kind::RsaPkcs1 { hash, .. } => private
            .sign_with_rng(&mut rng()?, pkcs1_sign(hash), &hashed)
            .map_err(|_| op_err("RSA-PKCS1 signing failed")),
        Kind::RsaPss { hash, .. } => {
            let salt = salt_length
                .ok_or_else(|| type_error("RSA-PSS parameters require the 'saltLength' member"))?;
            private
                .sign_with_rng(&mut rng()?, pss_padding(hash, salt), &hashed)
                .map_err(|_| op_err("RSA-PSS signing failed"))
        }
        _ => Err(type_error("Expected an RSA signing key")),
    }
}

pub(super) fn verify_rsa(
    record: &KeyRecord,
    signature: &[u8],
    data: &[u8],
    salt_length: Option<usize>,
) -> Result<bool, Value> {
    let hashed = match record.kind {
        Kind::RsaPkcs1 { hash, .. } | Kind::RsaPss { hash, .. } => digest_bytes(hash, data),
        _ => return Err(type_error("Expected an RSA verifying key")),
    };
    let public = rsa_public_from_record(record)?;
    let result = match record.kind {
        Kind::RsaPkcs1 { hash, .. } => pkcs1_sign(hash).verify(&public, &hashed, signature),
        Kind::RsaPss { hash, .. } => {
            let salt = salt_length
                .ok_or_else(|| type_error("RSA-PSS parameters require the 'saltLength' member"))?;
            pss_padding(hash, salt).verify(&public, &hashed, signature)
        }
        _ => return Err(type_error("Expected an RSA verifying key")),
    };
    Ok(result.is_ok())
}

pub(super) fn encrypt_oaep(
    record: &KeyRecord,
    data: &[u8],
    label: Option<String>,
) -> Result<Vec<u8>, Value> {
    let Kind::RsaOaep { hash, .. } = record.kind else {
        return Err(type_error("Expected an RSA-OAEP key"));
    };
    let public = rsa_public_from_record(record)?;
    public
        .encrypt(&mut rng()?, oaep_padding(hash, label), data)
        .map_err(|_| op_err("RSA-OAEP encryption failed"))
}

pub(super) fn decrypt_oaep(
    record: &KeyRecord,
    data: &[u8],
    label: Option<String>,
) -> Result<Vec<u8>, Value> {
    let Kind::RsaOaep { hash, .. } = record.kind else {
        return Err(type_error("Expected an RSA-OAEP key"));
    };
    let private = rsa_private_from_record(record)?;
    private
        .decrypt(oaep_padding(hash, label), data)
        .map_err(|_| op_err("RSA-OAEP decryption failed"))
}

pub(super) fn parse_named_curve(dict: &Value) -> Result<EcCurve, Value> {
    let name = required_member(dict, "namedCurve", "EC")?
        .to_js_string()
        .to_ascii_uppercase();
    match name.as_str() {
        "P-256" => Ok(EcCurve::P256),
        "P-384" => Ok(EcCurve::P384),
        "P-521" => Ok(EcCurve::P521),
        _ => Err(not_supported(&format!("Unrecognized namedCurve '{name}'"))),
    }
}

fn field_len(curve: EcCurve) -> usize {
    match curve {
        EcCurve::P256 => 32,
        EcCurve::P384 => 48,
        EcCurve::P521 => 66,
    }
}

fn generate_ec_pair(curve: EcCurve) -> Result<(Vec<u8>, Vec<u8>), Value> {
    let mut rng = rng()?;
    match curve {
        EcCurve::P256 => {
            let secret = p256::SecretKey::random(&mut rng);
            let public = p256::EncodedPoint::from(secret.public_key());
            Ok((secret.to_bytes().to_vec(), public.as_bytes().to_vec()))
        }
        EcCurve::P384 => {
            let secret = p384::SecretKey::random(&mut rng);
            let public = p384::EncodedPoint::from(secret.public_key());
            Ok((secret.to_bytes().to_vec(), public.as_bytes().to_vec()))
        }
        EcCurve::P521 => {
            let secret = p521::SecretKey::random(&mut rng);
            let public = p521::EncodedPoint::from(secret.public_key());
            Ok((secret.to_bytes().to_vec(), public.as_bytes().to_vec()))
        }
    }
}

pub(super) fn generate_ec(
    kind: Kind,
    extractable: bool,
    private_usages: Vec<&'static str>,
    public_usages: Vec<&'static str>,
) -> Result<(KeyRecord, KeyRecord), Value> {
    let curve = match kind {
        Kind::Ecdsa { curve } | Kind::Ecdh { curve } => curve,
        _ => return Err(type_error("Expected an EC algorithm")),
    };
    let (private, public) = generate_ec_pair(curve)?;
    Ok((
        KeyRecord {
            kind,
            key_type: KeyType::Private,
            secret: private,
            extractable,
            usages: private_usages,
        },
        KeyRecord {
            kind,
            key_type: KeyType::Public,
            secret: public,
            extractable: true,
            usages: public_usages,
        },
    ))
}

pub(super) fn generate_ed25519(
    extractable: bool,
    private_usages: Vec<&'static str>,
    public_usages: Vec<&'static str>,
) -> Result<(KeyRecord, KeyRecord), Value> {
    let signing = ed25519_dalek::SigningKey::generate(&mut rng()?);
    Ok((
        KeyRecord {
            kind: Kind::Ed25519,
            key_type: KeyType::Private,
            secret: signing.to_bytes().to_vec(),
            extractable,
            usages: private_usages,
        },
        KeyRecord {
            kind: Kind::Ed25519,
            key_type: KeyType::Public,
            secret: signing.verifying_key().to_bytes().to_vec(),
            extractable: true,
            usages: public_usages,
        },
    ))
}

pub(super) fn generate_x25519(
    extractable: bool,
    private_usages: Vec<&'static str>,
    public_usages: Vec<&'static str>,
) -> Result<(KeyRecord, KeyRecord), Value> {
    let secret = x25519_dalek::StaticSecret::random_from_rng(rng()?);
    let public = x25519_dalek::PublicKey::from(&secret);
    Ok((
        KeyRecord {
            kind: Kind::X25519,
            key_type: KeyType::Private,
            secret: secret.to_bytes().to_vec(),
            extractable,
            usages: private_usages,
        },
        KeyRecord {
            kind: Kind::X25519,
            key_type: KeyType::Public,
            secret: public.to_bytes().to_vec(),
            extractable: true,
            usages: public_usages,
        },
    ))
}

pub(super) fn ecdsa_hash(algorithm: &Value) -> Result<Hash, Value> {
    let (dict, _) = algorithm_identifier(algorithm)?;
    hash_member(&dict, "ECDSA")
}

fn sign_ecdsa_curve(curve: EcCurve, secret: &[u8], digest: &[u8]) -> Result<Vec<u8>, Value> {
    use p256::ecdsa::signature::hazmat::PrehashSigner as _;
    match curve {
        EcCurve::P256 => {
            let key = p256::ecdsa::SigningKey::from_slice(secret)
                .map_err(|_| data_err("Invalid P-256 private key"))?;
            let sig: p256::ecdsa::Signature = key
                .sign_prehash(digest)
                .map_err(|_| op_err("ECDSA sign failed"))?;
            Ok(sig.to_bytes().to_vec())
        }
        EcCurve::P384 => {
            let key = p384::ecdsa::SigningKey::from_slice(secret)
                .map_err(|_| data_err("Invalid P-384 private key"))?;
            let sig: p384::ecdsa::Signature = key
                .sign_prehash(digest)
                .map_err(|_| op_err("ECDSA sign failed"))?;
            Ok(sig.to_bytes().to_vec())
        }
        EcCurve::P521 => {
            use p521::ecdsa::signature::hazmat::RandomizedPrehashSigner;
            let key = p521::ecdsa::SigningKey::from_slice(secret)
                .map_err(|_| data_err("Invalid P-521 private key"))?;
            let sig: p521::ecdsa::Signature = key
                .sign_prehash_with_rng(&mut rng()?, digest)
                .map_err(|_| op_err("ECDSA sign failed"))?;
            Ok(sig.to_bytes().to_vec())
        }
    }
}

fn verify_ecdsa_curve(
    curve: EcCurve,
    public: &[u8],
    digest: &[u8],
    signature: &[u8],
) -> Result<bool, Value> {
    use p256::ecdsa::signature::hazmat::PrehashVerifier as _;
    match curve {
        EcCurve::P256 => {
            let key = p256::ecdsa::VerifyingKey::from_sec1_bytes(public)
                .map_err(|_| data_err("Invalid P-256 public key"))?;
            let Ok(sig) = p256::ecdsa::Signature::from_slice(signature) else {
                return Ok(false);
            };
            Ok(key.verify_prehash(digest, &sig).is_ok())
        }
        EcCurve::P384 => {
            let key = p384::ecdsa::VerifyingKey::from_sec1_bytes(public)
                .map_err(|_| data_err("Invalid P-384 public key"))?;
            let Ok(sig) = p384::ecdsa::Signature::from_slice(signature) else {
                return Ok(false);
            };
            Ok(key.verify_prehash(digest, &sig).is_ok())
        }
        EcCurve::P521 => {
            let key = p521::ecdsa::VerifyingKey::from_sec1_bytes(public)
                .map_err(|_| data_err("Invalid P-521 public key"))?;
            let Ok(sig) = p521::ecdsa::Signature::from_slice(signature) else {
                return Ok(false);
            };
            Ok(key.verify_prehash(digest, &sig).is_ok())
        }
    }
}

fn public_from_private_ec(curve: EcCurve, secret: &[u8]) -> Result<Vec<u8>, Value> {
    match curve {
        EcCurve::P256 => {
            let key = p256::SecretKey::from_slice(secret)
                .map_err(|_| data_err("Invalid P-256 private key"))?;
            Ok(p256::EncodedPoint::from(key.public_key())
                .as_bytes()
                .to_vec())
        }
        EcCurve::P384 => {
            let key = p384::SecretKey::from_slice(secret)
                .map_err(|_| data_err("Invalid P-384 private key"))?;
            Ok(p384::EncodedPoint::from(key.public_key())
                .as_bytes()
                .to_vec())
        }
        EcCurve::P521 => {
            let key = p521::SecretKey::from_slice(secret)
                .map_err(|_| data_err("Invalid P-521 private key"))?;
            Ok(p521::EncodedPoint::from(key.public_key())
                .as_bytes()
                .to_vec())
        }
    }
}

pub(super) fn sign_ecdsa(record: &KeyRecord, hash: Hash, data: &[u8]) -> Result<Vec<u8>, Value> {
    let Kind::Ecdsa { curve } = record.kind else {
        return Err(type_error("Expected an ECDSA key"));
    };
    if record.key_type != KeyType::Private {
        return Err(dom(
            "InvalidAccessError",
            "ECDSA signing requires a private key",
        ));
    }
    sign_ecdsa_curve(curve, &record.secret, &digest_bytes(hash, data))
}

pub(super) fn verify_ecdsa(
    record: &KeyRecord,
    hash: Hash,
    signature: &[u8],
    data: &[u8],
) -> Result<bool, Value> {
    let Kind::Ecdsa { curve } = record.kind else {
        return Err(type_error("Expected an ECDSA key"));
    };
    let public = match record.key_type {
        KeyType::Public => record.secret.clone(),
        KeyType::Private => public_from_private_ec(curve, &record.secret)?,
        KeyType::Secret => return Err(type_error("Expected an ECDSA key")),
    };
    verify_ecdsa_curve(curve, &public, &digest_bytes(hash, data), signature)
}

pub(super) fn sign_ed25519(record: &KeyRecord, data: &[u8]) -> Result<Vec<u8>, Value> {
    use ed25519_dalek::{Signer, SigningKey};
    if record.key_type != KeyType::Private || record.secret.len() != 32 {
        return Err(data_err("Invalid Ed25519 private key"));
    }
    let seed: [u8; 32] = record
        .secret
        .as_slice()
        .try_into()
        .map_err(|_| data_err("Invalid Ed25519 private key"))?;
    let key = SigningKey::from_bytes(&seed);
    Ok(key.sign(data).to_bytes().to_vec())
}

pub(super) fn verify_ed25519(
    record: &KeyRecord,
    signature: &[u8],
    data: &[u8],
) -> Result<bool, Value> {
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    let public = match record.key_type {
        KeyType::Public => record.secret.clone(),
        KeyType::Private => {
            if record.secret.len() != 32 {
                return Err(data_err("Invalid Ed25519 private key"));
            }
            let seed: [u8; 32] = record.secret.as_slice().try_into().unwrap();
            ed25519_dalek::SigningKey::from_bytes(&seed)
                .verifying_key()
                .to_bytes()
                .to_vec()
        }
        KeyType::Secret => return Err(type_error("Expected an Ed25519 key")),
    };
    if public.len() != 32 {
        return Err(data_err("Invalid Ed25519 public key"));
    }
    let bytes: [u8; 32] = public.as_slice().try_into().unwrap();
    let Ok(key) = VerifyingKey::from_bytes(&bytes) else {
        return Ok(false);
    };
    let Ok(sig) = Signature::from_slice(signature) else {
        return Ok(false);
    };
    Ok(key.verify(data, &sig).is_ok())
}

pub(super) fn ecdh_public_key(algorithm: &Value) -> Result<KeyRecord, Value> {
    let (dict, _) = algorithm_identifier(algorithm)?;
    super::key_record(&required_member(&dict, "public", "ECDH")?, "public")
}

fn ecdh_shared(curve: EcCurve, secret: &[u8], public: &[u8]) -> Result<Vec<u8>, Value> {
    match curve {
        EcCurve::P256 => {
            let sk = p256::SecretKey::from_slice(secret)
                .map_err(|_| data_err("Invalid P-256 private key"))?;
            let pk = p256::PublicKey::from_sec1_bytes(public)
                .map_err(|_| data_err("Invalid P-256 public key"))?;
            Ok(
                p256::ecdh::diffie_hellman(sk.to_nonzero_scalar(), pk.as_affine())
                    .raw_secret_bytes()
                    .to_vec(),
            )
        }
        EcCurve::P384 => {
            let sk = p384::SecretKey::from_slice(secret)
                .map_err(|_| data_err("Invalid P-384 private key"))?;
            let pk = p384::PublicKey::from_sec1_bytes(public)
                .map_err(|_| data_err("Invalid P-384 public key"))?;
            Ok(
                p384::ecdh::diffie_hellman(sk.to_nonzero_scalar(), pk.as_affine())
                    .raw_secret_bytes()
                    .to_vec(),
            )
        }
        EcCurve::P521 => {
            let sk = p521::SecretKey::from_slice(secret)
                .map_err(|_| data_err("Invalid P-521 private key"))?;
            let pk = p521::PublicKey::from_sec1_bytes(public)
                .map_err(|_| data_err("Invalid P-521 public key"))?;
            Ok(
                p521::ecdh::diffie_hellman(sk.to_nonzero_scalar(), pk.as_affine())
                    .raw_secret_bytes()
                    .to_vec(),
            )
        }
    }
}

pub(super) fn derive_ecdh(private: &KeyRecord, public: &KeyRecord) -> Result<Vec<u8>, Value> {
    match (private.kind, public.kind) {
        (Kind::Ecdh { curve: left }, Kind::Ecdh { curve: right }) if left == right => {
            if private.key_type != KeyType::Private {
                return Err(dom(
                    "InvalidAccessError",
                    "ECDH derivation requires a private key",
                ));
            }
            let public_bytes = match public.key_type {
                KeyType::Public => public.secret.clone(),
                KeyType::Private => public_from_private_ec(left, &public.secret)?,
                KeyType::Secret => return Err(type_error("Expected an ECDH public key")),
            };
            ecdh_shared(left, &private.secret, &public_bytes)
        }
        (Kind::X25519, Kind::X25519) => {
            if private.key_type != KeyType::Private || private.secret.len() != 32 {
                return Err(data_err("Invalid X25519 private key"));
            }
            if public.secret.len() != 32 {
                return Err(data_err("Invalid X25519 public key"));
            }
            let mut secret_bytes = [0u8; 32];
            let mut public_bytes = [0u8; 32];
            secret_bytes.copy_from_slice(&private.secret);
            public_bytes.copy_from_slice(&public.secret);
            let secret = x25519_dalek::StaticSecret::from(secret_bytes);
            let public_key = match public.key_type {
                KeyType::Public => x25519_dalek::PublicKey::from(public_bytes),
                KeyType::Private => {
                    let their_secret = x25519_dalek::StaticSecret::from(public_bytes);
                    x25519_dalek::PublicKey::from(&their_secret)
                }
                KeyType::Secret => return Err(type_error("Expected an X25519 key")),
            };
            Ok(secret.diffie_hellman(&public_key).to_bytes().to_vec())
        }
        _ => Err(dom(
            "InvalidAccessError",
            "The public key does not match the private key's algorithm",
        )),
    }
}

// ── Raw / SPKI / PKCS8 / JWK ──────────────────────────────────────────────

const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];
const OID_X25519: &[u8] = &[0x2b, 0x65, 0x6e];

fn der_len(len: usize) -> Vec<u8> {
    if len < 0x80 {
        vec![len as u8]
    } else if len < 0x100 {
        vec![0x81, len as u8]
    } else {
        vec![0x82, (len >> 8) as u8, len as u8]
    }
}

fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend(der_len(body.len()));
    out.extend_from_slice(body);
    out
}

fn take_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8]), Value> {
    if input.len() < 2 {
        return Err(data_err("Truncated DER"));
    }
    let tag = input[0];
    let (len, header): (usize, usize) = if input[1] < 0x80 {
        (input[1] as usize, 2)
    } else if input[1] == 0x81 && input.len() >= 3 {
        (input[2] as usize, 3)
    } else if input[1] == 0x82 && input.len() >= 4 {
        (((input[2] as usize) << 8) | input[3] as usize, 4)
    } else {
        return Err(data_err("Unsupported DER length"));
    };
    let end = header
        .checked_add(len)
        .ok_or_else(|| data_err("Invalid DER length"))?;
    if end > input.len() {
        return Err(data_err("Truncated DER value"));
    }
    Ok((tag, &input[header..end], &input[end..]))
}

fn expect_tag<'a>(input: &'a [u8], tag: u8) -> Result<(&'a [u8], &'a [u8]), Value> {
    let (found, body, rest) = take_tlv(input)?;
    if found != tag {
        return Err(data_err("Unexpected DER tag"));
    }
    Ok((body, rest))
}

fn encode_okp_spki(oid: &[u8], public: &[u8]) -> Vec<u8> {
    let alg = der_tlv(0x30, &der_tlv(0x06, oid));
    let mut bit_string = vec![0x00];
    bit_string.extend_from_slice(public);
    let mut body = alg;
    body.extend(der_tlv(0x03, &bit_string));
    der_tlv(0x30, &body)
}

fn encode_okp_pkcs8(oid: &[u8], seed: &[u8]) -> Vec<u8> {
    let mut body = der_tlv(0x02, &[0x00]);
    body.extend(der_tlv(0x30, &der_tlv(0x06, oid)));
    body.extend(der_tlv(0x04, &der_tlv(0x04, seed)));
    der_tlv(0x30, &body)
}

fn decode_okp_spki(der: &[u8], oid: &[u8]) -> Result<Vec<u8>, Value> {
    let (seq, rest) = expect_tag(der, 0x30)?;
    if !rest.is_empty() {
        return Err(data_err("Trailing SPKI data"));
    }
    let (alg, after_alg) = expect_tag(seq, 0x30)?;
    let (found_oid, _) = expect_tag(alg, 0x06)?;
    if found_oid != oid {
        return Err(data_err(
            "SPKI object identifier does not match the algorithm",
        ));
    }
    let (bit_string, _) = expect_tag(after_alg, 0x03)?;
    if bit_string.is_empty() || bit_string[0] != 0 {
        return Err(data_err("Invalid SPKI BIT STRING"));
    }
    Ok(bit_string[1..].to_vec())
}

fn decode_okp_pkcs8(der: &[u8], oid: &[u8]) -> Result<Vec<u8>, Value> {
    let (seq, _) = expect_tag(der, 0x30)?;
    let (_, after_version) = expect_tag(seq, 0x02)?;
    let (alg, after_alg) = expect_tag(after_version, 0x30)?;
    let (found_oid, _) = expect_tag(alg, 0x06)?;
    if found_oid != oid {
        return Err(data_err(
            "PKCS8 object identifier does not match the algorithm",
        ));
    }
    let (octet, _) = expect_tag(after_alg, 0x04)?;
    if let Ok((inner, _)) = expect_tag(octet, 0x04) {
        Ok(inner.to_vec())
    } else {
        Ok(octet.to_vec())
    }
}

fn encode_ec_spki(curve: EcCurve, public: &[u8]) -> Result<Vec<u8>, Value> {
    match curve {
        EcCurve::P256 => p256::PublicKey::from_sec1_bytes(public)
            .map_err(|_| data_err("Invalid P-256 public key"))?
            .to_public_key_der()
            .map(|doc| doc.to_vec())
            .map_err(|_| op_err("Failed to encode SPKI")),
        EcCurve::P384 => p384::PublicKey::from_sec1_bytes(public)
            .map_err(|_| data_err("Invalid P-384 public key"))?
            .to_public_key_der()
            .map(|doc| doc.to_vec())
            .map_err(|_| op_err("Failed to encode SPKI")),
        EcCurve::P521 => p521::PublicKey::from_sec1_bytes(public)
            .map_err(|_| data_err("Invalid P-521 public key"))?
            .to_public_key_der()
            .map(|doc| doc.to_vec())
            .map_err(|_| op_err("Failed to encode SPKI")),
    }
}

fn encode_ec_pkcs8(curve: EcCurve, secret: &[u8]) -> Result<Vec<u8>, Value> {
    match curve {
        EcCurve::P256 => p256::SecretKey::from_slice(secret)
            .map_err(|_| data_err("Invalid P-256 private key"))?
            .to_pkcs8_der()
            .map(|doc| doc.as_bytes().to_vec())
            .map_err(|_| op_err("Failed to encode PKCS8")),
        EcCurve::P384 => p384::SecretKey::from_slice(secret)
            .map_err(|_| data_err("Invalid P-384 private key"))?
            .to_pkcs8_der()
            .map(|doc| doc.as_bytes().to_vec())
            .map_err(|_| op_err("Failed to encode PKCS8")),
        EcCurve::P521 => p521::SecretKey::from_slice(secret)
            .map_err(|_| data_err("Invalid P-521 private key"))?
            .to_pkcs8_der()
            .map(|doc| doc.as_bytes().to_vec())
            .map_err(|_| op_err("Failed to encode PKCS8")),
    }
}

fn decode_ec_spki(curve: EcCurve, der: &[u8]) -> Result<Vec<u8>, Value> {
    match curve {
        EcCurve::P256 => p256::PublicKey::from_public_key_der(der)
            .map(|key| p256::EncodedPoint::from(key).as_bytes().to_vec())
            .map_err(|_| data_err("Invalid P-256 SPKI key")),
        EcCurve::P384 => p384::PublicKey::from_public_key_der(der)
            .map(|key| p384::EncodedPoint::from(key).as_bytes().to_vec())
            .map_err(|_| data_err("Invalid P-384 SPKI key")),
        EcCurve::P521 => p521::PublicKey::from_public_key_der(der)
            .map(|key| p521::EncodedPoint::from(key).as_bytes().to_vec())
            .map_err(|_| data_err("Invalid P-521 SPKI key")),
    }
}

fn decode_ec_pkcs8(curve: EcCurve, der: &[u8]) -> Result<Vec<u8>, Value> {
    match curve {
        EcCurve::P256 => p256::SecretKey::from_pkcs8_der(der)
            .map(|key| key.to_bytes().to_vec())
            .map_err(|_| data_err("Invalid P-256 PKCS8 key")),
        EcCurve::P384 => p384::SecretKey::from_pkcs8_der(der)
            .map(|key| key.to_bytes().to_vec())
            .map_err(|_| data_err("Invalid P-384 PKCS8 key")),
        EcCurve::P521 => p521::SecretKey::from_pkcs8_der(der)
            .map(|key| key.to_bytes().to_vec())
            .map_err(|_| data_err("Invalid P-521 PKCS8 key")),
    }
}

pub(super) fn import_raw(kind: Kind, data: &[u8]) -> Result<(KeyType, Vec<u8>), Value> {
    match kind {
        Kind::Ecdsa { curve } | Kind::Ecdh { curve } => {
            if data.len() == 1 + 2 * field_len(curve) && data.first() == Some(&0x04) {
                let _ = match curve {
                    EcCurve::P256 => p256::PublicKey::from_sec1_bytes(data)
                        .map(|_| ())
                        .map_err(|_| data_err("Invalid EC public key"))?,
                    EcCurve::P384 => p384::PublicKey::from_sec1_bytes(data)
                        .map(|_| ())
                        .map_err(|_| data_err("Invalid EC public key"))?,
                    EcCurve::P521 => p521::PublicKey::from_sec1_bytes(data)
                        .map(|_| ())
                        .map_err(|_| data_err("Invalid EC public key"))?,
                };
                Ok((KeyType::Public, data.to_vec()))
            } else {
                Err(data_err("EC raw keys must be uncompressed public points"))
            }
        }
        Kind::Ed25519 | Kind::X25519 => {
            if data.len() != 32 {
                return Err(data_err("OKP raw keys must be 32 bytes"));
            }
            Ok((KeyType::Public, data.to_vec()))
        }
        _ => Err(not_supported(
            "Raw import is not supported for this algorithm",
        )),
    }
}

pub(super) fn import_spki(kind: Kind, data: &[u8]) -> Result<(KeyType, Vec<u8>), Value> {
    match kind {
        Kind::RsaPkcs1 { .. } | Kind::RsaPss { .. } | Kind::RsaOaep { .. } => {
            let public = parse_rsa_public(data)?;
            Ok((KeyType::Public, encode_rsa_public(&public)?))
        }
        Kind::Ecdsa { curve } | Kind::Ecdh { curve } => {
            Ok((KeyType::Public, decode_ec_spki(curve, data)?))
        }
        Kind::Ed25519 => Ok((KeyType::Public, decode_okp_spki(data, OID_ED25519)?)),
        Kind::X25519 => Ok((KeyType::Public, decode_okp_spki(data, OID_X25519)?)),
        _ => Err(not_supported(
            "SPKI import is not supported for this algorithm",
        )),
    }
}

pub(super) fn import_pkcs8(kind: Kind, data: &[u8]) -> Result<(KeyType, Vec<u8>), Value> {
    match kind {
        Kind::RsaPkcs1 { .. } | Kind::RsaPss { .. } | Kind::RsaOaep { .. } => {
            let private = parse_rsa_private(data)?;
            Ok((KeyType::Private, encode_rsa_private(&private)?))
        }
        Kind::Ecdsa { curve } | Kind::Ecdh { curve } => {
            Ok((KeyType::Private, decode_ec_pkcs8(curve, data)?))
        }
        Kind::Ed25519 => {
            let seed = decode_okp_pkcs8(data, OID_ED25519)?;
            if seed.len() != 32 {
                return Err(data_err("Ed25519 PKCS8 seed must be 32 bytes"));
            }
            Ok((KeyType::Private, seed))
        }
        Kind::X25519 => {
            let seed = decode_okp_pkcs8(data, OID_X25519)?;
            if seed.len() != 32 {
                return Err(data_err("X25519 PKCS8 seed must be 32 bytes"));
            }
            Ok((KeyType::Private, seed))
        }
        _ => Err(not_supported(
            "PKCS8 import is not supported for this algorithm",
        )),
    }
}

fn b64url_uint(bytes: &[u8]) -> String {
    let mut start = 0;
    while start + 1 < bytes.len() && bytes[start] == 0 {
        start += 1;
    }
    base64url_encode(&bytes[start..])
}

fn decode_b64url_uint(text: &str) -> Result<BigUint, Value> {
    let bytes = base64url_decode(text).ok_or_else(|| data_err("Malformed JWK integer"))?;
    Ok(BigUint::from_bytes_be(&bytes))
}

fn decode_b64url_fixed(text: &str, len: usize) -> Result<Vec<u8>, Value> {
    let mut bytes = base64url_decode(text).ok_or_else(|| data_err("Malformed JWK field"))?;
    if bytes.len() > len {
        return Err(data_err("JWK coordinate is too long"));
    }
    if bytes.len() < len {
        let mut padded = vec![0u8; len - bytes.len()];
        padded.extend(bytes);
        bytes = padded;
    }
    Ok(bytes)
}

pub(super) fn import_jwk(
    kind: Kind,
    jwk: &Value,
    extractable: bool,
    usages: &[&'static str],
) -> Result<(KeyType, Vec<u8>), Value> {
    if !jwk.is_object() || w3cos_core::binary::bytes_of(jwk).is_some() {
        return Err(type_error("JWK key data must be a JsonWebKey dictionary"));
    }
    if let Some(ext) = {
        let value = jwk.get_property("ext");
        if value.is_undefined() {
            None
        } else {
            Some(value.to_bool())
        }
    } && !ext
        && extractable
    {
        return Err(data_err(
            "A JWK with ext=false cannot be imported as extractable",
        ));
    }
    let key_ops = jwk.get_property("key_ops");
    if !key_ops.is_undefined() {
        let ops = super::parse_usages(&key_ops)?;
        if usages.iter().any(|usage| !ops.contains(usage)) {
            return Err(data_err(
                "The requested usages are not allowed by the JWK 'key_ops' member",
            ));
        }
    }
    match kind {
        Kind::RsaPkcs1 { .. } | Kind::RsaPss { .. } | Kind::RsaOaep { .. } => {
            if jwk_string(jwk, "kty").as_deref() != Some("RSA") {
                return Err(data_err("The JWK 'kty' member must be \"RSA\""));
            }
            let n = decode_b64url_uint(&jwk_string(jwk, "n").ok_or_else(|| data_err("JWK n"))?)?;
            let e = decode_b64url_uint(&jwk_string(jwk, "e").ok_or_else(|| data_err("JWK e"))?)?;
            if let Some(d) = jwk_string(jwk, "d") {
                let d = decode_b64url_uint(&d)?;
                let mut primes = Vec::new();
                if let Some(p) = jwk_string(jwk, "p") {
                    primes.push(decode_b64url_uint(&p)?);
                }
                if let Some(q) = jwk_string(jwk, "q") {
                    primes.push(decode_b64url_uint(&q)?);
                }
                let private = RsaPrivateKey::from_components(n, e, d, primes)
                    .map_err(|_| data_err("Invalid RSA JWK"))?;
                Ok((KeyType::Private, encode_rsa_private(&private)?))
            } else {
                let public =
                    RsaPublicKey::new(n, e).map_err(|_| data_err("Invalid RSA public JWK"))?;
                Ok((KeyType::Public, encode_rsa_public(&public)?))
            }
        }
        Kind::Ecdsa { curve } | Kind::Ecdh { curve } => {
            if jwk_string(jwk, "kty").as_deref() != Some("EC") {
                return Err(data_err("The JWK 'kty' member must be \"EC\""));
            }
            let crv = jwk_string(jwk, "crv").ok_or_else(|| data_err("JWK crv"))?;
            if crv != curve.name() {
                return Err(data_err("The JWK 'crv' member does not match namedCurve"));
            }
            let len = field_len(curve);
            let x =
                decode_b64url_fixed(&jwk_string(jwk, "x").ok_or_else(|| data_err("JWK x"))?, len)?;
            let y =
                decode_b64url_fixed(&jwk_string(jwk, "y").ok_or_else(|| data_err("JWK y"))?, len)?;
            let mut sec1 = Vec::with_capacity(1 + 2 * len);
            sec1.push(0x04);
            sec1.extend_from_slice(&x);
            sec1.extend_from_slice(&y);
            if let Some(d) = jwk_string(jwk, "d") {
                Ok((KeyType::Private, decode_b64url_fixed(&d, len)?))
            } else {
                Ok((KeyType::Public, sec1))
            }
        }
        Kind::Ed25519 | Kind::X25519 => {
            if jwk_string(jwk, "kty").as_deref() != Some("OKP") {
                return Err(data_err("The JWK 'kty' member must be \"OKP\""));
            }
            let expected = if matches!(kind, Kind::Ed25519) {
                "Ed25519"
            } else {
                "X25519"
            };
            if jwk_string(jwk, "crv").as_deref() != Some(expected) {
                return Err(data_err(
                    "The JWK 'crv' member does not match the algorithm",
                ));
            }
            if let Some(d) = jwk_string(jwk, "d") {
                Ok((KeyType::Private, decode_b64url_fixed(&d, 32)?))
            } else {
                let x = jwk_string(jwk, "x").ok_or_else(|| data_err("JWK x"))?;
                Ok((KeyType::Public, decode_b64url_fixed(&x, 32)?))
            }
        }
        _ => Err(not_supported(
            "JWK import is not supported for this algorithm",
        )),
    }
}

pub(super) fn export_raw(record: &KeyRecord) -> Result<Vec<u8>, Value> {
    match (record.kind, record.key_type) {
        (Kind::Ecdsa { curve: _ } | Kind::Ecdh { curve: _ }, KeyType::Public) => {
            Ok(record.secret.clone())
        }
        (Kind::Ecdsa { curve } | Kind::Ecdh { curve }, KeyType::Private) => {
            public_from_private_ec(curve, &record.secret)
        }
        (Kind::Ed25519 | Kind::X25519, KeyType::Public) => Ok(record.secret.clone()),
        (Kind::Ed25519, KeyType::Private) => {
            let seed: [u8; 32] = record
                .secret
                .as_slice()
                .try_into()
                .map_err(|_| data_err("Invalid Ed25519 key"))?;
            Ok(ed25519_dalek::SigningKey::from_bytes(&seed)
                .verifying_key()
                .to_bytes()
                .to_vec())
        }
        (Kind::X25519, KeyType::Private) => {
            let bytes: [u8; 32] = record
                .secret
                .as_slice()
                .try_into()
                .map_err(|_| data_err("Invalid X25519 key"))?;
            Ok(
                x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(bytes))
                    .to_bytes()
                    .to_vec(),
            )
        }
        _ => Err(not_supported("Raw export is not supported for this key")),
    }
}

pub(super) fn export_spki(record: &KeyRecord) -> Result<Vec<u8>, Value> {
    if record.key_type == KeyType::Private
        && matches!(
            record.kind,
            Kind::RsaPkcs1 { .. }
                | Kind::RsaPss { .. }
                | Kind::RsaOaep { .. }
                | Kind::Ecdsa { .. }
                | Kind::Ecdh { .. }
                | Kind::Ed25519
                | Kind::X25519
        )
    {
        let public = match record.kind {
            Kind::RsaPkcs1 { .. } | Kind::RsaPss { .. } | Kind::RsaOaep { .. } => {
                encode_rsa_public(&RsaPublicKey::from(&parse_rsa_private(&record.secret)?))?
            }
            Kind::Ecdsa { curve } | Kind::Ecdh { curve } => {
                encode_ec_spki(curve, &public_from_private_ec(curve, &record.secret)?)?
            }
            Kind::Ed25519 => {
                let raw = export_raw(record)?;
                encode_okp_spki(OID_ED25519, &raw)
            }
            Kind::X25519 => {
                let raw = export_raw(record)?;
                encode_okp_spki(OID_X25519, &raw)
            }
            _ => unreachable!(),
        };
        return Ok(public);
    }
    match record.kind {
        Kind::RsaPkcs1 { .. } | Kind::RsaPss { .. } | Kind::RsaOaep { .. } => {
            Ok(record.secret.clone())
        }
        Kind::Ecdsa { curve } | Kind::Ecdh { curve } => encode_ec_spki(curve, &record.secret),
        Kind::Ed25519 => Ok(encode_okp_spki(OID_ED25519, &record.secret)),
        Kind::X25519 => Ok(encode_okp_spki(OID_X25519, &record.secret)),
        _ => Err(not_supported("SPKI export is not supported for this key")),
    }
}

pub(super) fn export_pkcs8(record: &KeyRecord) -> Result<Vec<u8>, Value> {
    if record.key_type != KeyType::Private {
        return Err(dom(
            "InvalidAccessError",
            "PKCS8 export requires a private key",
        ));
    }
    match record.kind {
        Kind::RsaPkcs1 { .. } | Kind::RsaPss { .. } | Kind::RsaOaep { .. } => {
            Ok(record.secret.clone())
        }
        Kind::Ecdsa { curve } | Kind::Ecdh { curve } => encode_ec_pkcs8(curve, &record.secret),
        Kind::Ed25519 => Ok(encode_okp_pkcs8(OID_ED25519, &record.secret)),
        Kind::X25519 => Ok(encode_okp_pkcs8(OID_X25519, &record.secret)),
        _ => Err(not_supported("PKCS8 export is not supported for this key")),
    }
}

fn jwk_use(kind: Kind) -> &'static str {
    match kind {
        Kind::RsaOaep { .. } | Kind::Ecdh { .. } | Kind::X25519 => "enc",
        _ => "sig",
    }
}

pub(super) fn export_jwk(record: &KeyRecord) -> Result<Value, Value> {
    let mut props = std::collections::HashMap::new();
    props.insert("ext".to_string(), Value::Bool(record.extractable));
    props.insert(
        "key_ops".to_string(),
        Value::array(
            record
                .usages
                .iter()
                .map(|usage| Value::string(usage))
                .collect(),
        ),
    );
    props.insert("use".to_string(), Value::string(jwk_use(record.kind)));
    match record.kind {
        Kind::RsaPkcs1 { hash, .. } | Kind::RsaPss { hash, .. } | Kind::RsaOaep { hash, .. } => {
            props.insert("kty".to_string(), Value::string("RSA"));
            let alg = match record.kind {
                Kind::RsaPkcs1 { .. } => match hash {
                    Hash::Sha1 => "RS1",
                    Hash::Sha256 => "RS256",
                    Hash::Sha384 => "RS384",
                    Hash::Sha512 => "RS512",
                },
                Kind::RsaPss { .. } => match hash {
                    Hash::Sha1 => "PS1",
                    Hash::Sha256 => "PS256",
                    Hash::Sha384 => "PS384",
                    Hash::Sha512 => "PS512",
                },
                Kind::RsaOaep { .. } => match hash {
                    Hash::Sha1 => "RSA-OAEP",
                    Hash::Sha256 => "RSA-OAEP-256",
                    Hash::Sha384 => "RSA-OAEP-384",
                    Hash::Sha512 => "RSA-OAEP-512",
                },
                _ => unreachable!(),
            };
            props.insert("alg".to_string(), Value::string(alg));
            let public = rsa_public_from_record(record)?;
            props.insert(
                "n".to_string(),
                Value::string(&b64url_uint(&public.n().to_bytes_be())),
            );
            props.insert(
                "e".to_string(),
                Value::string(&b64url_uint(&public.e().to_bytes_be())),
            );
            if record.key_type == KeyType::Private {
                let private = parse_rsa_private(&record.secret)?;
                props.insert(
                    "d".to_string(),
                    Value::string(&b64url_uint(&private.d().to_bytes_be())),
                );
                let primes = private.primes();
                if primes.len() >= 2 {
                    props.insert(
                        "p".to_string(),
                        Value::string(&b64url_uint(&primes[0].to_bytes_be())),
                    );
                    props.insert(
                        "q".to_string(),
                        Value::string(&b64url_uint(&primes[1].to_bytes_be())),
                    );
                }
                if let Some(dp) = private.dp() {
                    props.insert(
                        "dp".to_string(),
                        Value::string(&b64url_uint(&dp.to_bytes_be())),
                    );
                }
                if let Some(dq) = private.dq() {
                    props.insert(
                        "dq".to_string(),
                        Value::string(&b64url_uint(&dq.to_bytes_be())),
                    );
                }
            }
        }
        Kind::Ecdsa { curve } | Kind::Ecdh { curve } => {
            props.insert("kty".to_string(), Value::string("EC"));
            props.insert("crv".to_string(), Value::string(curve.name()));
            let public = match record.key_type {
                KeyType::Public => record.secret.clone(),
                KeyType::Private => public_from_private_ec(curve, &record.secret)?,
                KeyType::Secret => return Err(type_error("Expected an EC key")),
            };
            let len = field_len(curve);
            if public.len() != 1 + 2 * len || public[0] != 0x04 {
                return Err(data_err("Invalid uncompressed EC point"));
            }
            props.insert(
                "x".to_string(),
                Value::string(&base64url_encode(&public[1..1 + len])),
            );
            props.insert(
                "y".to_string(),
                Value::string(&base64url_encode(&public[1 + len..])),
            );
            if record.key_type == KeyType::Private {
                props.insert(
                    "d".to_string(),
                    Value::string(&base64url_encode(&record.secret)),
                );
            }
            if let Kind::Ecdsa { .. } = record.kind {
                props.insert(
                    "alg".to_string(),
                    Value::string(match curve {
                        EcCurve::P256 => "ES256",
                        EcCurve::P384 => "ES384",
                        EcCurve::P521 => "ES512",
                    }),
                );
            }
        }
        Kind::Ed25519 | Kind::X25519 => {
            props.insert("kty".to_string(), Value::string("OKP"));
            let crv = if matches!(record.kind, Kind::Ed25519) {
                "Ed25519"
            } else {
                "X25519"
            };
            props.insert("crv".to_string(), Value::string(crv));
            let public = export_raw(record)?;
            props.insert("x".to_string(), Value::string(&base64url_encode(&public)));
            if record.key_type == KeyType::Private {
                props.insert(
                    "d".to_string(),
                    Value::string(&base64url_encode(&record.secret)),
                );
            }
            if matches!(record.kind, Kind::Ed25519) {
                props.insert("alg".to_string(), Value::string("EdDSA"));
            }
        }
        _ => {
            return Err(not_supported("JWK export is not supported for this key"));
        }
    }
    Ok(Value::object(props))
}

pub(super) fn export_jwk_json(record: &KeyRecord) -> Result<String, Value> {
    Ok(w3cos_core::json::stringify(vec![export_jwk(record)?]).to_js_string())
}

pub(super) fn rsa_refresh_kind(
    kind: Kind,
    secret: &[u8],
    key_type: KeyType,
) -> Result<Kind, Value> {
    let bits = match kind {
        Kind::RsaPkcs1 { .. } | Kind::RsaPss { .. } | Kind::RsaOaep { .. } => {
            let public = match key_type {
                KeyType::Private => RsaPublicKey::from(&parse_rsa_private(secret)?),
                KeyType::Public => parse_rsa_public(secret)?,
                KeyType::Secret => return Ok(kind),
            };
            public.n().bits() as u32
        }
        _ => return Ok(kind),
    };
    Ok(match kind {
        Kind::RsaPkcs1 { hash, .. } => Kind::RsaPkcs1 {
            hash,
            modulus_bits: bits,
        },
        Kind::RsaPss { hash, .. } => Kind::RsaPss {
            hash,
            modulus_bits: bits,
        },
        Kind::RsaOaep { hash, .. } => Kind::RsaOaep {
            hash,
            modulus_bits: bits,
        },
        other => other,
    })
}
