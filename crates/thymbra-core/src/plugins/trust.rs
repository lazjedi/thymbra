//! Plugin trust (ADR-014). Plugins are not sandboxed in v1, so an external
//! plugin runs only after a person trusted it, or allowed one step once.
//!
//! Trust is bound to the plugin's `id`, its `version` and a hash of its
//! whole folder: changing any file (the manifest, `index.js`,
//! `node_modules`) needs trust again. The records live in the user config
//! folder (`plugin-trust.toml`), never in the workspace, so whoever can
//! change the workspace (sync, git) cannot trust a plugin.
//!
//! Hashing a big folder every time would be slow, so each file's hash is
//! kept with its size and modification time and read again only when one
//! of them changed. That cache is in the user config folder too
//! (`plugin-hashes/<workspace key>.json`): in the workspace, someone who
//! changes a plugin could also make the cache say it did not change.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::manifest;
use crate::fsutil::write_private;

/// The trust records' file name, in the user config folder.
pub const TRUST_FILE: &str = "plugin-trust.toml";

/// A cached file hash is used only for files last changed at least this long
/// before it was taken: a file written in the same moment as it was hashed
/// could change again without its time changing.
const SETTLED: Duration = Duration::from_secs(2);

/// Where a plugin stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustStatus {
    /// Its `id`, `version` and folder hash have a record.
    Trusted,
    /// No record for this `id`.
    New,
    /// A record for this `id`, but another version or other files.
    Changed,
    /// The manifest or a file cannot be read.
    Broken(String),
}

impl TrustStatus {
    pub fn is_trusted(&self) -> bool {
        *self == TrustStatus::Trusted
    }
}

/// What `trust` recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trusted {
    pub version: String,
    pub hash: String,
}

