//! Versioned, bounds-checked binary vault metadata cache (`NTF1`).
//!
//! Stores parsed note metadata (`CachedNoteEntry`) and folder structure under
//! `<vault_root>/.notef/index.bin` with an FNV-1a payload checksum and strict
//! OOM / truncation guards so corrupt or truncated caches never panic.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{Result, VaultError};
use crate::index::{fnv1a_64, OwnedHeading, OwnedWikiLink};

/// Subdirectory inside a vault root storing NoteF metadata and cache files.
pub const CACHE_DIR_NAME: &str = ".notef";

/// Binary vault index cache filename inside [`CACHE_DIR_NAME`].
pub const CACHE_FILE_NAME: &str = "index.bin";

/// 4-byte magic header identifying NoteF binary cache v1 (`NTF1`).
pub const CACHE_MAGIC: [u8; 4] = *b"NTF1";

/// Binary cache wire format version.
pub const CACHE_VERSION: u32 = 2;

/// Maximum permitted cache file size (256 MiB) before `fs::read` to prevent OOM.
pub const MAX_CACHE_FILE_BYTES: u64 = 256 * 1024 * 1024;

const HEADER_BYTES: usize = 16;
const MAX_PREALLOC_ITEMS: usize = 4096;

const MIN_STR_WIRE_BYTES: usize = 4;
const MIN_HEADING_WIRE_BYTES: usize = 9;
const MIN_WIKILINK_WIRE_BYTES: usize = 11;
const MIN_PROP_WIRE_BYTES: usize = 8;
const MIN_ENTRY_WIRE_BYTES: usize = 52;

static CACHE_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Serialized per-note metadata stored in the `NTF1` binary vault cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CachedNoteEntry {
    /// Forward-slash-normalized vault-relative path (e.g. `"folder/note.md"`).
    pub rel_path: String,
    /// Display title (first H1 heading, frontmatter `title`, or stem fallback).
    pub title: String,
    /// 64-bit FNV-1a hash of the note content bytes.
    pub content_hash: u64,
    /// Last modification timestamp in nanoseconds since the Unix epoch.
    pub modified_ns: u64,
    /// File length in bytes on disk at the time of indexing.
    pub file_size: u64,
    /// Headings extracted from the note.
    pub headings: Vec<OwnedHeading>,
    /// Frontmatter aliases declared by the note.
    pub aliases: Vec<String>,
    /// Combined frontmatter and inline tags (without leading `#`).
    pub tags: Vec<String>,
    /// Outgoing wikilinks and embeds parsed from the note.
    pub outgoing_links: Vec<OwnedWikiLink>,
    /// Normalized YAML frontmatter properties (`(lowercase_key, values)`).
    pub properties: Vec<(String, Vec<String>)>,
}

/// Complete decoded payload of a vault's `NTF1` binary cache.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VaultCache {
    /// Vault-relative directory paths (including empty folders).
    pub dirs: Vec<String>,
    /// Cached note metadata records sorted deterministically by `rel_path`.
    pub entries: Vec<CachedNoteEntry>,
}

/// Returns the canonical path `<vault_root>/.notef/index.bin`.
#[must_use]
pub fn cache_file_path(vault_root: &Path) -> PathBuf {
    vault_root.join(CACHE_DIR_NAME).join(CACHE_FILE_NAME)
}

