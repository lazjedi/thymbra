//! Secrets (ADR-008): values in the OS keychain, names everywhere else.
//!
//! Procedures name a secret (`secrets: [github_token]`,
//! `${{ secrets.github_token }}`); its value is in the OS keychain: macOS
//! Keychain, Windows Credential Manager, the Secret Service on Linux. The
//! keychain cannot list what it holds, so the names are also kept in
//! `secrets.toml` in the user config folder, with where each value is and
//! when it was set.
//!
//! When there is no keychain (a Linux machine without a Secret Service, e.g.
//! headless), a value goes into `secrets.toml` itself, which only its owner
//! can read (`0600`), and `thymbra secret set` says so. Setting
//! `THYMBRA_SECRET_STORE=file` chooses that file on purpose (tests, portable
//! setups).
//!
//! Secrets belong to the user, not to a workspace: the same name gives the
//! same value in every workspace. A procedure still gets a secret only when
//! its `capabilities.secrets` were approved (ADR-004).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::approvals::config_dir;
use crate::fsutil::write_private;

/// The file of secret names, in the user config folder.
pub const SECRETS_FILE: &str = "secrets.toml";

/// `file` keeps new values in [`SECRETS_FILE`] instead of the keychain.
pub const STORE_ENV: &str = "THYMBRA_SECRET_STORE";

/// The keychain entries' service name; the account is the secret's name.
const SERVICE: &str = "thymbra";

/// Where a secret's value is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    Keychain,
    File,
}

impl Place {
    pub fn as_str(self) -> &'static str {
        match self {
            Place::Keychain => "keychain",
            Place::File => "file",
        }
    }
}

/// Where new values go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// The OS keychain, or the file when there is none.
    Keychain,
    /// Always the file.
    File,
}

impl Mode {
    /// [`Mode::File`] when `THYMBRA_SECRET_STORE=file`, else the keychain.
    pub fn from_env() -> Mode {
        match std::env::var(STORE_ENV) {
            Ok(v) if v == "file" => Mode::File,
            _ => Mode::Keychain,
        }
    }
}

/// One line of `thymbra secret list`. Never the value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretInfo {
    pub name: String,
    pub place: Place,
    pub set_at: Timestamp,
}

/// What [`SecretStore::set`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub place: Place,
    /// The name had a value before.
    pub replaced: bool,
    /// Why the value is in the file and not in the keychain.
    pub not_in_keychain: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("`{0}` is not a secret name: use letters, digits, `_` and `-`, at most 64 characters")]
    Name(String),
    #[error("a secret's value cannot be empty")]
    Empty,
    #[error("secret `{0}` is not set; set it with `thymbra secret set {0}`")]
    NotSet(String),
    #[error("secret `{name}`: OS keychain: {message}")]
    Keychain { name: String, message: String },
    #[error("{}: {message}", path.display())]
    File { path: PathBuf, message: String },
    #[error("no user config folder: set THYMBRA_CONFIG_DIR")]
    NoConfigDir,
}

/// A name in `secrets.toml`. No `Debug`: it may hold a value.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    store: Place,
    set_at: Timestamp,
    /// Only for `store = "file"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<String>,
}

/// The user's secrets.
#[derive(Debug, Clone)]
pub struct SecretStore {
    path: PathBuf,
    mode: Mode,
}

/// Secret names are reference names (`${{ secrets.<name> }}`, ADR-015).
fn check_name(name: &str) -> Result<(), SecretError> {
    if crate::interp::is_name(name) && name.len() <= 64 {
        Ok(())
    } else {
        Err(SecretError::Name(name.into()))
    }
}

impl SecretStore {
    /// The user's secrets, in the user config folder.
    pub fn open() -> Result<SecretStore, SecretError> {
        let dir = config_dir().ok_or(SecretError::NoConfigDir)?;
        Ok(SecretStore::at(dir.join(SECRETS_FILE), Mode::from_env()))
    }

