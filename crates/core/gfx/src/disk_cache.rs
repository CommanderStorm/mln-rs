//! What the native backends compile once and keep across processes, such as
//! a Vulkan pipeline cache's data or a D3D12 shader's DXIL, in files of a
//! directory of the user's.
//!
//! Each entry is a file that holds its key and a checksum beside its bytes.
//! A read returns the bytes only for a whole entry of the same key, so a
//! missing, truncated, corrupt or stale file is a miss. A write goes to a
//! file of its own in the same directory, then renames it over the entry, so
//! that processes reading or writing the same entry at once see either the
//! old file or the new one. Failures are logged and leave the entry as it
//! was: the cache only ever saves work.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::log_target;

/// The largest entry, header and key included, that the cache reads or
/// writes.
pub const MAX_ENTRY_BYTES: u64 = 64 << 20;

/// The first bytes of every entry.
const MAGIC: [u8; 8] = *b"MLNGPUC\0";
/// The version of the entry layout, which a change of the layout bumps.
const FORMAT_VERSION: u32 = 1;
/// The magic, the format version, the key's length (`u32`), the bytes'
/// length (`u64`) and the checksum (`u64`) of the key and the bytes, little
/// endian.
const HEADER_LEN: usize = 8 + 4 + 4 + 8 + 8;

/// Where the caches are: in the default directory (or fallback directory on
/// platforms without one) until [`set_directory`] chooses.
enum Directory {
    Default,
    Chosen(Option<PathBuf>),
}

struct DirectoryState {
    chosen: Directory,
    fallback: Option<PathBuf>,
}

static DIRECTORY: Mutex<DirectoryState> = Mutex::new(DirectoryState { chosen: Directory::Default, fallback: None });

/// Sets the directory the process keeps its caches in, or with `None` turns
/// the caches off. It applies to the caches that backends open afterwards,
/// as a new renderer or device does.
///
/// Until it is called, the caches are in an `mln-rs` directory of the
/// user's cache directory: `~/Library/Caches` on macOS, `%LOCALAPPDATA%` on
/// Windows, and `$XDG_CACHE_HOME` or `~/.cache` on other Unix systems.
/// Android and `OpenHarmony` have no such directory without the app's
/// context, so they use the fallback directory ([`set_fallback_directory`],
/// which `mln_runtime` derives from `RuntimeOptions::cache_path`) or stay off
/// until the app gives one.
pub fn set_directory(directory: Option<PathBuf>) {
    DIRECTORY.lock().chosen = Directory::Chosen(directory);
}

/// Sets a fallback cache directory used only when [`set_directory`] has not
/// been called and the platform has no user cache directory (such as Android
/// or `OpenHarmony`). `mln_runtime` calls this with a sibling directory of
/// `RuntimeOptions::cache_path` so hosts that already configure a tile cache
/// get persistent pipeline caching without an extra setting.
pub fn set_fallback_directory(directory: Option<PathBuf>) {
    DIRECTORY.lock().fallback = directory;
}

/// The directory the process keeps its caches in, if they are on: the one
/// [`set_directory`] set, else the platform default, else the fallback from
/// [`set_fallback_directory`].
#[must_use]
pub fn directory() -> Option<PathBuf> {
    let state = DIRECTORY.lock();
    match &state.chosen {
        Directory::Chosen(chosen) => chosen.clone(),
        Directory::Default => default_directory().or_else(|| state.fallback.clone()),
    }
}

fn default_directory() -> Option<PathBuf> {
    let absolute = |var: &str| std::env::var_os(var).map(PathBuf::from).filter(|path| path.is_absolute());
    let base = if cfg!(any(target_os = "android", target_env = "ohos")) {
        None
    } else if cfg!(target_os = "macos") {
        absolute("HOME").map(|home| home.join("Library").join("Caches"))
    } else if cfg!(windows) {
        absolute("LOCALAPPDATA")
    } else {
        absolute("XDG_CACHE_HOME").or_else(|| absolute("HOME").map(|home| home.join(".cache")))
    };
    base.map(|base| base.join("mln-rs"))
}

/// A directory of cache entries.
#[derive(Debug, Clone)]
pub struct DiskCache {
    directory: PathBuf,
}

