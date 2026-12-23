//! Passwords which DBeaver has saved, for the one-time move to the new client.
//!
//! Connection passwords are in `.dbeaver/credentials-config*.json` of a project, encrypted with a
//! key which is the same in every DBeaver (`BaseProjectImpl.LOCAL_KEY_CACHE`). Secrets of global
//! network profiles are in Eclipse secure storage, encrypted with a master password which DBeaver
//! keeps in the credential store of the system.
//!
//! Everything here only reads. Call it after the user has agreed to take the passwords over.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use aes::cipher::block_padding::Pkcs7;
use aes::cipher::{BlockModeDecrypt, KeyIvInit};
use aes::{Aes128, Aes256};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bobr_core::credentials::Secret;
use serde_json::Value;
use sha2::Sha512;

use crate::files::io;
use crate::{Error, Result};

/// `BaseProjectImpl.LOCAL_KEY_CACHE`, as unsigned bytes.
const LOCAL_KEY: [u8; 16] = [
    186, 187, 74, 159, 119, 74, 184, 83, 201, 108, 45, 101, 61, 254, 84, 74,
];
/// The only cipher read here: the default of the Equinox which DBeaver ships.
const EQUINOX_CIPHER: &str = "PBEWithHmacSHA512AndAES_256";
/// Iterations of the key derivation in Equinox `JavaEncryption`.
const EQUINOX_ITERATIONS: u32 = 10;

/// The saved values of one connection, profile or network handler.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credential {
    /// Connection id, or `profile:` and a profile id.
    pub owner: String,
    /// `#connection` or `network/<handler>`, with `/profile/<name>` for a profile's handler.
    pub node: String,
    /// `user`, `password` and whatever else the driver or handler marked as secret.
    pub values: BTreeMap<String, Secret>,
}

/// The passwords of the connections of a project.
pub fn project_credentials(project: &Path) -> Result<Vec<Credential>> {
    let settings = project.join(".dbeaver");
    let entries = match fs::read_dir(&settings) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io(&settings, error)),
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry.file_name().to_str().is_some_and(|name| {
                name.starts_with("credentials-config") && name.ends_with(".json")
            })
        })
        .map(|entry| entry.path())
        .collect();
    files.sort();
    let mut credentials = Vec::new();
    for file in files {
        let broken = || Error::Broken(file.display().to_string());
        let data = fs::read(&file).map_err(|error| io(&file, error))?;
        // The initialization vector, then AES-128-CBC.
        let (iv, data) = data.split_at_checked(16).ok_or_else(broken)?;
        let plain = cbc::Decryptor::<Aes128>::new_from_slices(&LOCAL_KEY, iv)
            .map_err(|_| broken())?
            .decrypt_padded_vec::<Pkcs7>(data)
            .map_err(|_| broken())?;
        // The error of the parser is dropped: it can quote the text.
        let owners: BTreeMap<String, BTreeMap<String, BTreeMap<String, Option<String>>>> =
            serde_json::from_slice(&plain).map_err(|_| broken())?;
        for (owner, nodes) in owners {
            for (node, values) in nodes {
                credentials.push(Credential {
                    owner: owner.clone(),
                    node,
                    values: values
                        .into_iter()
                        .filter_map(|(key, value)| Some((key, Secret::new(value?))))
                        .collect(),
                });
            }
        }
    }
    Ok(credentials)
}

/// Where DBeaver may keep its secure storage, the most likely first. `data` is the directory
/// which holds `DBeaverData`: `~/Library` on macOS, `$XDG_DATA_HOME` or `~/.local/share` on Linux.
pub fn secure_storage_paths(data: &Path, home: &Path) -> [PathBuf; 2] {
    [
        data.join("DBeaverData/secure/secure_storage"),
        home.join(".eclipse/org.eclipse.equinox.security/secure_storage"),
    ]
}

/// An Eclipse secure storage file, still encrypted.
pub struct SecureStorage {
    path: String,
    entries: BTreeMap<String, String>,
}

