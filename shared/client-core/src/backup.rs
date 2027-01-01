//! Identity backups: a JSON file with the secret key, optionally encrypted
//! with a password (Argon2id + ChaCha20-Poly1305).

use anyhow::anyhow;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use serde::{Deserialize, Serialize};

use crate::Identity;

const FORMAT: &str = "voicechat-identity";

#[derive(Serialize, Deserialize)]
struct Backup {
    format: String,
    version: u32,
    name: String,
    /// Public key, to recognise the identity before decrypting.
    uid: String,
    counter: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    secret: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    encrypted: Option<Encrypted>,
}

#[derive(Serialize, Deserialize)]
struct Encrypted {
    salt: String,
    nonce: String,
    ciphertext: String,
}

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("Die Datei ist mit einem Passwort geschützt")]
    PasswordNeeded,
    #[error("Falsches Passwort")]
    WrongPassword,
    #[error("Keine gültige Identitätsdatei: {0}")]
    Invalid(String),
}

/// Argon2id with enough memory to make guessing passwords slow.
fn derive_key(password: &str, salt: &[u8]) -> anyhow::Result<[u8; 32]> {
    let params = argon2::Params::new(64 * 1024, 3, 1, Some(32)).map_err(|e| anyhow!("{e}"))?;
    let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut key = [0u8; 32];
    argon
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|e| anyhow!("{e}"))?;
    Ok(key)
}

/// The backup file's content. With a password, the secret is encrypted.
pub fn export_identity(identity: &Identity, name: &str, password: Option<&str>) -> anyhow::Result<String> {
    let secret = identity.secret();
    let (secret, encrypted) = match password.filter(|p| !p.is_empty()) {
        None => (Some(hex::encode(secret)), None),
        Some(password) => {
            let salt: [u8; 16] = rand::random();
            let nonce: [u8; 12] = rand::random();
            let key = derive_key(password, &salt)?;
            let cipher = ChaCha20Poly1305::new(Key::from_slice(&key));
            let ciphertext = cipher
                .encrypt(Nonce::from_slice(&nonce), secret.as_slice())
                .map_err(|_| anyhow!("Verschlüsseln fehlgeschlagen"))?;
            (
                None,
                Some(Encrypted {
                    salt: hex::encode(salt),
                    nonce: hex::encode(nonce),
                    ciphertext: hex::encode(ciphertext),
                }),
            )
        }
    };
    let backup = Backup {
        format: FORMAT.into(),
        version: 1,
        name: name.into(),
        uid: identity.uid(),
        counter: identity.counter(),
        secret,
        encrypted,
    };
    Ok(serde_json::to_string_pretty(&backup)?)
}

/// Reads a backup: the identity and the name it was saved under.
pub fn import_identity(text: &str, password: Option<&str>) -> Result<(Identity, String), BackupError> {
    let backup: Backup = serde_json::from_str(text).map_err(|e| BackupError::Invalid(e.to_string()))?;
    if backup.format != FORMAT || backup.version != 1 {
        return Err(BackupError::Invalid("unbekanntes Format".into()));
    }
    let secret: Vec<u8> = match (&backup.secret, &backup.encrypted) {
        (Some(secret), _) => hex::decode(secret).map_err(|e| BackupError::Invalid(e.to_string()))?,
        (None, Some(enc)) => {
            let password = password.filter(|p| !p.is_empty()).ok_or(BackupError::PasswordNeeded)?;
            let decode = |s: &str| hex::decode(s).map_err(|e| BackupError::Invalid(e.to_string()));
            let (salt, nonce, ciphertext) = (decode(&enc.salt)?, decode(&enc.nonce)?, decode(&enc.ciphertext)?);
            if nonce.len() != 12 {
                return Err(BackupError::Invalid("Nonce".into()));
            }
            let key = derive_key(password, &salt).map_err(|e| BackupError::Invalid(e.to_string()))?;
            ChaCha20Poly1305::new(Key::from_slice(&key))
                .decrypt(Nonce::from_slice(&nonce), ciphertext.as_slice())
                .map_err(|_| BackupError::WrongPassword)?
        }
        (None, None) => return Err(BackupError::Invalid("kein Schlüssel enthalten".into())),
    };
    let secret: [u8; 32] = secret
        .try_into()
        .map_err(|_| BackupError::Invalid("Schlüssel hat die falsche Länge".into()))?;
    let identity = Identity::from_parts(secret, backup.counter);
    if identity.uid() != backup.uid {
        return Err(BackupError::Invalid("Schlüssel passt nicht zur ID".into()));
    }
    Ok((identity, backup.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backups_round_trip_with_and_without_password() {
        let id = Identity::from_parts([7; 32], 42);
        let plain = export_identity(&id, "Laptop", None).unwrap();
        let (back, name) = import_identity(&plain, None).unwrap();
        assert_eq!((back.uid(), back.counter(), name.as_str()), (id.uid(), 42, "Laptop"));

        let locked = export_identity(&id, "Laptop", Some("geheim")).unwrap();
        assert!(!locked.contains(&hex::encode([7u8; 32])), "secret must not be in the file");
        assert!(matches!(import_identity(&locked, None), Err(BackupError::PasswordNeeded)));
        assert!(matches!(import_identity(&locked, Some("falsch")), Err(BackupError::WrongPassword)));
        let (back, _) = import_identity(&locked, Some("geheim")).unwrap();
        assert_eq!(back.uid(), id.uid());

        // A file whose key doesn't match its id is rejected.
        let tampered = plain.replace(&id.uid(), &"00".repeat(32));
        assert!(matches!(import_identity(&tampered, None), Err(BackupError::Invalid(_))));
    }
}