impl DiskCache {
    /// The cache in `subdirectory` of the process's [`directory`], if the
    /// caches are on.
    #[must_use]
    pub fn open(subdirectory: &str) -> Option<DiskCache> {
        directory().map(|directory| DiskCache::at(directory.join(subdirectory)))
    }

    /// The cache in `directory`, made on the first write.
    #[must_use]
    pub fn at(directory: PathBuf) -> DiskCache {
        DiskCache { directory }
    }

    /// The directory the entries are in.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.directory
    }

    /// The bytes of the entry `name` if it is whole and was stored under
    /// `key`. `name` is a file name, which [`entry_name`] can make of a key.
    #[must_use]
    pub fn load(&self, name: &str, key: &[u8]) -> Option<Vec<u8>> {
        let path = self.directory.join(name);
        let entry = match read_bounded(&path) {
            Ok(entry) => entry,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
            Err(error) => {
                tracing::warn!(target: log_target::RENDER, path = %path.display(), %error, "unreadable cache entry");
                return None;
            }
        };
        match decode(entry, key) {
            Ok(bytes) => Some(bytes),
            Err(problem) => {
                tracing::debug!(target: log_target::RENDER, path = %path.display(), problem, "cache entry skipped");
                None
            }
        }
    }

    /// Stores `bytes` as the entry `name` under `key`, replacing what was
    /// there. Returns whether it did: it doesn't for an entry larger than
    /// [`MAX_ENTRY_BYTES`] or when the file system refuses.
    pub fn store(&self, name: &str, key: &[u8], bytes: &[u8]) -> bool {
        let path = self.directory.join(name);
        let Some(entry) = encode(key, bytes) else {
            tracing::debug!(
                target: log_target::RENDER,
                path = %path.display(),
                len = bytes.len(),
                "cache entry too large to store"
            );
            return false;
        };
        match self.write_atomically(name, &entry) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(target: log_target::RENDER, path = %path.display(), %error, "cache entry not stored");
                false
            }
        }
    }

    /// Writes `entry` to a file of this process's, then renames it over
    /// `name`, so that no reader sees part of it.
    fn write_atomically(&self, name: &str, entry: &[u8]) -> io::Result<()> {
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(&self.directory)?;
        // The process ID keeps processes apart and the counter threads; a
        // file left by a process that died is truncated by the next one
        // with its ID.
        let temp = self.directory.join(format!(
            ".{name}.{}.{}.tmp",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        let written = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp)
            .and_then(|mut file| file.write_all(entry))
            .and_then(|()| fs::rename(&temp, self.directory.join(name)));
        if written.is_err() {
            let _ = fs::remove_file(&temp);
        }
        written
    }
}

/// A file name for the entry of `key`, `<prefix>-<hash>.bin`. Keys that
/// share a name replace each other's entry, which a read then misses.
#[must_use]
pub fn entry_name(prefix: &str, key: &[u8]) -> String {
    format!("{prefix}-{:016x}.bin", checksum(&[key]))
}

/// Reads the file at `path` if it is no larger than [`MAX_ENTRY_BYTES`].
fn read_bounded(path: &Path) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    if len > MAX_ENTRY_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "larger than the cache's limit"));
    }
    let mut entry = Vec::with_capacity(len as usize);
    // A file that grows after the check still reads no more than the limit,
    // and then fails to decode.
    file.take(MAX_ENTRY_BYTES + 1).read_to_end(&mut entry)?;
    Ok(entry)
}

/// The entry of `bytes` under `key`, if it fits in [`MAX_ENTRY_BYTES`].
fn encode(key: &[u8], bytes: &[u8]) -> Option<Vec<u8>> {
    let len = HEADER_LEN.checked_add(key.len())?.checked_add(bytes.len())?;
    if len as u64 > MAX_ENTRY_BYTES {
        return None;
    }
    let key_len = u32::try_from(key.len()).ok()?;
    let mut entry = Vec::with_capacity(len);
    entry.extend_from_slice(&MAGIC);
    entry.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    entry.extend_from_slice(&key_len.to_le_bytes());
    entry.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
    entry.extend_from_slice(&checksum(&[key, bytes]).to_le_bytes());
    entry.extend_from_slice(key);
    entry.extend_from_slice(bytes);
    Some(entry)
}