/// Encodes `cache` into a checksummed `NTF1` little-endian binary buffer.
pub fn encode_vault_cache(cache: &VaultCache) -> Result<Vec<u8>> {
    let dummy_path = Path::new(CACHE_FILE_NAME);
    let mut payload = Vec::with_capacity(cache.entries.len().saturating_mul(128) + 64);

    let mut dirs: Vec<&str> = cache.dirs.iter().map(String::as_str).collect();
    dirs.sort_unstable();
    dirs.dedup();
    write_u32(&mut payload, dirs.len(), dummy_path, "dir count")?;
    for dir in dirs {
        write_str(&mut payload, dir, dummy_path, "dir path")?;
    }

    let mut sorted_entries: Vec<&CachedNoteEntry> = cache.entries.iter().collect();
    sorted_entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    write_u32(
        &mut payload,
        sorted_entries.len(),
        dummy_path,
        "entry count",
    )?;

    for entry in sorted_entries {
        write_str(&mut payload, &entry.rel_path, dummy_path, "entry rel_path")?;
        write_str(&mut payload, &entry.title, dummy_path, "entry title")?;
        payload.extend_from_slice(&entry.content_hash.to_le_bytes());
        payload.extend_from_slice(&entry.modified_ns.to_le_bytes());
        payload.extend_from_slice(&entry.file_size.to_le_bytes());

        write_u32(
            &mut payload,
            entry.headings.len(),
            dummy_path,
            "heading count",
        )?;
        for h in &entry.headings {
            payload.push(h.level);
            payload.extend_from_slice(&h.line.to_le_bytes());
            write_str(&mut payload, &h.text, dummy_path, "heading text")?;
        }

        write_u32(&mut payload, entry.aliases.len(), dummy_path, "alias count")?;
        for alias in &entry.aliases {
            write_str(&mut payload, alias, dummy_path, "alias")?;
        }

        write_u32(&mut payload, entry.tags.len(), dummy_path, "tag count")?;
        for tag in &entry.tags {
            write_str(&mut payload, tag, dummy_path, "tag")?;
        }

        write_u32(
            &mut payload,
            entry.outgoing_links.len(),
            dummy_path,
            "outgoing_links count",
        )?;
        for link in &entry.outgoing_links {
            write_str(&mut payload, &link.target, dummy_path, "wikilink target")?;
            write_option_str(
                &mut payload,
                link.heading.as_deref(),
                dummy_path,
                "wikilink heading",
            )?;
            write_option_str(
                &mut payload,
                link.alias.as_deref(),
                dummy_path,
                "wikilink alias",
            )?;
            payload.push(u8::from(link.is_embed));
            payload.extend_from_slice(&link.line.to_le_bytes());
        }

        write_u32(
            &mut payload,
            entry.properties.len(),
            dummy_path,
            "property count",
        )?;
        for (key, vals) in &entry.properties {
            write_str(&mut payload, key, dummy_path, "property key")?;
            write_u32(&mut payload, vals.len(), dummy_path, "property value count")?;
            for val in vals {
                write_str(&mut payload, val, dummy_path, "property value")?;
            }
        }
    }

    let checksum = fnv1a_64(&payload);
    let mut out = Vec::with_capacity(HEADER_BYTES + payload.len());
    out.extend_from_slice(&CACHE_MAGIC);
    out.extend_from_slice(&CACHE_VERSION.to_le_bytes());
    out.extend_from_slice(&checksum.to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Decodes and validates an `NTF1` binary cache buffer.
pub fn decode_vault_cache(bytes: &[u8], path: &Path) -> Result<VaultCache> {
    decode_vault_cache_inner(bytes).map_err(|reason| VaultError::Cache {
        path: path.to_path_buf(),
        reason,
    })
}

/// Loads and validates `<vault_root>/.notef/index.bin`.
///
/// Returns `Ok(None)` when the cache file does not exist yet (cold cache miss),
/// and `Err(VaultError::Cache { .. })` when the file exists but is unreadable,
/// oversized, truncated, or fails header/checksum/UTF-8 validation.
pub fn load_vault_cache(vault_root: &Path) -> Result<Option<VaultCache>> {
    let path = cache_file_path(vault_root);
    let meta = match fs::metadata(&path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(VaultError::Cache {
                path,
                reason: format!("failed to stat cache file: {err}"),
            });
        }
    };

    if !meta.is_file() {
        return Err(VaultError::Cache {
            path,
            reason: "cache path is not a regular file".to_string(),
        });
    }

    let size = meta.len();
    if size > MAX_CACHE_FILE_BYTES {
        return Err(VaultError::Cache {
            path,
            reason: format!(
                "cache file size {size} exceeds maximum permitted {MAX_CACHE_FILE_BYTES} bytes"
            ),
        });
    }

    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(VaultError::Cache {
                path,
                reason: format!("failed to read cache file: {err}"),
            });
        }
    };

    decode_vault_cache(&bytes, &path).map(Some)
}