#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    #[error("{0}")]
    Plugin(String),
    #[error("{path}: {message}")]
    File { path: PathBuf, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    id: String,
    version: String,
    hash: String,
    trusted_at: Timestamp,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Records {
    #[serde(default)]
    trusted: Vec<Record>,
}

/// The trust records, and the hash cache of one workspace.
#[derive(Debug, Clone)]
pub struct TrustStore {
    path: PathBuf,
    cache: PathBuf,
}

impl TrustStore {
    /// Records in `file`; the hash cache in `cache`.
    pub fn at(file: PathBuf, cache: PathBuf) -> TrustStore {
        TrustStore { path: file, cache }
    }

    fn err(&self, message: impl ToString) -> TrustError {
        TrustError::File {
            path: self.path.clone(),
            message: message.to_string(),
        }
    }

    fn read(&self) -> Result<Records, TrustError> {
        match std::fs::read_to_string(&self.path) {
            Ok(src) => toml::from_str(&src).map_err(|e| self.err(e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Records::default()),
            Err(e) => Err(self.err(e)),
        }
    }

    /// The plugin in `plugins_dir/<id>` as it is now. A records file that
    /// cannot be read trusts nothing.
    pub fn status(&self, plugins_dir: &Path, id: &str) -> TrustStatus {
        let (version, hash) = match self.current(plugins_dir, id) {
            Ok(v) => v,
            Err(e) => return TrustStatus::Broken(e),
        };
        let Ok(records) = self.read() else {
            return TrustStatus::New;
        };
        let mine: Vec<&Record> = records.trusted.iter().filter(|r| r.id == id).collect();
        if mine.iter().any(|r| r.version == version && r.hash == hash) {
            TrustStatus::Trusted
        } else if mine.is_empty() {
            TrustStatus::New
        } else {
            TrustStatus::Changed
        }
    }

    /// Records trust in the plugin as it is now. Older records of the same
    /// `id` stay: two workspaces may hold two versions.
    pub fn trust(
        &self,
        plugins_dir: &Path,
        id: &str,
        now: Timestamp,
    ) -> Result<Trusted, TrustError> {
        let (version, hash) = self.current(plugins_dir, id).map_err(TrustError::Plugin)?;
        let mut records = self.read()?;
        let known = records
            .trusted
            .iter()
            .any(|r| r.id == id && r.version == version && r.hash == hash);
        if !known {
            records.trusted.push(Record {
                id: id.to_string(),
                version: version.clone(),
                hash: hash.clone(),
                trusted_at: now,
            });
            let text = toml::to_string(&records).map_err(|e| self.err(e))?;
            write_private(&self.path, &text).map_err(|e| self.err(e))?;
        }
        Ok(Trusted { version, hash })
    }

    /// Takes back trust in the plugin as it is now: removes the record of
    /// its `id`, `version` and folder hash. Records of its other versions or
    /// files stay, as do those of other plugins with the same `id`. `None`
    /// when there was no such record. A running step is not stopped: trust
    /// is checked when an attempt starts.
    pub fn untrust(&self, plugins_dir: &Path, id: &str) -> Result<Option<Trusted>, TrustError> {
        let (version, hash) = self.current(plugins_dir, id).map_err(TrustError::Plugin)?;
        let mut records = self.read()?;
        let before = records.trusted.len();
        records
            .trusted
            .retain(|r| !(r.id == id && r.version == version && r.hash == hash));
        if records.trusted.len() == before {
            return Ok(None);
        }
        let text = toml::to_string(&records).map_err(|e| self.err(e))?;
        write_private(&self.path, &text).map_err(|e| self.err(e))?;
        Ok(Some(Trusted { version, hash }))
    }

    /// The manifest's `version` and the folder hash.
    fn current(&self, plugins_dir: &Path, id: &str) -> Result<(String, String), String> {
        let plugin = manifest::load(plugins_dir, id)?;
        let mut cache = HashCache::load(&self.cache);
        let hash =
            folder_hash(&plugin.dir, id, &mut cache).map_err(|e| format!("plugins/{id}: {e}"))?;
        // The cache only saves time; failing to write it changes nothing.
        let _ = cache.save(&self.cache);
        Ok((plugin.manifest.version, hash))
    }
}

/// Each file's hash, with what it was taken from.
#[derive(Debug, Default, Serialize, Deserialize)]
struct HashCache {
    /// Key: `<plugin id>/<path in the folder>`.
    files: BTreeMap<String, CachedFile>,
    #[serde(skip)]
    changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedFile {
    size: u64,
    /// Modification time, nanoseconds since the Unix epoch.
    modified: u64,
    /// When the hash was taken, the same way.
    hashed: u64,
    sha256: String,
}

impl HashCache {
    /// A missing or broken cache is an empty one.
    fn load(path: &Path) -> HashCache {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) -> std::io::Result<()> {
        if !self.changed {
            return Ok(());
        }
        write_private(path, &serde_json::to_string(self).unwrap_or_default())
    }
}

fn nanos(t: SystemTime) -> u64 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos().try_into().unwrap_or(u64::MAX))
}

/// `sha256:<hex>` of the folder: of one line per file, in path order, with
/// the path (`/` between folders) and the SHA-256 of its contents; a link
/// counts with its target instead. The same folder gives the same hash on
/// every OS.
fn folder_hash(dir: &Path, id: &str, cache: &mut HashCache) -> std::io::Result<String> {
    let mut entries = Vec::new();
    walk(dir, "", &mut entries)?;
    entries.sort();
    // Forget the files that are gone.
    let prefix = format!("{id}/");
    let present: std::collections::BTreeSet<String> = entries
        .iter()
        .map(|(rel, _)| format!("{prefix}{rel}"))
        .collect();
    let before = cache.files.len();
    cache
        .files
        .retain(|k, _| !k.starts_with(&prefix) || present.contains(k));
    cache.changed |= cache.files.len() != before;

    let mut all = Sha256::new();
    for (rel, kind) in entries {
        let line = match kind {
            Kind::File => {
                let h = file_hash(&dir.join(&rel), &format!("{prefix}{rel}"), cache)?;
                format!("f\0{rel}\0{h}\n")
            }
            Kind::Link(target) => format!("l\0{rel}\0{target}\n"),
        };
        all.update(line.as_bytes());
    }
    Ok(format!("sha256:{}", hex(&all.finalize())))
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    File,
    Link(String),
}

/// Every file and link under `dir`, with paths relative to the plugin folder.
fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, Kind)>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        let meta = std::fs::symlink_metadata(entry.path())?;
        if meta.file_type().is_symlink() {
            let target = std::fs::read_link(entry.path())?;
            out.push((
                path,
                Kind::Link(target.to_string_lossy().replace('\\', "/")),
            ));
        } else if meta.is_dir() {
            walk(&entry.path(), &path, out)?;
        } else {
            out.push((path, Kind::File));
        }
    }
    Ok(())
}

