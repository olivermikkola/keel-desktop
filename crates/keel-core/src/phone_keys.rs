//! One key per paired phone.
//!
//! The QR code carries an invitation: a fresh random key. The first phone that
//! uses it keeps it as its own key, and the next QR code carries a new one. So
//! every phone can be removed, or trusted with commands, on its own, and the
//! phone app needs to know nothing about it.
//!
//! Phones paired before this shared one key. That key keeps working as one
//! entry in the list, but can never be trusted with commands.

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

use crate::mobile_host::{now_epoch, secrets_dir, write_private_bytes};

const MAX_NAME_CHARS: usize = 40;
/// "Last used" is written to disk at most this often.
const LAST_SEEN_SAVE_SECS: u64 = 300;

/// What the screens may know about a phone. Never its key.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Phone {
    pub id: String,
    pub name: String,
    /// `None` for phones from before phones had their own keys.
    pub added_at: Option<u64>,
    pub last_seen: Option<u64>,
    /// Set at this computer only.
    #[serde(default)]
    pub may_run_commands: bool,
    /// The old key that several phones may be using.
    #[serde(default)]
    pub shared: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredPhone {
    #[serde(flatten)]
    phone: Phone,
    /// SHA-256 of the key. The key itself is random, so this cannot be guessed back.
    key_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Stored {
    /// The key in the QR code. Kept, so a code printed before a restart works.
    invitation: String,
    phones: Vec<StoredPhone>,
}

pub struct PhoneKeys {
    data_dir: PathBuf,
    stored: Stored,
    last_seen_saved: u64,
}

fn random_key() -> String {
    let mut raw = [0u8; 32];
    raw[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    raw[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    URL_SAFE_NO_PAD.encode(raw)
}

fn hash(key: &str) -> String {
    hex::encode(Sha256::digest(key.as_bytes()))
}

fn path(data_dir: &Path) -> PathBuf {
    secrets_dir(data_dir).join("phones.json")
}

fn shared_key_path(data_dir: &Path) -> PathBuf {
    secrets_dir(data_dir).join("mobile_host_token")
}

impl PhoneKeys {
    pub fn load(data_dir: &Path) -> Self {
        let file = path(data_dir);
        let mut phones = Vec::new();
        let mut damaged = false;
        match std::fs::read(&file) {
            Ok(raw) => match serde_json::from_slice::<Stored>(&raw) {
                Ok(stored) => return Self::with(data_dir, stored),
                Err(error) => {
                    // Nobody gets in with a list that cannot be read.
                    eprintln!("The list of paired phones is damaged ({error}). Phones must be paired again.");
                    let _ = std::fs::rename(&file, file.with_extension("unreadable.json"));
                    damaged = true;
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                phones.extend(shared_phone(data_dir));
            }
            Err(error) => eprintln!("Could not read the list of paired phones: {error}"),
        }
        let mut keys = Self::with(
            data_dir,
            Stored {
                invitation: random_key(),
                phones,
            },
        );
        if damaged {
            // Persist the empty list right away so a later restart cannot see
            // NotFound and resurrect a legacy mobile_host_token file.
            let _ = keys.replace(keys.stored.clone());
        }
        keys
    }

    fn with(data_dir: &Path, stored: Stored) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            stored,
            last_seen_saved: 0,
        }
    }

    /// Saves `next` and only then uses it, so memory and disk cannot disagree.
    fn replace(&mut self, next: Stored) -> Result<()> {
        write_private_bytes(&path(&self.data_dir), &serde_json::to_vec_pretty(&next)?)
            .context("Could not save the list of paired phones")?;
        self.stored = next;
        Ok(())
    }

    pub fn phones(&self) -> Vec<Phone> {
        self.stored.phones.iter().map(|p| p.phone.clone()).collect()
    }

    pub fn get(&self, id: &str) -> Option<&Phone> {
        self.stored
            .phones
            .iter()
            .map(|p| &p.phone)
            .find(|p| p.id == id)
    }

    /// The key for the QR code. On disk before anyone sees it.
    pub fn invitation(&mut self) -> Result<String> {
        if !path(&self.data_dir).exists() {
            self.replace(self.stored.clone())?;
        }
        Ok(self.stored.invitation.clone())
    }

    /// Makes the QR code shown so far useless. Paired phones stay.
    pub fn new_invitation(&mut self) -> Result<()> {
        let mut next = self.stored.clone();
        next.invitation = random_key();
        self.replace(next)
    }

    /// Which phone sent this key. An unused invitation becomes that phone's key.
    pub fn sign_in(&mut self, key: &str) -> Option<Phone> {
        let supplied = hash(key);
        let now = now_epoch();
        if let Some(found) = self
            .stored
            .phones
            .iter_mut()
            .find(|p| p.key_hash == supplied)
        {
            found.phone.last_seen = Some(now);
            let phone = found.phone.clone();
            if now.saturating_sub(self.last_seen_saved) >= LAST_SEEN_SAVE_SECS {
                self.last_seen_saved = now;
                if let Err(error) = self.replace(self.stored.clone()) {
                    eprintln!("{error:#}");
                }
            }
            return Some(phone);
        }
        if supplied != hash(&self.stored.invitation) {
            return None;
        }
        let phone = Phone {
            id: uuid::Uuid::new_v4().to_string(),
            name: self.free_name(),
            added_at: Some(now),
            last_seen: Some(now),
            may_run_commands: false,
            shared: false,
        };
        let mut next = self.stored.clone();
        next.invitation = random_key();
        next.phones.push(StoredPhone {
            phone: phone.clone(),
            key_hash: supplied,
        });
        match self.replace(next) {
            Ok(()) => Some(phone),
            Err(error) => {
                eprintln!("{error:#}");
                None
            }
        }
    }

    fn free_name(&self) -> String {
        (1..)
            .map(|n| format!("Phone {n}"))
            .find(|name| self.stored.phones.iter().all(|p| &p.phone.name != name))
            .unwrap_or_default()
    }

    fn change(&mut self, id: &str, edit: impl FnOnce(&mut Phone) -> Result<()>) -> Result<()> {
        let mut next = self.stored.clone();
        let found = next
            .phones
            .iter_mut()
            .find(|p| p.phone.id == id)
            .context("That phone is no longer paired")?;
        edit(&mut found.phone)?;
        self.replace(next)
    }

    pub fn rename(&mut self, id: &str, name: &str) -> Result<()> {
        let name: String = name.trim().chars().take(MAX_NAME_CHARS).collect();
        if name.is_empty() {
            bail!("Give the phone a name");
        }
        self.change(id, |phone| {
            phone.name = name;
            Ok(())
        })
    }

    pub fn allow_commands(&mut self, id: &str, allowed: bool) -> Result<()> {
        self.change(id, |phone| {
            if allowed && phone.shared {
                bail!("Pair this phone again first. Its old code may be on several phones.");
            }
            phone.may_run_commands = allowed;
            Ok(())
        })
    }

    pub fn remove(&mut self, id: &str) -> Result<()> {
        let mut next = self.stored.clone();
        let index = next
            .phones
            .iter()
            .position(|p| p.phone.id == id)
            .context("That phone is no longer paired")?;
        let removed = next.phones.remove(index);
        self.replace(next)?;
        if removed.phone.shared {
            // An older Keel would accept it again.
            match std::fs::remove_file(shared_key_path(&self.data_dir)) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    eprintln!("Could not remove the old pairing key: {error}")
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn shared_phone(data_dir: &Path) -> Option<StoredPhone> {
    let raw = std::fs::read_to_string(shared_key_path(data_dir)).ok()?;
    let key = raw.trim();
    (key.len() >= 16).then(|| StoredPhone {
        phone: Phone {
            id: uuid::Uuid::new_v4().to_string(),
            name: "Phones paired earlier".to_string(),
            added_at: None,
            last_seen: None,
            may_run_commands: false,
            shared: true,
        },
        key_hash: hash(key),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("keel_phones_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn each_code_pairs_one_phone_and_a_removed_phone_stays_out() {
        let dir = temp_dir();
        let mut keys = PhoneKeys::load(&dir);
        let first = keys.invitation().unwrap();
        let a = keys.sign_in(&first).unwrap();
        let second = keys.invitation().unwrap();
        assert_ne!(first, second);
        let b = keys.sign_in(&second).unwrap();
        assert_ne!(a.id, b.id);
        assert_eq!((a.name.as_str(), b.name.as_str()), ("Phone 1", "Phone 2"));
        assert_eq!(keys.sign_in(&first).unwrap().id, a.id, "not a third phone");
        assert!(keys.sign_in("").is_none());
        assert!(keys.sign_in("wrong").is_none());

        keys.remove(&a.id).unwrap();
        assert!(keys.sign_in(&first).is_none());
        let mut again = PhoneKeys::load(&dir);
        assert!(again.sign_in(&first).is_none(), "also after a restart");
        assert_eq!(again.sign_in(&second).unwrap().id, b.id);

        let saved = std::fs::read_to_string(path(&dir)).unwrap();
        assert!(!saved.contains(&second), "a phone's key is not kept");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_code_shown_before_a_restart_works_until_it_is_replaced() {
        let dir = temp_dir();
        let shown = PhoneKeys::load(&dir).invitation().unwrap();
        let mut keys = PhoneKeys::load(&dir);
        assert_eq!(keys.invitation().unwrap(), shown);
        keys.new_invitation().unwrap();
        assert!(keys.sign_in(&shown).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_old_shared_key_works_but_never_runs_commands() {
        let dir = temp_dir();
        let old = "an-old-shared-key-0123456789";
        write_private_bytes(&shared_key_path(&dir), old.as_bytes()).unwrap();
        let mut keys = PhoneKeys::load(&dir);
        let shared = keys.sign_in(old).unwrap();
        assert!(shared.shared);
        assert!(keys.allow_commands(&shared.id, true).is_err());
        assert!(!keys.get(&shared.id).unwrap().may_run_commands);

        keys.remove(&shared.id).unwrap();
        assert!(!shared_key_path(&dir).exists());
        assert!(PhoneKeys::load(&dir).sign_in(old).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_list_lets_nobody_in() {
        let dir = temp_dir();
        let old = "an-old-shared-key-0123456789";
        write_private_bytes(&shared_key_path(&dir), old.as_bytes()).unwrap();
        write_private_bytes(&path(&dir), b"{ damaged").unwrap();
        let mut keys = PhoneKeys::load(&dir);
        assert!(keys.phones().is_empty());
        assert!(keys.sign_in(old).is_none());
        // A second restart must not see NotFound and resurrect the legacy key.
        let mut second = PhoneKeys::load(&dir);
        assert!(second.phones().is_empty());
        assert!(second.sign_in(old).is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn names_and_the_command_switch_are_kept() {
        let dir = temp_dir();
        let mut keys = PhoneKeys::load(&dir);
        let key = keys.invitation().unwrap();
        let id = keys.sign_in(&key).unwrap().id;
        assert!(!keys.get(&id).unwrap().may_run_commands, "off until chosen");
        keys.rename(&id, "  Oliver's iPhone ").unwrap();
        keys.allow_commands(&id, true).unwrap();
        assert!(keys.rename(&id, "  ").is_err());
        let again = PhoneKeys::load(&dir);
        let phone = again.get(&id).unwrap();
        assert_eq!(phone.name, "Oliver's iPhone");
        assert!(phone.may_run_commands);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