/// Atomically persists `cache` to `<vault_root>/.notef/index.bin` via temp file + rename.
pub fn save_vault_cache(vault_root: &Path, cache: &VaultCache) -> Result<()> {
    let final_path = cache_file_path(vault_root);
    let encoded = encode_vault_cache(cache).map_err(|err| match err {
        VaultError::Cache { reason, .. } => VaultError::Cache {
            path: final_path.clone(),
            reason,
        },
        other => other,
    })?;

    let cache_dir = vault_root.join(CACHE_DIR_NAME);
    fs::create_dir_all(&cache_dir).map_err(|err| VaultError::Cache {
        path: cache_dir.clone(),
        reason: format!("failed to create cache directory: {err}"),
    })?;

    let seq = CACHE_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{CACHE_FILE_NAME}.tmp.{}.{seq}", std::process::id());
    let tmp_path = cache_dir.join(tmp_name);

    let write_res = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(&encoded)?;
        file.flush()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(VaultError::Cache {
            path: final_path,
            reason: format!("failed to write temporary cache file: {err}"),
        });
    }

    if let Err(err) = fs::rename(&tmp_path, &final_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(VaultError::Cache {
            path: final_path,
            reason: format!("failed to replace cache file: {err}"),
        });
    }

    Ok(())
}

fn decode_vault_cache_inner(bytes: &[u8]) -> std::result::Result<VaultCache, String> {
    if bytes.len() < HEADER_BYTES {
        return Err(format!(
            "truncated cache header ({} bytes; expected at least {HEADER_BYTES})",
            bytes.len()
        ));
    }

    if bytes[0..4] != CACHE_MAGIC {
        return Err("invalid cache magic header".to_string());
    }

    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if version != CACHE_VERSION {
        return Err(format!("unsupported cache version {version}"));
    }

    let expected_checksum = u64::from_le_bytes([
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
    ]);
    let payload = &bytes[HEADER_BYTES..];
    let actual_checksum = fnv1a_64(payload);
    if actual_checksum != expected_checksum {
        return Err(format!(
            "cache checksum mismatch (expected {expected_checksum:#018x}, got {actual_checksum:#018x})"
        ));
    }

    let mut reader = ByteReader::new(payload);

    let dir_count = reader.read_vec_count(MIN_STR_WIRE_BYTES)?;
    let mut dirs = Vec::with_capacity(dir_count.min(MAX_PREALLOC_ITEMS));
    for _ in 0..dir_count {
        dirs.push(reader.read_str()?);
    }

    let entry_count = reader.read_vec_count(MIN_ENTRY_WIRE_BYTES)?;
    let mut entries = Vec::with_capacity(entry_count.min(MAX_PREALLOC_ITEMS));
    for _ in 0..entry_count {
        entries.push(read_cached_entry(&mut reader)?);
    }

    if reader.remaining() != 0 {
        return Err(format!(
            "unexpected {} trailing bytes in cache payload",
            reader.remaining()
        ));
    }

    Ok(VaultCache { dirs, entries })
}