impl SecureStorage {
    pub fn read(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|error| io(path, error))?;
        Ok(SecureStorage {
            path: path.display().to_string(),
            entries: properties(&text),
        })
    }

    /// The value under `node` and `key`. A wrong master password is [`Error::Broken`].
    pub fn get(&self, node: &str, key: &str, master: &Secret) -> Result<Option<Secret>> {
        let Some(entry) = self.entries.get(&format!("/{node}/{key}")) else {
            return Ok(None);
        };
        self.decrypt(entry, master)
            .map(Some)
            .ok_or_else(|| Error::Broken(self.path.clone()))
    }

    /// An entry is `module \t iv ; salt , data` in Base64, or `\t , data` when not encrypted.
    fn decrypt(&self, entry: &str, master: &Secret) -> Option<Secret> {
        let decode = |text: &str| STANDARD.decode(text).ok();
        let (module, rest) = entry.split_once('\t')?;
        let (parameters, data) = rest.split_once(',')?;
        let mut data = decode(data)?;
        if !module.is_empty() {
            let cipher = self
                .entries
                .get("org.eclipse.equinox.security.preferences.cipher");
            if cipher.map(String::as_str) != Some(EQUINOX_CIPHER) {
                return None;
            }
            let (iv, salt) = parameters.split_once(';')?;
            let mut key = [0; 32];
            pbkdf2::pbkdf2_hmac::<Sha512>(
                master.expose().as_bytes(),
                &decode(salt)?,
                EQUINOX_ITERATIONS,
                &mut key,
            );
            data = cbc::Decryptor::<Aes256>::new_from_slices(&key, &decode(iv)?)
                .ok()?
                .decrypt_padded_vec::<Pkcs7>(&data)
                .ok()?;
        }
        String::from_utf8(data).ok().map(Secret::new)
    }

    /// The handlers of a global network profile, as `DBWNetworkProfile.persistSecrets` writes
    /// them. Tries each master password; empty when the profile has no saved secrets.
    pub fn network_profile(&self, id: &str, masters: &[Secret]) -> Result<Vec<Credential>> {
        let broken = || Error::Broken(self.path.clone());
        // `SecurePreferencesSecretController.escapeSecretKey`
        let key = id.replace(':', "_");
        let node = "dbeaver/global/network-profile";
        if !self.entries.contains_key(&format!("/{node}/{key}")) {
            return Ok(Vec::new());
        }
        let profile: Value = masters
            .iter()
            .find_map(|master| {
                let value = self.get(node, &key, master).ok().flatten()?;
                serde_json::from_str(value.expose()).ok()
            })
            .ok_or_else(broken)?;
        let handlers = profile["handlers"].as_array().into_iter().flatten();
        Ok(handlers
            .filter_map(|handler| {
                let mut values = BTreeMap::new();
                flatten("", handler, &mut values);
                let name = values.remove("id")?;
                Some(Credential {
                    owner: format!("profile:{id}"),
                    node: format!("network/{}", name.expose()),
                    values,
                })
            })
            .collect())
    }
}

/// The values of an object, with the names of nested objects joined by dots.
fn flatten(prefix: &str, value: &Value, into: &mut BTreeMap<String, Secret>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                let name = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten(&name, value, into);
            }
        }
        Value::Null => {}
        Value::String(text) => {
            into.insert(prefix.to_owned(), Secret::new(text.as_str()));
        }
        other => {
            into.insert(prefix.to_owned(), Secret::new(other.to_string()));
        }
    }
}

/// The format of `java.util.Properties.store`: one entry to a line, with backslash escapes.
fn properties(text: &str) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        let mut key = Vec::new();
        let mut value = Vec::new();
        let mut in_value = false;
        // Java escapes characters outside ASCII as UTF-16 units.
        let mut units = line.encode_utf16();
        while let Some(mut unit) = units.next() {
            if unit == u16::from(b'=') && !in_value {
                in_value = true;
                continue;
            }
            if unit == u16::from(b'\\') {
                let Some(escaped) = units.next() else { break };
                unit = match u8::try_from(escaped) {
                    Ok(b't') => u16::from(b'\t'),
                    Ok(b'n') => u16::from(b'\n'),
                    Ok(b'r') => u16::from(b'\r'),
                    Ok(b'f') => 12,
                    Ok(b'u') => {
                        let digits: Vec<u16> = units.by_ref().take(4).collect();
                        let digits = String::from_utf16_lossy(&digits);
                        u16::from_str_radix(&digits, 16).unwrap_or(0xfffd)
                    }
                    _ => escaped,
                };
            }
            if in_value {
                value.push(unit);
            } else {
                key.push(unit);
            }
        }
        if in_value {
            entries.insert(
                String::from_utf16_lossy(&key),
                String::from_utf16_lossy(&value),
            );
        }
    }
    entries
}
