//! PIN/UV auth protocols one and two (CTAP 2.1, section 6.5): the PIN goes to the key
//! encrypted, and the key gives back a token that signs one request.

use aes::Aes256;
use cbc::cipher::{BlockModeDecrypt, BlockModeEncrypt, KeyIvInit, block_padding::NoPadding};
use ciborium::Value;
use hmac::{Hmac, KeyInit, Mac};
use p256::elliptic_curve::Generate;
use p256::{PublicKey, Sec1Point, ecdh::EphemeralSecret};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::{Error, get};

const IV: usize = 16;

/// Keys shared with the key for one exchange.
pub struct Shared {
    /// 1 or 2.
    pub protocol: u8,
    /// Our public key, as the key wants it (COSE).
    pub public: Value,
    pub(super) aes: Zeroizing<[u8; 32]>,
}

impl Shared {
    /// With the key's public key `theirs` (COSE).
    pub fn new(protocol: u8, theirs: &Value) -> Result<Shared, Error> {
        let secret = EphemeralSecret::generate();
        let z = secret.diffie_hellman(&public_key(theirs)?);
        Ok(Shared {
            public: cose(&secret.public_key())?,
            ..Shared::from_secret(protocol, z.raw_secret_bytes())?
        })
    }

    pub(super) fn from_secret(protocol: u8, z: &[u8]) -> Result<Shared, Error> {
        let mut aes = Zeroizing::new([0u8; 32]);
        match protocol {
            1 => aes.copy_from_slice(&Sha256::digest(z)),
            2 => hkdf::Hkdf::<Sha256>::new(Some(&[0u8; 32]), z)
                .expand(b"CTAP2 AES key", &mut aes[..])
                .map_err(|_| Error::Protocol("key derivation"))?,
            _ => return Err(Error::Protocol("unknown PIN protocol")),
        }
        Ok(Shared {
            protocol,
            public: Value::Null,
            aes,
        })
    }

    /// `data`: whole 16-byte blocks.
    pub fn encrypt(&self, data: &[u8]) -> Result<Vec<u8>, Error> {
        let mut iv = [0u8; IV];
        if self.protocol == 2 {
            getrandom::fill(&mut iv).map_err(|e| Error::Io(e.to_string()))?;
        }
        let mut out = data.to_vec();
        cbc::Encryptor::<Aes256>::new(&(*self.aes).into(), &iv.into())
            .encrypt_padded::<NoPadding>(&mut out, data.len())
            .map_err(|_| Error::Protocol("encryption"))?;
        if self.protocol == 2 {
            out.splice(0..0, iv);
        }
        Ok(out)
    }

    pub fn decrypt(&self, data: &[u8]) -> Result<Zeroizing<Vec<u8>>, Error> {
        let bad = Error::Protocol("bad encrypted answer");
        let (iv, data) = match self.protocol {
            2 => data.split_first_chunk::<IV>().ok_or(bad.clone())?,
            _ => (&[0u8; IV], data),
        };
        let mut out = Zeroizing::new(data.to_vec());
        let len = cbc::Decryptor::<Aes256>::new(&(*self.aes).into(), &(*iv).into())
            .decrypt_padded::<NoPadding>(&mut out)
            .map_err(|_| bad)?
            .len();
        out.truncate(len);
        Ok(out)
    }
}

/// `pinUvAuthParam`: proves that `data` comes from who has the token.
pub fn sign(protocol: u8, key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("HMAC takes any key");
    mac.update(data);
    let mut out = mac.finalize().into_bytes().to_vec();
    if protocol == 1 {
        out.truncate(16);
    }
    out
}

/// The first 16 bytes of the PIN's SHA-256.
pub fn hash(pin: &str) -> Zeroizing<[u8; 16]> {
    let full = Zeroizing::new(<[u8; 32]>::from(Sha256::digest(pin.as_bytes())));
    let mut out = Zeroizing::new([0u8; 16]);
    out.copy_from_slice(&full[..16]);
    out
}

pub(super) fn public_key(cose: &Value) -> Result<PublicKey, Error> {
    let side = |k: i8| -> Option<[u8; 32]> { get(cose, k)?.as_bytes()?.as_slice().try_into().ok() };
    side(-2)
        .zip(side(-3))
        .map(|(x, y)| Sec1Point::from_affine_coordinates(&x.into(), &y.into(), false))
        // Refuses a point off the curve.
        .and_then(|p| PublicKey::from_sec1_bytes(p.as_bytes()).ok())
        .ok_or(Error::Protocol("bad public key"))
}

pub(super) fn cose(key: &PublicKey) -> Result<Value, Error> {
    let point = Sec1Point::from(key);
    let (Some(x), Some(y)) = (point.x(), point.y()) else {
        return Err(Error::Protocol("own public key"));
    };
    let n = |n: i8| Value::from(n);
    Ok(Value::Map(vec![
        (n(1), n(2)),   // EC2
        (n(3), n(-25)), // ECDH-ES+HKDF-256
        (n(-1), n(1)),  // P-256
        (n(-2), Value::Bytes(x.to_vec())),
        (n(-3), Value::Bytes(y.to_vec())),
    ]))
}