/// The bytes of `entry`, or what is wrong with it: a header of another
/// layout, a length that isn't the entry's, another key, or a checksum that
/// doesn't match.
fn decode(mut entry: Vec<u8>, key: &[u8]) -> Result<Vec<u8>, &'static str> {
    let header = entry.get(..HEADER_LEN).ok_or("truncated header")?;
    let field = |start: usize, len: usize| {
        let mut bytes = [0; 8];
        bytes[..len].copy_from_slice(&header[start..start + len]);
        u64::from_le_bytes(bytes)
    };
    if header[..8] != MAGIC || field(8, 4) != u64::from(FORMAT_VERSION) {
        return Err("another format");
    }
    let (key_len, bytes_len, stored_checksum) = (field(12, 4) as usize, field(16, 8), field(24, 8));
    let expected_len = (HEADER_LEN as u64).saturating_add(key_len as u64).saturating_add(bytes_len);
    if expected_len != entry.len() as u64 {
        return Err("truncated or overlong");
    }
    let (stored_key, bytes) =
        entry.get(HEADER_LEN..).and_then(|rest| rest.split_at_checked(key_len)).ok_or("truncated or overlong")?;
    if stored_key != key {
        return Err("another key");
    }
    if checksum(&[stored_key, bytes]) != stored_checksum {
        return Err("checksum mismatch");
    }
    entry.drain(..HEADER_LEN + key_len);
    Ok(entry)
}

