//! FDS2: fixed KDF parameters, random 128-bit salt, 96-bit nonce, authenticated ciphertext.
//! No OS identity or native-endian fields in this format. Version changes require a new tag.
use super::{FAILURE, Outcome};
use aes_gcm::{
    Aes256Gcm, KeyInit,
    aead::{Aead, Payload},
};
use argon2::{Algorithm, Argon2, Params, Version};
use zeroize::Zeroizing;

pub(super) const HEADER: &[u8; 4] = b"FDS2";
const CONTEXT: &[u8] = b"fdshell/book/FDS2";
pub(super) const WRONG: &str = "主密码错误或数据已损坏。";
pub(crate) struct Key {
    salt: [u8; 16],
    bytes: Zeroizing<[u8; 32]>,
}
impl Key {
    pub fn temporary() -> Outcome<Self> {
        let mut bytes = Zeroizing::new([0; 32]);
        getrandom::fill(&mut *bytes).map_err(|_| FAILURE)?;
        Ok(Self {
            salt: [0; 16],
            bytes,
        })
    }
    // Only the protected key crosses the OS boundary. The context separates
    // vault, audit and index keys even if their wrapped bytes are swapped.
    pub(crate) fn generate(context: &[u8]) -> Outcome<(Self, Vec<u8>)> {
        let key = Self::temporary()?;
        let blob = super::platform::seal(&*key.bytes, Some(context)).ok_or(FAILURE)?;
        let reopened = Self::restore(&blob, context)?;
        if reopened.bytes != key.bytes {
            return Err(FAILURE);
        }
        Ok((key, blob))
    }

    pub(crate) fn restore(blob: &[u8], context: &[u8]) -> Outcome<Self> {
        if !(1..=4096).contains(&blob.len()) {
            return Err(FAILURE);
        }
        let bytes = Zeroizing::new(super::platform::open(blob, Some(context)).ok_or(FAILURE)?);
        let mut key = Self {
            bytes: Zeroizing::new([0; 32]),
            salt: [0; 16],
        };
        if bytes.len() != 32 {
            return Err(FAILURE);
        }
        key.bytes.copy_from_slice(&bytes);
        Ok(key)
    }

    pub(crate) fn search_tag(&self, column: u8, value: i64) -> Outcome<[u8; 16]> {
        use hmac::{Hmac, Mac};
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(&*self.bytes).map_err(|_| FAILURE)?;
        mac.update(&[column]);
        mac.update(&value.to_le_bytes());
        let mut tag = [0; 16];
        tag.copy_from_slice(&mac.finalize().into_bytes()[..16]);
        Ok(tag)
    }

    #[cfg(test)]
    pub fn fresh(password: &str) -> Outcome<Self> {
        if password.trim().chars().count() < 12 || password.len() > 4096 {
            return Err("主密码至少需要 12 个字符。");
        }
        let mut salt = [0; 16];
        getrandom::fill(&mut salt).map_err(|_| FAILURE)?;
        Self::derive(password, salt)
    }
    fn derive(password: &str, salt: [u8; 16]) -> Outcome<Self> {
        if password.is_empty() || password.len() > 4096 {
            return Err(WRONG);
        }
        let mut bytes = Zeroizing::new([0; 32]);
        let params = Params::new(65536, 3, 1, Some(32)).map_err(|_| FAILURE)?;
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(password.as_bytes(), &salt, &mut *bytes)
            .map_err(|_| FAILURE)?;
        Ok(Self { salt, bytes })
    }
    pub fn seal(&self, plain: &[u8], aad: &[u8]) -> Outcome<Vec<u8>> {
        let mut nonce = [0_u8; 12];
        getrandom::fill(&mut nonce).map_err(|_| FAILURE)?;
        let cipher = Aes256Gcm::new_from_slice(&*self.bytes).map_err(|_| FAILURE)?;
        let encrypted = cipher
            .encrypt(&nonce.into(), Payload { msg: plain, aad })
            .map_err(|_| FAILURE)?;
        Ok([nonce.as_slice(), &encrypted].concat())
    }
    pub fn open(&self, blob: &[u8], aad: &[u8]) -> Outcome<Zeroizing<Vec<u8>>> {
        let (nonce, body) = blob.split_first_chunk::<12>().ok_or(WRONG)?;
        let cipher = Aes256Gcm::new_from_slice(&*self.bytes).map_err(|_| FAILURE)?;
        cipher
            .decrypt(&(*nonce).into(), Payload { msg: body, aad })
            .map(Zeroizing::new)
            .map_err(|_| WRONG)
    }
    pub fn encode(&self, plain: &[u8]) -> Outcome<Vec<u8>> {
        let encrypted = self.seal(plain, CONTEXT)?;
        Ok([HEADER.as_slice(), &self.salt, &encrypted].concat())
    }
    pub fn decode(blob: &[u8], password: &str) -> Outcome<(Self, Zeroizing<Vec<u8>>)> {
        let (salt, cipher) = blob
            .strip_prefix(HEADER)
            .and_then(|v| v.split_first_chunk::<16>())
            .ok_or(WRONG)?;
        if cipher.len() < 28 {
            return Err(WRONG);
        }
        let key = Self::derive(password, *salt)?;
        let bytes = key.open(cipher, CONTEXT)?;
        Ok((key, bytes))
    }
}
