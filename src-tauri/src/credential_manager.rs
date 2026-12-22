// Copyright 2024. The Tari Project
//
// Redistribution and use in source and binary forms, with or without modification, are permitted provided that the
// following conditions are met:
//
// 1. Redistributions of source code must retain the above copyright notice, this list of conditions and the following
// disclaimer.
//
// 2. Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the
// following disclaimer in the documentation and/or other materials provided with the distribution.
//
// 3. Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote
// products derived from this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES,
// INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
// SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY,
// WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE
// USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

use crate::APPLICATION_FOLDER_ID;
use crate::configs::config_wallet::WalletId;
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use keyring::{Entry, Error as KeyringError};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use tari_common::configuration::Network;
use tari_utilities::SafePassword;
use thiserror::Error;
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize, Debug)]
pub struct Credential {
    // It's not PIN encrypted until non-zero balance detected
    pub encrypted_seed: Vec<u8>,
}

#[derive(Error, Debug)]
pub enum CredentialError {
    #[error("Keyring operation failed: {0}")]
    Keyring(#[from] KeyringError),
    #[error("I/O operation failed: {0}")]
    Io(#[from] io::Error),
    #[error("Serialization error: {0}")]
    Serialization(#[from] serde_cbor::Error),
    #[error("Keyring had no entry for: {0}")]
    NoEntry(String),
}

const FALLBACK_FILE_PATH: &str = "credentials_backup.bin";
const KEYCHAIN_USERNAME: &str = "inner_wallet_credentials";
const MINOTARI_DB_ENTRY: &str = "minotari_db_password";
const OOTLE_KEYRING_ENTRY: &str = "ootle_keyring_password";
const MCP_TOKEN_KEY_ENTRY: &str = "mcp_token_key";
const MINOTARI_DB_PASSWORD_BYTES: usize = 32;

/// Marks a binary secret that was stored as base64 text (see `store_secret`). Neither raw
/// format this module has written can start with it: a CBOR credential opens with a map
/// header byte (0xA0..=0xBF) and a random password would have to begin with these exact
/// bytes and then decode as base64.
const TEXT_SECRET_PREFIX: &[u8] = b"tari-universe-b64:";

/// Writes a binary secret to the entry.
///
/// On Linux it is stored as text. keyring 3.x sends every Secret Service secret with the
/// content type `text/plain`, and KWallet's ksecretd rejects a `text/*` secret that is not
/// valid UTF-8 (kwallet commit d6e87dc9e), so on KDE Plasma a raw binary write fails and no
/// wallet can be created. Other platforms keep storing raw bytes.
fn store_secret(entry: &Entry, secret: &[u8]) -> Result<(), KeyringError> {
    if cfg!(target_os = "linux") {
        entry.set_password(&encode_text_secret(secret))
    } else {
        entry.set_secret(secret)
    }
}

/// Reads a secret written by `store_secret`, or a raw one written before it existed.
fn load_secret(entry: &Entry) -> Result<Vec<u8>, KeyringError> {
    entry.get_secret().map(decode_text_secret)
}

fn encode_text_secret(secret: &[u8]) -> Zeroizing<String> {
    let mut encoded = Zeroizing::new(String::from_utf8_lossy(TEXT_SECRET_PREFIX).into_owned());
    BASE64.encode_string(secret, &mut encoded);
    encoded
}

fn decode_text_secret(stored: Vec<u8>) -> Vec<u8> {
    let stored = Zeroizing::new(stored);
    match stored.strip_prefix(TEXT_SECRET_PREFIX) {
        Some(encoded) => match BASE64.decode(encoded) {
            Ok(decoded) => decoded,
            Err(_) => stored.to_vec(),
        },
        None => stored.to_vec(),
    }
}

pub struct CredentialManager {
    service_name: String,
    username: String,
}

impl CredentialManager {
    fn new(service_name: String, username: String) -> Self {
        CredentialManager {
            service_name,
            username,
        }
    }

    pub fn new_default(id: WalletId) -> Self {
        let name = format!(
            "{}_{}_{}",
            KEYCHAIN_USERNAME,
            Network::get_current().as_key_str(),
            id.as_str()
        );

        CredentialManager::new(APPLICATION_FOLDER_ID.into(), name)
    }

    pub async fn set_credentials(&self, credential: &Credential) -> Result<(), CredentialError> {
        match self.save_to_keyring(credential) {
            Ok(_) => Ok(()),
            Err(CredentialError::Keyring(e)) => Err(e.into()),
            Err(err) => Err(err),
        }
    }

    pub async fn get_credentials(&self) -> Result<Credential, CredentialError> {
        match self.load_from_keyring() {
            Ok(credential) => Ok(credential),
            Err(CredentialError::Keyring(e)) => Err(e.into()),
            Err(err) => Err(err),
        }
    }

    /// Password encrypting the minotari wallet database, whose account blob holds the
    /// view private key. Random per install, minted on first use and kept in the OS
    /// credential store beside the seed.
    ///
    /// Deliberately not keyed by `WalletId`: importing a wallet mints a new id while the
    /// database on disk is deleted and rebuilt on its own schedule, and any window where
    /// the two disagree leaves a database nothing can open.
    pub async fn minotari_db_password() -> Result<Zeroizing<String>, CredentialError> {
        Self::install_password(MINOTARI_DB_ENTRY)
    }

    /// Per-install secret the Ootle (L2) store password starts with, the PIN follows it, so
    /// a copy of the store file is no use without the keyring. Minted on first use and never
    /// rotated: older builds encrypted the store with this secret alone, and moving such a
    /// store onto the new password needs the same value.
    pub fn ootle_keyring_password() -> Result<Zeroizing<String>, CredentialError> {
        Self::install_password(OOTLE_KEYRING_ENTRY)
    }

    /// Random per-install AES key for persisted MCP bearer tokens.
    pub fn mcp_token_key() -> Result<Zeroizing<String>, CredentialError> {
        Self::install_password(MCP_TOKEN_KEY_ENTRY)
    }

    fn install_password(name: &str) -> Result<Zeroizing<String>, CredentialError> {
        Self::read_or_create_password(&Self::install_entry(name)?)
    }

    fn install_entry(name: &str) -> Result<Entry, CredentialError> {
        Ok(Entry::new(
            APPLICATION_FOLDER_ID,
            &format!(
                "{}_{}_{}",
                KEYCHAIN_USERNAME,
                Network::get_current().as_key_str(),
                name
            ),
        )?)
    }

    /// Never overwrites a secret that is already there: the database it opens cannot be
    /// re-keyed, so a second value would lock the wallet out of its own scan history.
    fn read_or_create_password(entry: &Entry) -> Result<Zeroizing<String>, CredentialError> {
        match load_secret(entry) {
            Ok(secret) if !secret.is_empty() => return Ok(Zeroizing::new(hex::encode(secret))),
            Ok(_) | Err(KeyringError::NoEntry) => {}
            Err(e) => return Err(e.into()),
        }

        let mut secret = Zeroizing::new([0u8; MINOTARI_DB_PASSWORD_BYTES]);
        SystemRandom::new()
            .fill(secret.as_mut_slice())
            .map_err(|_| {
                CredentialError::Io(io::Error::other("Failed to generate a keyring password"))
            })?;
        store_secret(entry, secret.as_slice())?;
        Ok(Zeroizing::new(hex::encode(secret.as_slice())))
    }

    pub fn delete_credential(&self) -> Result<(), keyring::Error> {
        let entry = Entry::new(&self.service_name, &self.username)?;
        entry.delete_credential()
    }

    fn save_to_keyring(&self, credential: &Credential) -> Result<(), CredentialError> {
        let entry = Entry::new(&self.service_name, &self.username)?;
        Self::write_credential(&entry, credential)
    }

    /// Overwrites the entry in place: deleting first leaves no credential at all when the write
    /// then fails, and with it the only copy of the seed.
    fn write_credential(entry: &Entry, credential: &Credential) -> Result<(), CredentialError> {
        let serialized = Zeroizing::new(serde_cbor::to_vec(credential)?);
        store_secret(entry, &serialized)?;
        Ok(())
    }

    fn load_from_keyring(&self) -> Result<Credential, CredentialError> {
        let entry = Entry::new(&self.service_name, &self.username)?;
        let encoded = match load_secret(&entry) {
            Ok(secret) => secret,
            Err(_e @ KeyringError::NoEntry) => {
                return Err(CredentialError::NoEntry(self.username.clone()));
            }
            Err(e) => return Err(e.into()),
        };
        let credential: Credential = serde_cbor::from_slice(&encoded)?;
        Ok(credential)
    }
}

// =================================================================================
// LEGACY
//==================================================================================

#[derive(Serialize, Deserialize, Debug)]
pub struct LegacyCredential {
    pub tari_seed_passphrase: Option<SafePassword>,
    pub monero_seed: Option<[u8; 32]>,
}

pub struct LegacyCredentialManager {
    service_name: String,
    username: String,
    fallback_mode: AtomicBool,
    fallback_dir: PathBuf,
}

impl LegacyCredentialManager {
    fn new(service_name: String, username: String, fallback_dir: PathBuf) -> Self {
        let file_path = fallback_dir.join(FALLBACK_FILE_PATH);
        let fallback_mode = AtomicBool::new(file_path.exists());

        LegacyCredentialManager {
            service_name,
            username,
            fallback_mode,
            fallback_dir,
        }
    }

    pub fn new_default(app_config_dir: PathBuf) -> Self {
        let network_specific_name = format!(
            "{}_{}",
            KEYCHAIN_USERNAME,
            Network::get_current().as_key_str()
        );

        LegacyCredentialManager::new(
            APPLICATION_FOLDER_ID.into(),
            network_specific_name.clone(),
            app_config_dir.join(Network::get_current().as_key_str()),
        )
    }

    fn use_fallback(&self) -> bool {
        // maybe check just file
        self.fallback_mode.load(Ordering::SeqCst) || self.fallback_file().exists()
    }

    pub async fn get_credentials(&self) -> Result<LegacyCredential, CredentialError> {
        if self.use_fallback() {
            return self.load_from_file();
        }

        self.load_from_keyring()
    }

    fn load_from_keyring(&self) -> Result<LegacyCredential, CredentialError> {
        let entry = Entry::new(&self.service_name, &self.username)?;
        let encoded = match entry.get_secret() {
            Ok(secret) => secret,
            Err(_e @ KeyringError::NoEntry) => {
                return Err(CredentialError::NoEntry(self.username.clone()));
            }
            Err(e) => return Err(e.into()),
        };
        let credential: LegacyCredential = serde_cbor::from_slice(&encoded)?;
        Ok(credential)
    }

    fn load_from_file(&self) -> Result<LegacyCredential, CredentialError> {
        let mut file = OpenOptions::new().read(true).open(self.fallback_file())?;
        let mut buffer = Vec::new();
        file.read_to_end(&mut buffer)?;
        let credential: LegacyCredential = serde_cbor::from_slice(&buffer)?;
        Ok(credential)
    }

    fn fallback_file(&self) -> PathBuf {
        self.fallback_dir.join(FALLBACK_FILE_PATH)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyring::mock::MockCredential;

    #[test]
    fn a_failed_write_keeps_the_previous_credential() {
        let entry = Entry::new_with_credential(Box::new(MockCredential::default()));
        let previous = Credential {
            encrypted_seed: vec![1, 2, 3],
        };
        CredentialManager::write_credential(&entry, &previous).expect("first write");

        let mock: &MockCredential = entry
            .get_credential()
            .downcast_ref()
            .expect("mock credential");
        mock.set_error(KeyringError::Invalid(
            "mock".to_string(),
            "write refused".to_string(),
        ));
        let replacement = Credential {
            encrypted_seed: vec![4, 5, 6],
        };
        CredentialManager::write_credential(&entry, &replacement)
            .expect_err("the mock refuses this write");

        let stored: Credential =
            serde_cbor::from_slice(&load_secret(&entry).expect("the entry must still be present"))
                .expect("stored credential decodes");
        assert_eq!(stored.encrypted_seed, previous.encrypted_seed);
    }

    #[test]
    fn a_binary_secret_round_trips_through_the_entry() {
        let entry = Entry::new_with_credential(Box::new(MockCredential::default()));
        let secret: Vec<u8> = (0..=255).collect();
        store_secret(&entry, &secret).expect("store");
        assert_eq!(load_secret(&entry).expect("load"), secret);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_stores_binary_secrets_as_utf8_text() {
        let entry = Entry::new_with_credential(Box::new(MockCredential::default()));
        let credential = Credential {
            encrypted_seed: vec![0xff, 0xfe, 0x00, 0x80],
        };
        CredentialManager::write_credential(&entry, &credential).expect("write");

        let stored = entry.get_secret().expect("stored");
        assert!(stored.starts_with(TEXT_SECRET_PREFIX));
        assert!(std::str::from_utf8(&stored).is_ok());
    }

    #[test]
    fn raw_secrets_written_before_the_text_encoding_still_load() {
        let entry = Entry::new_with_credential(Box::new(MockCredential::default()));
        let credential = Credential {
            encrypted_seed: vec![7, 8, 9],
        };
        entry
            .set_secret(&serde_cbor::to_vec(&credential).expect("serialize"))
            .expect("raw write");
        let raw_bytes = [0xabu8; MINOTARI_DB_PASSWORD_BYTES];
        let install_entry = Entry::new_with_credential(Box::new(MockCredential::default()));
        install_entry.set_secret(&raw_bytes).expect("raw write");

        let loaded: Credential =
            serde_cbor::from_slice(&load_secret(&entry).expect("load")).expect("decode");
        assert_eq!(loaded.encrypted_seed, credential.encrypted_seed);
        let reused =
            CredentialManager::read_or_create_password(&install_entry).expect("read password");
        assert_eq!(*reused, hex::encode(raw_bytes));
    }

    #[test]
    fn a_prefixed_value_that_is_not_base64_is_returned_unchanged() {
        let mut stored = TEXT_SECRET_PREFIX.to_vec();
        stored.extend_from_slice(b"not base64!");
        assert_eq!(decode_text_secret(stored.clone()), stored);
    }

    #[test]
    fn the_minotari_db_password_is_minted_once_and_then_reused() {
        let entry = Entry::new_with_credential(Box::new(MockCredential::default()));

        let first = CredentialManager::read_or_create_password(&entry).expect("first read");
        assert_eq!(first.len(), MINOTARI_DB_PASSWORD_BYTES * 2);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));

        let second = CredentialManager::read_or_create_password(&entry).expect("second read");
        assert_eq!(*first, *second, "a stored password must never be replaced");
    }
    #[cfg(feature = "test-mode")]
    #[test]
    fn test_headless_credential_store_persists_mcp_key_and_token() {
        use crate::configs::config_mcp::{ConfigMcpContent, token_cipher};
        let temp = tempfile::tempdir().expect("tempdir");
        crate::file_credential_store::set_store_dir(temp.path().to_path_buf());
        let builder = crate::file_credential_store::default_credential_builder();
        let entry = Entry::new_with_credential(
            builder
                .build(None, "mcp-test", MCP_TOKEN_KEY_ENTRY)
                .expect("file credential"),
        );
        let first = CredentialManager::read_or_create_password(&entry).expect("create key");
        let mut bytes = [0u8; 32];
        hex::decode_to_slice(first.as_str(), &mut bytes).expect("32-byte key");
        let _key = token_cipher::test_key(Some(bytes));
        let mut content = ConfigMcpContent::default();
        content.set_enabled(true);
        let token = content.ensure_token().to_string();
        let config_path = temp.path().join("config_mcp.json");
        std::fs::write(
            &config_path,
            serde_json::to_vec(&content).expect("serialize"),
        )
        .expect("save config");
        let second = CredentialManager::read_or_create_password(&entry).expect("reload key");
        assert_eq!(*first, *second);
        let loaded: ConfigMcpContent =
            serde_json::from_slice(&std::fs::read(config_path).expect("read config"))
                .expect("load config");
        assert!(*loaded.enabled());
        assert_eq!(loaded.bearer_token().as_deref(), Some(token.as_str()));
    }
}