fn read_cached_entry(reader: &mut ByteReader<'_>) -> std::result::Result<CachedNoteEntry, String> {
    let rel_path = reader.read_str()?;
    let title = reader.read_str()?;
    let content_hash = reader.read_u64()?;
    let modified_ns = reader.read_u64()?;
    let file_size = reader.read_u64()?;

    let heading_count = reader.read_vec_count(MIN_HEADING_WIRE_BYTES)?;
    let mut headings = Vec::with_capacity(heading_count.min(MAX_PREALLOC_ITEMS));
    for _ in 0..heading_count {
        let level = reader.read_u8()?;
        if !(1..=6).contains(&level) {
            return Err(format!("invalid heading level {level}"));
        }
        let line = reader.read_u32()?;
        let text = reader.read_str()?;
        headings.push(OwnedHeading { level, text, line });
    }

    let alias_count = reader.read_vec_count(MIN_STR_WIRE_BYTES)?;
    let mut aliases = Vec::with_capacity(alias_count.min(MAX_PREALLOC_ITEMS));
    for _ in 0..alias_count {
        aliases.push(reader.read_str()?);
    }

    let tag_count = reader.read_vec_count(MIN_STR_WIRE_BYTES)?;
    let mut tags = Vec::with_capacity(tag_count.min(MAX_PREALLOC_ITEMS));
    for _ in 0..tag_count {
        tags.push(reader.read_str()?);
    }

    let link_count = reader.read_vec_count(MIN_WIKILINK_WIRE_BYTES)?;
    let mut outgoing_links = Vec::with_capacity(link_count.min(MAX_PREALLOC_ITEMS));
    for _ in 0..link_count {
        let target = reader.read_str()?;
        let heading = reader.read_option_str()?;
        let alias = reader.read_option_str()?;
        let is_embed = reader.read_bool()?;
        let line = reader.read_u32()?;
        outgoing_links.push(OwnedWikiLink {
            target,
            heading,
            alias,
            is_embed,
            line,
        });
    }

    let prop_count = reader.read_vec_count(MIN_PROP_WIRE_BYTES)?;
    let mut properties = Vec::with_capacity(prop_count.min(MAX_PREALLOC_ITEMS));
    for _ in 0..prop_count {
        let key = reader.read_str()?;
        let val_count = reader.read_vec_count(MIN_STR_WIRE_BYTES)?;
        let mut vals = Vec::with_capacity(val_count.min(MAX_PREALLOC_ITEMS));
        for _ in 0..val_count {
            vals.push(reader.read_str()?);
        }
        properties.push((key, vals));
    }

    Ok(CachedNoteEntry {
        rel_path,
        title,
        content_hash,
        modified_ns,
        file_size,
        headings,
        aliases,
        tags,
        outgoing_links,
        properties,
    })
}

fn write_u32(buf: &mut Vec<u8>, value: usize, path: &Path, label: &str) -> Result<()> {
    let v = u32::try_from(value).map_err(|_| VaultError::Cache {
        path: path.to_path_buf(),
        reason: format!("{label} ({value}) exceeds u32::MAX"),
    })?;
    buf.extend_from_slice(&v.to_le_bytes());
    Ok(())
}

fn write_str(buf: &mut Vec<u8>, value: &str, path: &Path, label: &str) -> Result<()> {
    write_u32(buf, value.len(), path, label)?;
    buf.extend_from_slice(value.as_bytes());
    Ok(())
}

fn write_option_str(
    buf: &mut Vec<u8>,
    value: Option<&str>,
    path: &Path,
    label: &str,
) -> Result<()> {
    match value {
        None => buf.push(0),
        Some(s) => {
            buf.push(1);
            write_str(buf, s, path, label)?;
        }
    }
    Ok(())
}