/// The file's SHA-256, from the cache when its size and time are the same.
fn file_hash(path: &Path, key: &str, cache: &mut HashCache) -> std::io::Result<String> {
    let meta = std::fs::metadata(path)?;
    let size = meta.len();
    let modified = meta.modified().map(nanos).unwrap_or(0);
    if let Some(c) = cache.files.get(key) {
        let settled = c.hashed.saturating_sub(modified) >= SETTLED.as_nanos() as u64;
        if c.size == size && c.modified == modified && settled {
            return Ok(c.sha256.clone());
        }
    }
    let hashed = nanos(SystemTime::now());
    let mut file = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let sha256 = hex(&h.finalize());
    cache.files.insert(
        key.to_string(),
        CachedFile {
            size,
            modified,
            hashed,
            sha256: sha256.clone(),
        },
    );
    cache.changed = true;
    Ok(sha256)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str =
        "id = \"weather\"\nversion = \"0.1.0\"\ncommand = [\"node\", \"index.js\"]\n";

    struct Setup {
        _dir: tempfile::TempDir,
        plugins: PathBuf,
        store: TrustStore,
    }

    fn setup() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let plugins = dir.path().join("ws").join("plugins");
        let p = plugins.join("weather");
        std::fs::create_dir_all(p.join("lib")).unwrap();
        std::fs::write(p.join("thymbra-plugin.toml"), MANIFEST).unwrap();
        std::fs::write(p.join("index.js"), "main()").unwrap();
        std::fs::write(p.join("lib").join("a.js"), "a()").unwrap();
        let config = dir.path().join("config");
        let store = TrustStore::at(
            config.join(TRUST_FILE),
            config.join("plugin-hashes").join("ws.json"),
        );
        Setup {
            _dir: dir,
            plugins,
            store,
        }
    }

    fn now() -> Timestamp {
        "2026-12-15T10:00:00Z".parse().unwrap()
    }

    #[test]
    fn trust_is_bound_to_version_and_files() {
        let s = setup();
        assert_eq!(s.store.status(&s.plugins, "weather"), TrustStatus::New);
        let t = s.store.trust(&s.plugins, "weather", now()).unwrap();
        assert_eq!(t.version, "0.1.0");
        assert!(t.hash.starts_with("sha256:"), "{}", t.hash);
        assert_eq!(s.store.status(&s.plugins, "weather"), TrustStatus::Trusted);

        // Any file changes: trust again.
        let file = s.plugins.join("weather").join("lib").join("a.js");
        std::fs::write(&file, "b()").unwrap();
        assert_eq!(s.store.status(&s.plugins, "weather"), TrustStatus::Changed);
        std::fs::write(&file, "a()").unwrap();
        assert_eq!(s.store.status(&s.plugins, "weather"), TrustStatus::Trusted);
        // A new file, or a new version.
        std::fs::write(s.plugins.join("weather").join("extra.js"), "").unwrap();
        assert_eq!(s.store.status(&s.plugins, "weather"), TrustStatus::Changed);
        std::fs::remove_file(s.plugins.join("weather").join("extra.js")).unwrap();
        let m = s.plugins.join("weather").join("thymbra-plugin.toml");
        std::fs::write(&m, MANIFEST.replace("0.1.0", "0.2.0")).unwrap();
        assert_eq!(s.store.status(&s.plugins, "weather"), TrustStatus::Changed);
        // Both versions may be trusted at once.
        s.store.trust(&s.plugins, "weather", now()).unwrap();
        std::fs::write(&m, MANIFEST).unwrap();
        assert_eq!(s.store.status(&s.plugins, "weather"), TrustStatus::Trusted);
    }

    #[test]
    fn untrust_takes_back_only_the_folder_as_it_is() {
        let s = setup();
        // Nothing to take back yet.
        assert_eq!(s.store.untrust(&s.plugins, "weather").unwrap(), None);
        s.store.trust(&s.plugins, "weather", now()).unwrap();
        // Another version of it is trusted too.
        let m = s.plugins.join("weather").join("thymbra-plugin.toml");
        std::fs::write(&m, MANIFEST.replace("0.1.0", "0.2.0")).unwrap();
        s.store.trust(&s.plugins, "weather", now()).unwrap();
        std::fs::write(&m, MANIFEST).unwrap();
        assert_eq!(s.store.status(&s.plugins, "weather"), TrustStatus::Trusted);

        let gone = s.store.untrust(&s.plugins, "weather").unwrap().unwrap();
        assert_eq!(gone.version, "0.1.0");
        // A record of the same id remains, so it counts as changed.
        assert_eq!(s.store.status(&s.plugins, "weather"), TrustStatus::Changed);
        assert_eq!(s.store.untrust(&s.plugins, "weather").unwrap(), None);
        std::fs::write(&m, MANIFEST.replace("0.1.0", "0.2.0")).unwrap();
        assert_eq!(s.store.status(&s.plugins, "weather"), TrustStatus::Trusted);
        // A plugin that cannot be read cannot be untrusted.
        assert!(s.store.untrust(&s.plugins, "nothing").is_err());
    }

    #[test]
    fn broken_plugins_and_records() {
        let s = setup();
        assert!(matches!(
            s.store.status(&s.plugins, "nothing"),
            TrustStatus::Broken(e) if e.contains("plugins/nothing/thymbra-plugin.toml")
        ));
        assert!(s.store.trust(&s.plugins, "nothing", now()).is_err());
        // A records file that cannot be read trusts nothing and is kept.
        s.store.trust(&s.plugins, "weather", now()).unwrap();
        std::fs::write(&s.store.path, "not toml [").unwrap();
        assert_eq!(s.store.status(&s.plugins, "weather"), TrustStatus::New);
        assert!(s.store.trust(&s.plugins, "weather", now()).is_err());
        assert_eq!(
            std::fs::read_to_string(&s.store.path).unwrap(),
            "not toml ["
        );
    }

    #[test]
    fn the_hash_does_not_depend_on_the_cache() {
        let s = setup();
        let dir = s.plugins.join("weather");
        let mut empty = HashCache::default();
        let fresh = folder_hash(&dir, "weather", &mut empty).unwrap();
        assert_eq!(empty.files.len(), 3);
        // A cache entry is used only when the file had settled before it was
        // hashed; here it had not, so a forged entry is not believed.
        for c in empty.files.values_mut() {
            c.sha256 = "forged".into();
        }
        let again = folder_hash(&dir, "weather", &mut empty).unwrap();
        assert_eq!(fresh, again);
        // Settled entries are used: then a forged one shows.
        for c in empty.files.values_mut() {
            c.hashed = c.modified + SETTLED.as_nanos() as u64;
            c.sha256 = "forged".into();
        }
        let cached = folder_hash(&dir, "weather", &mut empty).unwrap();
        assert_ne!(fresh, cached, "the settled cache entries were used");
        // Files that are gone leave the cache.
        std::fs::remove_file(dir.join("lib").join("a.js")).unwrap();
        folder_hash(&dir, "weather", &mut empty).unwrap();
        assert!(!empty.files.contains_key("weather/lib/a.js"));
    }
}