    /// The secrets named in `file`.
    pub fn at(file: PathBuf, mode: Mode) -> SecretStore {
        SecretStore { path: file, mode }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn err(&self, message: impl ToString) -> SecretError {
        SecretError::File {
            path: self.path.clone(),
            message: message.to_string(),
        }
    }

    fn read(&self) -> Result<BTreeMap<String, Record>, SecretError> {
        match std::fs::read_to_string(&self.path) {
            Ok(src) => toml::from_str(&src).map_err(|e| self.err(e.message())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(self.err(e)),
        }
    }

    fn write(&self, records: &BTreeMap<String, Record>) -> Result<(), SecretError> {
        let text = toml::to_string(records).map_err(|e| self.err(e))?;
        write_private(&self.path, &text).map_err(|e| self.err(e))
    }

    /// Sets `name` to `value`, replacing the value it had. A file that
    /// cannot be read is never overwritten.
    pub fn set(&self, name: &str, value: &str, now: Timestamp) -> Result<Stored, SecretError> {
        check_name(name)?;
        if value.is_empty() {
            return Err(SecretError::Empty);
        }
        let mut records = self.read()?;
        let before = records.get(name).map(|r| r.store);
        let (place, not_in_keychain) = match self.mode {
            Mode::File => (Place::File, Some(format!("{STORE_ENV}=file"))),
            Mode::Keychain => match keychain::available() {
                Err(why) => (Place::File, Some(why)),
                Ok(()) => {
                    keychain::set(name, value)?;
                    (Place::Keychain, None)
                }
            },
        };
        // A value that moves from the keychain to the file leaves none behind.
        if before == Some(Place::Keychain) && place == Place::File {
            let _ = keychain::delete(name);
        }
        records.insert(
            name.into(),
            Record {
                store: place,
                set_at: now,
                value: (place == Place::File).then(|| value.to_string()),
            },
        );
        self.write(&records)?;
        Ok(Stored {
            place,
            replaced: before.is_some(),
            not_in_keychain,
        })
    }

    /// The value of `name`.
    pub fn get(&self, name: &str) -> Result<String, SecretError> {
        let records = self.read()?;
        let record = records
            .get(name)
            .ok_or_else(|| SecretError::NotSet(name.into()))?;
        match record.store {
            Place::File => record
                .value
                .clone()
                .ok_or_else(|| self.err(format!("`{name}` has no `value`"))),
            Place::Keychain => keychain::get(name),
        }
    }

    /// Every name, sorted.
    pub fn list(&self) -> Result<Vec<SecretInfo>, SecretError> {
        Ok(self
            .read()?
            .into_iter()
            .map(|(name, r)| SecretInfo {
                name,
                place: r.store,
                set_at: r.set_at,
            })
            .collect())
    }

    /// Removes `name` and its value; where the value was.
    pub fn remove(&self, name: &str) -> Result<Place, SecretError> {
        let mut records = self.read()?;
        let record = records
            .remove(name)
            .ok_or_else(|| SecretError::NotSet(name.into()))?;
        if record.store == Place::Keychain {
            keychain::delete(name)?;
        }
        self.write(&records)?;
        Ok(record.store)
    }
}

/// The OS keychain, through the `keyring` crate.
mod keychain {
    use super::{SERVICE, SecretError};
    use keyring::{Entry, Error};

    /// `Err` with the reason when the platform's keychain cannot be opened
    /// (e.g. no Secret Service on Linux). It is opened once per process.
    pub fn available() -> Result<(), String> {
        Entry::store_status()
            .as_ref()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn failed(name: &str, e: Error) -> SecretError {
        SecretError::Keychain {
            name: name.into(),
            message: e.to_string(),
        }
    }

    fn entry(name: &str) -> Result<Entry, SecretError> {
        Entry::new(SERVICE, name).map_err(|e| failed(name, e))
    }

    pub fn set(name: &str, value: &str) -> Result<(), SecretError> {
        entry(name)?
            .set_password(value)
            .map_err(|e| failed(name, e))
    }

    pub fn get(name: &str) -> Result<String, SecretError> {
        match entry(name)?.get_password() {
            Ok(v) => Ok(v),
            Err(Error::NoEntry) => Err(SecretError::Keychain {
                name: name.into(),
                message: format!(
                    "no value, although it is listed; set it again with `thymbra secret set {name}`"
                ),
            }),
            Err(e) => Err(failed(name, e)),
        }
    }

    /// Deleting a value that is not there is not an error.
    pub fn delete(name: &str) -> Result<(), SecretError> {
        match entry(name)?.delete_credential() {
            Ok(()) | Err(Error::NoEntry) => Ok(()),
            Err(e) => Err(failed(name, e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn file_store() -> (tempfile::TempDir, SecretStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = SecretStore::at(dir.path().join(SECRETS_FILE), Mode::File);
        (dir, store)
    }

    #[test]
    fn set_get_list_and_remove() {
        let (_dir, s) = file_store();
        assert!(matches!(s.get("tok"), Err(SecretError::NotSet(n)) if n == "tok"));
        let stored = s.set("tok", "s3cret", at("2026-12-15T09:00:00Z")).unwrap();
        assert_eq!(stored.place, Place::File);
        assert!(!stored.replaced);
        assert!(stored.not_in_keychain.unwrap().contains(STORE_ENV));
        assert_eq!(s.get("tok").unwrap(), "s3cret");

        let stored = s.set("tok", "other", at("2026-12-15T10:00:00Z")).unwrap();
        assert!(stored.replaced);
        assert_eq!(s.get("tok").unwrap(), "other");
        s.set("API_key-2", "k", at("2026-12-15T11:00:00Z")).unwrap();
        let names: Vec<_> = s.list().unwrap().into_iter().map(|i| i.name).collect();
        assert_eq!(names, ["API_key-2", "tok"]);

        assert_eq!(s.remove("tok").unwrap(), Place::File);
        assert!(matches!(s.get("tok"), Err(SecretError::NotSet(_))));
        assert!(matches!(s.remove("tok"), Err(SecretError::NotSet(_))));
    }

    #[test]
    fn names_and_values_are_checked() {
        let (_dir, s) = file_store();
        let now = at("2026-12-15T09:00:00Z");
        for bad in ["", "a.b", "a b", "ş", &"x".repeat(65)] {
            assert!(
                matches!(s.set(bad, "v", now), Err(SecretError::Name(_))),
                "{bad}"
            );
        }
        assert!(matches!(s.set("a", "", now), Err(SecretError::Empty)));
        assert!(!s.path().exists(), "nothing written");
    }

    #[test]
    fn the_file_format() {
        let (_dir, s) = file_store();
        s.set("tok", "s3cret", at("2026-12-15T09:00:00Z")).unwrap();
        let text = std::fs::read_to_string(s.path()).unwrap();
        assert_eq!(
            text,
            "[tok]\nstore = \"file\"\nset_at = \"2026-12-15T09:00:00Z\"\nvalue = \"s3cret\"\n"
        );
    }

    #[test]
    fn an_unreadable_file_is_never_overwritten() {
        let (_dir, s) = file_store();
        std::fs::write(s.path(), "not toml = [").unwrap();
        let e = s.set("tok", "v", at("2026-12-15T09:00:00Z")).unwrap_err();
        assert!(e.to_string().contains(SECRETS_FILE), "{e}");
        assert!(s.get("tok").is_err());
        assert_eq!(std::fs::read_to_string(s.path()).unwrap(), "not toml = [");
    }

    #[test]
    fn debug_never_shows_a_value() {
        let (_dir, s) = file_store();
        s.set("tok", "s3cret", at("2026-12-15T09:00:00Z")).unwrap();
        let shown = format!("{s:?} {:?}", s.list().unwrap());
        assert!(!shown.contains("s3cret"), "{shown}");
    }

    /// Uses the real OS keychain, so it is not run by default:
    /// `cargo test -p thymbra-core secrets::tests::the_os_keychain -- --ignored`.
    /// It writes and then removes one entry, `thymbra-test-…`.
    #[test]
    #[ignore = "uses the real OS keychain"]
    fn the_os_keychain() {
        let dir = tempfile::tempdir().unwrap();
        let s = SecretStore::at(dir.path().join(SECRETS_FILE), Mode::Keychain);
        keychain::available().expect("a keychain on this machine");
        let name = format!("thymbra-test-{}", std::process::id());
        let stored = s.set(&name, "v4lue", Timestamp::now()).unwrap();
        assert_eq!(stored.place, Place::Keychain);
        let text = std::fs::read_to_string(s.path()).unwrap();
        assert!(!text.contains("v4lue"), "the value is not in the file");
        assert_eq!(s.get(&name).unwrap(), "v4lue");
        assert_eq!(s.remove(&name).unwrap(), Place::Keychain);
        assert!(keychain::get(&name).is_err(), "removed from the keychain");
    }
}