struct ByteReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ByteReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.pos)
    }

    fn read_bytes(&mut self, len: usize) -> std::result::Result<&'a [u8], String> {
        if len > self.remaining() {
            return Err(format!(
                "unexpected EOF: needed {len} bytes, only {} remaining",
                self.remaining()
            ));
        }
        let slice = &self.bytes[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }

    fn read_u8(&mut self) -> std::result::Result<u8, String> {
        let slice = self.read_bytes(1)?;
        Ok(slice[0])
    }

    fn read_bool(&mut self) -> std::result::Result<bool, String> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            val => Err(format!("invalid bool byte {val}")),
        }
    }

    fn read_u32(&mut self) -> std::result::Result<u32, String> {
        let slice = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    fn read_u64(&mut self) -> std::result::Result<u64, String> {
        let slice = self.read_bytes(8)?;
        Ok(u64::from_le_bytes([
            slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
        ]))
    }

    fn read_str(&mut self) -> std::result::Result<String, String> {
        let len = self.read_u32()? as usize;
        let slice = self.read_bytes(len)?;
        let s = std::str::from_utf8(slice)
            .map_err(|err| format!("invalid UTF-8 string in cache: {err}"))?;
        Ok(s.to_string())
    }

    fn read_option_str(&mut self) -> std::result::Result<Option<String>, String> {
        match self.read_u8()? {
            0 => Ok(None),
            1 => self.read_str().map(Some),
            tag => Err(format!("invalid Option tag {tag}")),
        }
    }

    fn read_vec_count(&mut self, min_wire_bytes: usize) -> std::result::Result<usize, String> {
        let count = self.read_u32()? as usize;
        let min_needed = count
            .checked_mul(min_wire_bytes)
            .ok_or_else(|| format!("vector count {count} overflows capacity"))?;
        if min_needed > self.remaining() {
            return Err(format!(
                "vector count {count} requires at least {min_needed} bytes, only {} remaining",
                self.remaining()
            ));
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempVault {
        root: PathBuf,
    }

    impl TempVault {
        fn new(label: &str) -> std::io::Result<Self> {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "notef_cache_test_{label}_{}_{id}",
                std::process::id()
            ));
            fs::create_dir_all(&root)?;
            Ok(Self { root })
        }
    }

    impl Drop for TempVault {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn sample_cache() -> VaultCache {
        VaultCache {
            dirs: vec!["Empty".to_string(), "Rust-Core".to_string()],
            entries: vec![
                CachedNoteEntry {
                    rel_path: "Rust-Core/engine.md".to_string(),
                    title: "Rust Engine".to_string(),
                    content_hash: 0xDEAD_BEEF_CAFE_BABE,
                    modified_ns: 123_456_789,
                    file_size: 4096,
                    headings: vec![
                        OwnedHeading {
                            level: 1,
                            text: "Rust Engine".to_string(),
                            line: 1,
                        },
                        OwnedHeading {
                            level: 2,
                            text: "Performance".to_string(),
                            line: 12,
                        },
                    ],
                    aliases: vec!["Engine".to_string(), "Core".to_string()],
                    tags: vec!["rust".to_string(), "perf".to_string()],
                    outgoing_links: vec![
                        OwnedWikiLink {
                            target: "README".to_string(),
                            heading: Some("Overview".to_string()),
                            alias: Some("Home".to_string()),
                            is_embed: false,
                            line: 5,
                        },
                        OwnedWikiLink {
                            target: "diagram".to_string(),
                            heading: None,
                            alias: None,
                            is_embed: true,
                            line: 9,
                        },
                    ],
                    properties: vec![
                        ("status".to_string(), vec!["active".to_string()]),
                        (
                            "owners".to_string(),
                            vec!["core".to_string(), "systems".to_string()],
                        ),
                    ],
                },
                CachedNoteEntry {
                    rel_path: "README.md".to_string(),
                    title: "Home".to_string(),
                    content_hash: 0x0102_0304_0506_0708,
                    modified_ns: 987_654_321,
                    file_size: 512,
                    headings: vec![],
                    aliases: vec![],
                    tags: vec!["home".to_string()],
                    outgoing_links: vec![],
                    properties: vec![],
                },
            ],
        }
    }

    fn rechecksum(buf: &mut [u8]) {
        let checksum = fnv1a_64(&buf[HEADER_BYTES..]);
        buf[8..16].copy_from_slice(&checksum.to_le_bytes());
    }

    #[test]
    fn roundtrip_save_and_load_preserves_all_fields_deterministically() -> std::io::Result<()> {
        let vault = TempVault::new("roundtrip")?;
        let missing = load_vault_cache(&vault.root).map_err(std::io::Error::other)?;
        assert!(missing.is_none());

        let cache = sample_cache();
        save_vault_cache(&vault.root, &cache).map_err(std::io::Error::other)?;

        let loaded = load_vault_cache(&vault.root)
            .map_err(std::io::Error::other)?
            .expect("cache should exist");

        // Entries are sorted by rel_path (`README.md` before `Rust-Core/engine.md`).
        assert_eq!(loaded.dirs, vec!["Empty", "Rust-Core"]);
        assert_eq!(loaded.entries.len(), 2);
        assert_eq!(loaded.entries[0], cache.entries[1]);
        assert_eq!(loaded.entries[1], cache.entries[0]);

        // No leftover temp files in .notef
        let leftovers: Vec<_> = fs::read_dir(vault.root.join(CACHE_DIR_NAME))?
            .filter_map(std::result::Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty());
        Ok(())
    }

    #[test]
    fn rejects_corrupt_magic_version_and_checksum() {
        let cache = sample_cache();
        let valid = encode_vault_cache(&cache).expect("encode");
        let path = Path::new("index.bin");

        let mut bad_magic = valid.clone();
        bad_magic[0] = b'X';
        assert!(matches!(
            decode_vault_cache(&bad_magic, path),
            Err(VaultError::Cache { .. })
        ));

        let mut bad_ver = valid.clone();
        bad_ver[4..8].copy_from_slice(&99u32.to_le_bytes());
        assert!(matches!(
            decode_vault_cache(&bad_ver, path),
            Err(VaultError::Cache { .. })
        ));

        let mut bad_sum = valid.clone();
        bad_sum[20] ^= 0xFF;
        assert!(matches!(
            decode_vault_cache(&bad_sum, path),
            Err(VaultError::Cache { .. })
        ));
    }

    #[test]
    fn rejects_truncated_trailing_invalid_utf8_and_bogus_oom_counts() {
        let cache = sample_cache();
        let valid = encode_vault_cache(&cache).expect("encode");
        let path = Path::new("index.bin");

        // Truncated header
        assert!(matches!(
            decode_vault_cache(&valid[..10], path),
            Err(VaultError::Cache { .. })
        ));

        // Truncated payload even with recomputed checksum
        let mut truncated = valid[..valid.len() - 3].to_vec();
        rechecksum(&mut truncated);
        assert!(matches!(
            decode_vault_cache(&truncated, path),
            Err(VaultError::Cache { .. })
        ));

        // Trailing bytes even with recomputed checksum
        let mut trailing = valid.clone();
        trailing.push(0x42);
        rechecksum(&mut trailing);
        assert!(matches!(
            decode_vault_cache(&trailing, path),
            Err(VaultError::Cache { .. })
        ));

        // Bogus OOM dir count (0xFFFF_FFFF) with recomputed checksum
        let mut bogus_count = valid.clone();
        bogus_count[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        rechecksum(&mut bogus_count);
        assert!(matches!(
            decode_vault_cache(&bogus_count, path),
            Err(VaultError::Cache { .. })
        ));

        // Bogus OOM string length (0xFFFF_FFFF) with recomputed checksum
        let mut bogus_str = Vec::new();
        bogus_str.extend_from_slice(&CACHE_MAGIC);
        bogus_str.extend_from_slice(&CACHE_VERSION.to_le_bytes());
        bogus_str.extend_from_slice(&0u64.to_le_bytes());
        bogus_str.extend_from_slice(&1u32.to_le_bytes()); // 1 dir
        bogus_str.extend_from_slice(&u32::MAX.to_le_bytes()); // 4 GiB string
        bogus_str.extend_from_slice(b"abc");
        rechecksum(&mut bogus_str);
        assert!(matches!(
            decode_vault_cache(&bogus_str, path),
            Err(VaultError::Cache { .. })
        ));

        // Invalid UTF-8 inside dir string with recomputed checksum
        let mut bad_utf8 = Vec::new();
        bad_utf8.extend_from_slice(&CACHE_MAGIC);
        bad_utf8.extend_from_slice(&CACHE_VERSION.to_le_bytes());
        bad_utf8.extend_from_slice(&0u64.to_le_bytes());
        bad_utf8.extend_from_slice(&1u32.to_le_bytes()); // 1 dir
        bad_utf8.extend_from_slice(&2u32.to_le_bytes()); // len 2
        bad_utf8.extend_from_slice(&[0xFF, 0xFE]);
        bad_utf8.extend_from_slice(&0u32.to_le_bytes()); // 0 entries
        rechecksum(&mut bad_utf8);
        assert!(matches!(
            decode_vault_cache(&bad_utf8, path),
            Err(VaultError::Cache { .. })
        ));
    }

    #[test]
    fn rejects_invalid_heading_level_option_tag_and_bool() {
        let path = Path::new("index.bin");
        let base_entry = CachedNoteEntry {
            rel_path: "a.md".to_string(),
            title: "A".to_string(),
            content_hash: 1,
            modified_ns: 2,
            file_size: 3,
            headings: vec![OwnedHeading {
                level: 1,
                text: "H".to_string(),
                line: 1,
            }],
            aliases: vec![],
            tags: vec![],
            outgoing_links: vec![OwnedWikiLink {
                target: "b".to_string(),
                heading: None,
                alias: None,
                is_embed: false,
                line: 2,
            }],
            properties: vec![("status".to_string(), vec!["draft".to_string()])],
        };
        let cache = VaultCache {
            dirs: vec![],
            entries: vec![base_entry],
        };
        let valid = encode_vault_cache(&cache).expect("encode");

        // Locate heading level byte:
        // header(16) + dirs(4) + entries(4) + rel_path(4+4) + title(4+1) + hashes(24) + h_count(4) = 65
        let mut bad_level = valid.clone();
        bad_level[65] = 7;
        rechecksum(&mut bad_level);
        assert!(matches!(
            decode_vault_cache(&bad_level, path),
            Err(VaultError::Cache { .. })
        ));

        // Locate option tag for heading:
        // 65 + level(1) + line(4) + text(4+1) + aliases(4) + tags(4) + links_count(4) + target(4+1) = 92
        let mut bad_opt = valid.clone();
        bad_opt[92] = 2;
        rechecksum(&mut bad_opt);
        assert!(matches!(
            decode_vault_cache(&bad_opt, path),
            Err(VaultError::Cache { .. })
        ));

        // Locate is_embed bool byte: 92 + heading_tag(1) + alias_tag(1) = 94
        let mut bad_bool = valid;
        bad_bool[94] = 2;
        rechecksum(&mut bad_bool);
        assert!(matches!(
            decode_vault_cache(&bad_bool, path),
            Err(VaultError::Cache { .. })
        ));
    }

    #[test]
    fn v2_properties_roundtrip_and_v1_rejection() {
        let path = Path::new("index.bin");
        let cache = VaultCache {
            dirs: vec!["Projects".to_string()],
            entries: vec![CachedNoteEntry {
                rel_path: "Projects/spec.md".to_string(),
                title: "Spec".to_string(),
                content_hash: 0xCAFE_BABE,
                modified_ns: 555,
                file_size: 256,
                headings: vec![],
                aliases: vec![],
                tags: vec!["rust".to_string()],
                outgoing_links: vec![],
                properties: vec![
                    ("status".to_string(), vec!["in-progress".to_string()]),
                    (
                        "reviewers".to_string(),
                        vec!["alice".to_string(), "bob".to_string()],
                    ),
                    ("empty_list".to_string(), vec![]),
                ],
            }],
        };

        let encoded = encode_vault_cache(&cache).expect("encode v2");
        assert_eq!(
            u32::from_le_bytes([encoded[4], encoded[5], encoded[6], encoded[7]]),
            2
        );
        let decoded = decode_vault_cache(&encoded, path).expect("decode v2");
        assert_eq!(decoded, cache);

        // Explicitly reject v1 caches so VaultWorker falls back cleanly to cold scan.
        let mut v1 = encoded;
        v1[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert!(matches!(
            decode_vault_cache(&v1, path),
            Err(VaultError::Cache { .. })
        ));
    }
}