/// FNV-1a over `parts` and their lengths, a word at a time: it detects any
/// change of one word, and costs little next to reading the file. It is not
/// cryptographic.
fn checksum(parts: &[&[u8]]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    let mut mix = |word: u64| hash = (hash ^ word).wrapping_mul(PRIME);
    for part in parts {
        mix(part.len() as u64);
        let (words, rest) = part.as_chunks::<8>();
        for &word in words {
            mix(u64::from_le_bytes(word));
        }
        for &byte in rest {
            mix(u64::from(byte));
        }
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cache() -> (tempfile::TempDir, DiskCache) {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskCache::at(dir.path().join("nested").join("cache"));
        (dir, cache)
    }

    #[test]
    fn stored_entries_load_under_their_key() {
        let (_dir, cache) = cache();
        for (name, key, bytes) in
            [("a.bin", &b"key"[..], &b"some bytes"[..]), ("empty.bin", b"", b""), ("odd.bin", b"k", &[7; 8 * 3 + 5])]
        {
            assert!(cache.store(name, key, bytes), "{name}");
            assert_eq!(cache.load(name, key).as_deref(), Some(bytes), "{name}");
        }
    }

    #[test]
    fn a_store_replaces_the_entry() {
        let (_dir, cache) = cache();
        assert!(cache.store("a.bin", b"key", b"old"));
        assert!(cache.store("a.bin", b"key", b"new and longer"));
        assert_eq!(cache.load("a.bin", b"key").as_deref(), Some(&b"new and longer"[..]));
    }

    #[test]
    fn missing_entries_and_other_keys_miss() {
        let (_dir, cache) = cache();
        assert_eq!(cache.load("a.bin", b"key"), None);
        assert!(cache.store("a.bin", b"key", b"bytes"));
        assert_eq!(cache.load("a.bin", b"another key"), None);
        assert_eq!(cache.load("a.bin", b"ke"), None);
    }

    #[test]
    fn damaged_entries_miss_and_are_replaced() {
        let (_dir, cache) = cache();
        assert!(cache.store("a.bin", b"key", b"the bytes of the entry"));
        let path = cache.path().join("a.bin");
        let whole = fs::read(&path).unwrap();
        let mut flipped = whole.clone();
        *flipped.last_mut().unwrap() ^= 1;
        let mut bad_magic = whole.clone();
        bad_magic[0] ^= 1;
        let mut bad_version = whole.clone();
        bad_version[8] ^= 1;
        let mut huge_key = whole.clone();
        huge_key[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut extended = whole.clone();
        extended.push(0);
        for (case, contents) in [
            ("empty", Vec::new()),
            ("truncated header", whole[..HEADER_LEN - 1].to_vec()),
            ("truncated bytes", whole[..whole.len() - 1].to_vec()),
            ("extended", extended),
            ("flipped bit", flipped),
            ("bad magic", bad_magic),
            ("bad version", bad_version),
            ("huge key length", huge_key),
        ] {
            fs::write(&path, contents).unwrap();
            assert_eq!(cache.load("a.bin", b"key"), None, "{case}");
            assert!(cache.store("a.bin", b"key", b"fresh"), "{case}");
            assert_eq!(cache.load("a.bin", b"key").as_deref(), Some(&b"fresh"[..]), "{case}");
        }
    }

    #[test]
    fn oversized_entries_are_neither_stored_nor_read() {
        let (_dir, cache) = cache();
        let too_large = vec![0; MAX_ENTRY_BYTES as usize];
        assert!(!cache.store("a.bin", b"key", &too_large));
        assert_eq!(cache.load("a.bin", b"key"), None);

        fs::create_dir_all(cache.path()).unwrap();
        let file = File::create(cache.path().join("b.bin")).unwrap();
        file.set_len(MAX_ENTRY_BYTES + 1).unwrap();
        assert_eq!(cache.load("b.bin", b"key"), None);
    }

    #[test]
    fn stores_leave_no_temporary_files() {
        let (_dir, cache) = cache();
        assert!(cache.store("a.bin", b"key", b"one"));
        assert!(cache.store("a.bin", b"key", b"two"));
        let names: Vec<_> = fs::read_dir(cache.path()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, ["a.bin"]);
    }

    #[test]
    fn a_store_that_fails_keeps_the_entry() {
        let (_dir, cache) = cache();
        assert!(cache.store("a.bin", b"key", b"kept"));
        // A cache whose directory is a file, which can't be made.
        let blocked = DiskCache::at(cache.path().join("a.bin"));
        assert!(!blocked.store("b.bin", b"key", b"lost"));
        assert_eq!(cache.load("a.bin", b"key").as_deref(), Some(&b"kept"[..]));
    }

    #[test]
    fn concurrent_writers_and_readers_see_whole_entries() {
        let (_dir, cache) = cache();
        let entries: Vec<Vec<u8>> = (0..4u8).map(|i| vec![i; 4096 + usize::from(i)]).collect();
        std::thread::scope(|scope| {
            for bytes in &entries {
                let cache = &cache;
                scope.spawn(move || {
                    for _ in 0..50 {
                        // A platform may refuse a rename while another is
                        // under way; a refused store leaves the entry whole.
                        cache.store("shared.bin", b"key", bytes);
                    }
                });
            }
            for _ in 0..2 {
                scope.spawn(|| {
                    for _ in 0..200 {
                        if let Some(bytes) = cache.load("shared.bin", b"key") {
                            assert!(entries.contains(&bytes));
                        }
                    }
                });
            }
        });
        let last = cache.load("shared.bin", b"key").unwrap();
        assert!(entries.contains(&last));
    }

    #[test]
    fn entry_names_depend_on_the_key() {
        assert_eq!(entry_name("p", b"key"), entry_name("p", b"key"));
        assert_ne!(entry_name("p", b"key"), entry_name("p", b"kez"));
        assert!(entry_name("p", b"key").starts_with("p-"));
    }

    #[test]
    fn the_directory_follows_set_directory() {
        let dir = tempfile::tempdir().unwrap();
        let fallback = tempfile::tempdir().unwrap();
        set_fallback_directory(Some(fallback.path().to_owned()));
        // Explicit `set_directory` always wins over fallback and default.
        set_directory(Some(dir.path().to_owned()));
        assert_eq!(directory().as_deref(), Some(dir.path()));
        assert_eq!(DiskCache::open("sub").map(|cache| cache.path().to_owned()), Some(dir.path().join("sub")));
        set_directory(None);
        assert_eq!(directory(), None);
        assert!(DiskCache::open("sub").is_none());
        // With no explicit choice, fallback applies whenever the platform has no default.
        DIRECTORY.lock().chosen = Directory::Default;
        let expected = default_directory().or_else(|| Some(fallback.path().to_owned()));
        assert_eq!(directory(), expected);
        set_fallback_directory(None);
    }
}
