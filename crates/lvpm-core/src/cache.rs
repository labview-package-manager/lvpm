//! The package cache: a SQLite index of every source lvpm knows, over a
//! content-addressed store of the bytes those sources served.
//!
//! A feed body is fetched once and then revalidated, never re-downloaded
//! blindly: the `sources` row keeps the `ETag`/`Last-Modified` the server last
//! gave, so a later run asks "still this one?" and a `304` costs no body. The
//! bytes themselves live under their own SHA-256, so two sources serving
//! identical content are stored once. See docs/cache-design.md.
//!
//! `local_files` is a disposable file-stat/metadata shortcut; `packages` is the
//! independent inventory of imported and downloaded archives. This module owns
//! persistence only: callers acquire and verify bytes before recording them.

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const DB_FILE: &str = "lvpm-cache.db";
const CACHE_SCHEMA_VERSION: i32 = 1;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sources (
    ref           TEXT PRIMARY KEY,
    kind          TEXT NOT NULL,
    base_url      TEXT NOT NULL,
    resolved_url  TEXT,
    etag          TEXT,
    last_modified TEXT,
    sha256        TEXT,
    fetched_at    INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS local_files (
    path TEXT PRIMARY KEY,
    size TEXT NOT NULL,
    modified TEXT NOT NULL,
    entry TEXT NOT NULL,
    sha256 TEXT
);
CREATE TABLE IF NOT EXISTS packages (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    md5 TEXT NOT NULL,
    source_kind TEXT NOT NULL,
    source_ref TEXT NOT NULL,
    display_name TEXT,
    entry TEXT NOT NULL,
    added_at INTEGER NOT NULL,
    UNIQUE(name, version, source_ref)
);
CREATE INDEX IF NOT EXISTS packages_by_sha256 ON packages(sha256);
CREATE INDEX IF NOT EXISTS packages_by_md5 ON packages(md5);";

fn has_sha256(db: &Connection) -> Result<bool> {
    Ok(db
        .prepare("PRAGMA table_info(local_files)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .iter()
        .any(|name| name == "sha256"))
}

/// Bring an older database to the current schema. The write lock is taken
/// first and the column looked for again under it: two processes that opened
/// the same old cache both saw the column missing, and only one may add it.
fn migrate(db: &Connection) -> Result<()> {
    let migration =
        rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
    if !has_sha256(&migration)? {
        migration.execute_batch("ALTER TABLE local_files ADD COLUMN sha256 TEXT")?;
    }
    let version: i32 = migration.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version < CACHE_SCHEMA_VERSION {
        migration.pragma_update(None, "user_version", CACHE_SCHEMA_VERSION)?;
    }
    Ok(migration.commit()?)
}

/// Persisted resolver metadata shared by local-file shortcuts and package rows.
/// Versions and dependency floors retain their original textual representation.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct LocalEntry {
    pub name: String,
    pub version: String,
    pub display_name: Option<String>,
    /// Dependency name and optional minimum version, interpreted by the resolver.
    pub requires: Vec<(String, Option<String>)>,
    pub lv_min: Option<f64>,
}

/// Metadata and digests for an archive independent of its original source file.
pub struct CachedPackage {
    pub entry: LocalEntry,
    pub sha256: String,
    pub md5: String,
    /// Where the import came from: a file path, or `p.vipc!/...`.
    pub source_ref: String,
}

/// What the content store holds under a digest.
#[derive(Debug)]
pub(crate) enum Stored {
    /// The bytes, which hash to the digest.
    Intact(Vec<u8>),
    /// A blob is there, and it hashes to `found_sha256` instead.
    Corrupt { found_sha256: String },
    /// Nothing is there, or the digest is not one.
    Absent,
}

/// Where a source's body came from and how to ask whether it changed.
///
/// `resolved_url` is kept apart from the `ref` it was looked up by because
/// JKI's `.ogpd` is a `301` to S3: revalidating against the redirect target
/// saves following it again on every command.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct SourceState {
    pub resolved_url: Option<String>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub sha256: Option<String>,
}

/// How an entry got into the cache (ADR 11, point 13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    /// `lvpm cache add`, or a `.vipc`'s archive: `source_kind = 'local-add-cache'`.
    Imported,
    /// A fetch from an index or feed: `source_kind = 'remote'`.
    Downloaded,
}

/// One `packages` row: what `cache list` shows and `cache remove` removes.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CacheEntry {
    pub name: String,
    pub version: String,
    pub kind: EntryKind,
    /// The file or `.vipc!/...` label it was imported from, or the URL it was downloaded from.
    pub origin: String,
    pub sha256: String,
}

impl CacheEntry {
    /// The `packages` row key, `UNIQUE(name, version, source_ref)`.
    pub fn key(&self) -> (&str, &str, &str) {
        (&self.name, &self.version, &self.origin)
    }
}

/// A count of archives and the bytes they take on disk.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct Archives {
    pub count: usize,
    pub bytes: u64,
}

/// What the cache holds, for `cache list`.
#[derive(Debug, serde::Serialize)]
pub struct Contents {
    pub entries: Vec<CacheEntry>,
    /// The distinct archives the entries refer to (by SHA-256).
    pub archives: Archives,
    /// Archives no entry refers to, and no index either: what sync kept.
    pub held_for_sync: Archives,
}

/// SQLite metadata and the SHA-256 content store under one configured directory.
pub struct Cache {
    db: Connection,
    root: PathBuf,
}

impl Cache {
    /// Open (creating as needed) the cache under `root`. Idempotent: first run
    /// builds it, every run after is a handful of no-op statements.
    /// Existing metadata-only databases gain the optional local import link;
    /// newer unsupported major schemas are rejected before use.
    pub fn open(root: &Path) -> Result<Cache> {
        std::fs::create_dir_all(root.join("tmp"))?;
        let db = Connection::open(root.join(DB_FILE))
            .with_context(|| format!("opening {}", root.join(DB_FILE).display()))?;
        let version: i32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version > CACHE_SCHEMA_VERSION {
            anyhow::bail!(
                "cache database schema version {version} is newer than lvpm supports ({CACHE_SCHEMA_VERSION}); upgrade lvpm"
            );
        }
        // WAL so a search and an install can read the cache concurrently.
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.execute_batch(SCHEMA)?;
        // Only an old cache takes the write lock to migrate: the rest open
        // without it.
        if !has_sha256(&db)? || version < CACHE_SCHEMA_VERSION {
            migrate(&db)?;
        }
        Ok(Cache {
            db,
            root: root.to_path_buf(),
        })
    }

    /// The entries, sorted by name and version, of `name` (any case) or of all
    /// packages, and the archives they and the unreferenced blobs take.
    pub fn contents(&self, name: Option<&str>) -> Result<Contents> {
        let mut statement = self.db.prepare(
            "SELECT name, version, source_kind, source_ref, sha256 FROM packages
             WHERE ?1 IS NULL OR name = ?1 COLLATE NOCASE",
        )?;
        let mut entries = statement
            .query_map(params![name], |row| {
                let kind: String = row.get(2)?;
                Ok(CacheEntry {
                    name: row.get(0)?,
                    version: row.get(1)?,
                    kind: match kind.as_str() {
                        "local-add-cache" => EntryKind::Imported,
                        _ => EntryKind::Downloaded,
                    },
                    origin: row.get(3)?,
                    sha256: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        entries.sort_by_cached_key(|e| {
            (
                e.name.to_lowercase(),
                crate::version::Version::parse(&e.version),
                e.origin.clone(),
            )
        });
        let size = |sha: &str| std::fs::metadata(self.blob_path(sha)).map_or(0, |meta| meta.len());
        let mut distinct: Vec<&str> = entries.iter().map(|e| e.sha256.as_str()).collect();
        distinct.sort_unstable();
        distinct.dedup();
        let archives = Archives {
            count: distinct.len(),
            bytes: distinct.iter().map(|sha| size(sha)).sum(),
        };
        let held_for_sync =
            self.unreferenced()?
                .iter()
                .fold(Archives::default(), |sum, (_, bytes)| Archives {
                    count: sum.count + 1,
                    bytes: sum.bytes + bytes,
                });
        Ok(Contents {
            entries,
            archives,
            held_for_sync,
        })
    }

    /// The entries of `name` (any case), of `version` only when one is given.
    pub fn find(&self, name: &str, version: Option<&str>) -> Result<Vec<CacheEntry>> {
        let wanted = version.map(crate::version::Version::parse);
        Ok(self
            .contents(Some(name))?
            .entries
            .into_iter()
            .filter(|e| {
                wanted
                    .as_ref()
                    .is_none_or(|wanted| crate::version::Version::parse(&e.version) == *wanted)
            })
            .collect())
    }

    /// Remove `entries`, then each archive no other entry refers to, and the
    /// import shortcuts that pointed at it. Returns the archives deleted.
    /// Installed packages, indexes and the manifest are not touched.
    pub fn remove_entries(&self, entries: &[CacheEntry]) -> Result<Archives> {
        // The write lock is held from here to the commit, so no package row is
        // recorded for an archive between the check below and its removal.
        // shortcut: `record` writes index-body rows without this lock, which
        // matters only if an index body is byte-identical to an archive.
        let transaction = self.write_transaction()?;
        let mut seen = std::collections::HashSet::new();
        for entry in entries.iter().filter(|e| seen.insert(e.key())) {
            let rows_deleted = transaction.execute(
                // The sha256 pins the row the plan listed: a concurrent import
                // may have replaced it since.
                "DELETE FROM packages WHERE name=?1 AND version=?2 AND source_ref=?3 AND sha256=?4",
                params![entry.name, entry.version, entry.origin, entry.sha256],
            )?;
            if rows_deleted == 0 {
                anyhow::bail!(
                    "{} {} changed in the cache while it was being removed: run the command again",
                    entry.name,
                    entry.version
                );
            }
        }
        let mut shas: Vec<&str> = entries.iter().map(|e| e.sha256.as_str()).collect();
        shas.sort_unstable();
        shas.dedup();
        let mut unreferenced = Vec::new();
        for sha in shas {
            // The same definition of "referenced" as `unreferenced()`.
            let held: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM packages WHERE sha256=?1)
                     OR EXISTS(SELECT 1 FROM sources WHERE sha256=?1)",
                params![sha],
                |row| row.get(0),
            )?;
            if !held {
                transaction.execute("DELETE FROM local_files WHERE sha256=?1", params![sha])?;
                unreferenced.push(sha);
            }
        }
        self.delete_archives(transaction, &unreferenced)
    }

    /// Remove every archive no entry and no index refers to (the ones `cache
    /// list` counts as held for sync). Returns what was deleted.
    pub fn prune(&self) -> Result<Archives> {
        // Listed under the write lock: an archive recorded since is not in it.
        let transaction = self.write_transaction()?;
        let shas: Vec<String> = self
            .unreferenced()?
            .into_iter()
            .map(|(sha, _)| sha)
            .collect();
        let shas: Vec<&str> = shas.iter().map(String::as_str).collect();
        for sha in &shas {
            transaction.execute("DELETE FROM local_files WHERE sha256=?1", params![sha])?;
        }
        self.delete_archives(transaction, &shas)
    }

    /// Delete the archives of `shas`, then commit `transaction`. Each archive
    /// is moved aside first: a failure puts them back and keeps the rows, so
    /// no entry is left without its archive.
    fn delete_archives(
        &self,
        transaction: rusqlite::Transaction<'_>,
        shas: &[&str],
    ) -> Result<Archives> {
        let mut staged: Vec<(PathBuf, PathBuf, u64)> = Vec::new();
        for sha in shas.iter().copied().filter(|sha| valid_sha256(sha)) {
            let blob = self.blob_path(sha);
            let Ok(bytes) = std::fs::metadata(&blob).map(|meta| meta.len()) else {
                continue;
            };
            let moved = self.staging_path().and_then(|aside| {
                std::fs::rename(&blob, &aside)?;
                Ok(aside)
            });
            match moved {
                Ok(aside) => staged.push((blob, aside, bytes)),
                Err(error) => {
                    restore(&staged);
                    return Err(error).with_context(|| format!("removing {}", blob.display()));
                }
            }
        }
        if let Err(error) = transaction.commit() {
            restore(&staged);
            return Err(error.into());
        }
        let mut deleted = Archives::default();
        for (_, aside, bytes) in staged {
            // A file that stays in tmp/ is not freed space.
            if std::fs::remove_file(aside).is_ok() {
                deleted.count += 1;
                deleted.bytes += bytes;
            }
        }
        Ok(deleted)
    }

    /// A write transaction that holds the database's write lock from its start.
    fn write_transaction(&self) -> Result<rusqlite::Transaction<'_>> {
        Ok(rusqlite::Transaction::new_unchecked(
            &self.db,
            rusqlite::TransactionBehavior::Immediate,
        )?)
    }

    /// A write transaction that refuses to record `sha256` when its archive is
    /// gone: `store` found it there, and `remove_entries` may have deleted it
    /// since. Fails with "run the command again".
    fn begin_record(&self, sha256: &str) -> Result<rusqlite::Transaction<'_>> {
        let transaction = self.write_transaction()?;
        if !self.blob_path(sha256).is_file() {
            anyhow::bail!(
                "the archive {sha256} was removed from the cache while it was being recorded: run the command again"
            );
        }
        Ok(transaction)
    }

    /// Every stored package archive no `packages` row and no index (`sources`
    /// row) refers to, with its size. An archive is a zip (`PK` magic): index
    /// bodies, listings and attestation bundles are text and are not counted.
    /// shortcut: a zip that is no package would count; none is stored today.
    fn unreferenced(&self) -> Result<Vec<(String, u64)>> {
        let mut statement = self.db.prepare(
            "SELECT sha256 FROM packages UNION SELECT sha256 FROM sources WHERE sha256 IS NOT NULL",
        )?;
        let referenced = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
        let mut blobs = Vec::new();
        let shards = match std::fs::read_dir(self.root.join("content").join("sha256")) {
            Ok(shards) => shards,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(blobs),
            Err(error) => return Err(error.into()),
        };
        for shard in shards {
            let shard = shard?;
            // A stray file beside the shard folders (a `.DS_Store`) is no shard.
            if !shard.file_type()?.is_dir() {
                continue;
            }
            for blob in std::fs::read_dir(shard.path())? {
                let blob = blob?;
                let sha = blob.file_name().to_string_lossy().into_owned();
                if valid_sha256(&sha) && !referenced.contains(&sha) && is_zip(&blob.path()) {
                    blobs.push((sha, blob.metadata()?.len()));
                }
            }
        }
        Ok(blobs)
    }

    /// Reuse metadata only when the absolute path, size, and modification time match.
    /// Unavailable timestamps or invalid JSON are misses; stats are not integrity
    /// checks and cannot detect replacements preserving both size and timestamp.
    pub(crate) fn local_entry(
        &self,
        path: &Path,
        metadata: &std::fs::Metadata,
    ) -> Result<Option<LocalEntry>> {
        let Some(modified) = file_modified(metadata) else {
            return Ok(None);
        };
        let entry: Option<String> = self
            .db
            .query_row(
                "SELECT entry FROM local_files WHERE path = ?1 AND size = ?2 AND modified = ?3",
                params![path.to_string_lossy(), metadata.len().to_string(), modified],
                |row| row.get(0),
            )
            .optional()?;
        Ok(entry.and_then(|entry| serde_json::from_str(&entry).ok()))
    }

    /// Replace parsed metadata and clear its import shortcut without deleting packages.
    /// No record is written when a usable modification time is unavailable.
    pub(crate) fn record_local(
        &self,
        path: &Path,
        metadata: &std::fs::Metadata,
        entry: &LocalEntry,
    ) -> Result<()> {
        let Some(modified) = file_modified(metadata) else {
            return Ok(());
        };
        self.db.execute(
            "INSERT INTO local_files (path, size, modified, entry) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(path) DO UPDATE SET size=excluded.size, modified=excluded.modified, entry=excluded.entry, sha256=NULL",
            params![path.to_string_lossy(), metadata.len().to_string(), modified, serde_json::to_string(entry)?],
        )?;
        Ok(())
    }

    /// Invalidate the original file's shortcut, leaving imported archives intact.
    pub(crate) fn forget_local(&self, path: &Path) -> Result<()> {
        self.db.execute(
            "DELETE FROM local_files WHERE path = ?1",
            params![path.to_string_lossy()],
        )?;
        Ok(())
    }

    /// Find an unchanged import with a package row and an existing blob.
    /// This fast path checks existence only; consumers must verify the blob on read.
    pub(crate) fn imported_local(
        &self,
        path: &Path,
        metadata: &std::fs::Metadata,
    ) -> Result<Option<String>> {
        let Some(modified) = file_modified(metadata) else {
            return Ok(None);
        };
        let sha: Option<String> = self
            .db
            .query_row(
                "SELECT l.sha256 FROM local_files l JOIN packages p
             ON p.source_ref=l.path AND p.sha256=l.sha256
             WHERE l.path=?1 AND l.size=?2 AND l.modified=?3",
                params![path.to_string_lossy(), metadata.len().to_string(), modified],
                |row| row.get(0),
            )
            .optional()?;
        Ok(sha.filter(|sha| valid_sha256(sha) && self.blob_path(sha).is_file()))
    }

    /// Atomically record package ownership by source path (or label) and its stat link.
    /// The caller must store the blob and compute both digests first. Package rows
    /// survive original-file deletion; missing timestamps disable the stat shortcut.
    /// `metadata` is `None` when no file backs `path` (a label), so there is no stat link.
    /// Fails when the archive was removed from the cache since `store`: run the command again.
    pub(crate) fn record_import(
        &self,
        path: &Path,
        metadata: Option<&std::fs::Metadata>,
        entry: &LocalEntry,
        sha256: &str,
        md5: &str,
    ) -> Result<()> {
        let transaction = self.begin_record(sha256)?;
        transaction.execute(
            "INSERT INTO packages (name, version, sha256, md5, source_kind, source_ref, display_name, entry, added_at)
             VALUES (?1, ?2, ?3, ?4, 'local-add-cache', ?5, ?6, ?7, ?8)
             ON CONFLICT(name, version, source_ref) DO UPDATE SET
             sha256=excluded.sha256, md5=excluded.md5, display_name=excluded.display_name,
             entry=excluded.entry, added_at=excluded.added_at",
            params![entry.name, entry.version, sha256, md5, path.to_string_lossy(), entry.display_name, serde_json::to_string(entry)?, now()],
        )?;
        if let Some(metadata) = metadata {
            if file_modified(metadata).is_none() {
                self.forget_local(path)?;
            }
            self.record_local(path, metadata, entry)?;
            transaction.execute(
                "UPDATE local_files SET sha256=?2 WHERE path=?1",
                params![path.to_string_lossy(), sha256],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Load explicitly imported metadata for resolution, without reading blob bytes.
    /// Remote downloads are excluded: their availability is still decided by feeds.
    pub(crate) fn imported_packages(&self) -> Result<Vec<CachedPackage>> {
        let mut statement = self.db.prepare(
            "SELECT entry, sha256, md5, source_ref FROM packages WHERE source_kind='local-add-cache' ORDER BY added_at DESC, rowid DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut packages = Vec::new();
        for row in rows {
            let (entry, sha256, md5, source_ref) = row?;
            packages.push(CachedPackage {
                entry: serde_json::from_str(&entry)?,
                sha256,
                md5,
                source_ref,
            });
        }
        Ok(packages)
    }

    /// Return a candidate digest only if all matching rows identify one SHA-256.
    /// Names are case-insensitive; version text and lowercase MD5 match exactly.
    /// Sources may share identical content. Zero or ambiguous matches return None;
    /// the caller must still load and verify the returned blob and advertised MD5.
    pub(crate) fn package_sha256(
        &self,
        name: &str,
        version: &str,
        md5: &str,
    ) -> Result<Option<String>> {
        let mut statement = self.db.prepare(
            "SELECT DISTINCT sha256 FROM packages WHERE name=?1 COLLATE NOCASE AND version=?2 AND md5=?3 LIMIT 2",
        )?;
        let hashes = statement
            .query_map(params![name, version, md5], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(if hashes.len() == 1 {
            hashes.into_iter().next()
        } else {
            None
        })
    }

    /// Record verified, already-stored bytes using the requested package URL as provenance.
    /// Fails when the archive was removed from the cache since `store`: run the command again.
    /// Upserts replace the current mapping for a name/version/URL; rows from other
    /// sources remain independent and can expose ambiguous legacy MD5 mappings.
    pub(crate) fn record_download(
        &self,
        entry: &LocalEntry,
        url: &str,
        sha256: &str,
        md5: &str,
    ) -> Result<()> {
        let transaction = self.begin_record(sha256)?;
        transaction.execute(
            "INSERT INTO packages (name, version, sha256, md5, source_kind, source_ref, display_name, entry, added_at)
             VALUES (?1, ?2, ?3, ?4, 'remote', ?5, ?6, ?7, ?8)
             ON CONFLICT(name, version, source_ref) DO UPDATE SET
             sha256=excluded.sha256, md5=excluded.md5, entry=excluded.entry,
             display_name=excluded.display_name, added_at=excluded.added_at",
            params![entry.name, entry.version, sha256, md5, url, entry.display_name, serde_json::to_string(entry)?, now()],
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Read HTTP validators and the feed body's digest by original source URL.
    pub(crate) fn state(&self, source: &str) -> Result<Option<SourceState>> {
        let row = self
            .db
            .query_row(
                "SELECT resolved_url, etag, last_modified, sha256 FROM sources WHERE ref = ?1",
                params![source],
                |r| {
                    Ok(SourceState {
                        resolved_url: r.get(0)?,
                        etag: r.get(1)?,
                        last_modified: r.get(2)?,
                        sha256: r.get(3)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Replace feed metadata after its body is stored, retaining the original lookup URL.
    pub(crate) fn record(
        &self,
        source: &str,
        kind: &str,
        base_url: &str,
        st: &SourceState,
    ) -> Result<()> {
        self.db.execute(
            "INSERT INTO sources (ref, kind, base_url, resolved_url, etag, last_modified, sha256, fetched_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(ref) DO UPDATE SET
                kind=excluded.kind, base_url=excluded.base_url,
                resolved_url=excluded.resolved_url, etag=excluded.etag,
                last_modified=excluded.last_modified, sha256=excluded.sha256,
                fetched_at=excluded.fetched_at",
            params![source, kind, base_url, st.resolved_url, st.etag, st.last_modified, st.sha256, now()],
        )?;
        Ok(())
    }

    /// Store bytes under their own digest and return it. Hashing first and
    /// renaming after is what makes two processes storing the same body safe.
    /// Existing blobs are verified and corruption repaired. New staging files are
    /// synced before rename; write failures propagate and staging is cleaned up.
    /// Callers must record database references only after this succeeds.
    pub(crate) fn store(&self, bytes: &[u8]) -> Result<String> {
        let sha = sha256_hex(bytes);
        let dest = self.blob_path(&sha);
        if self.load(&sha)?.is_some() {
            return Ok(sha);
        }
        std::fs::create_dir_all(dest.parent().expect("blob path has a shard dir"))?;
        let tmp = self.staging_path()?;
        let result = (|| -> Result<()> {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            if let Err(error) = std::fs::rename(&tmp, &dest)
                && self.load(&sha)?.is_none()
            {
                return Err(error).with_context(|| format!("storing blob {}", dest.display()));
            }
            Ok(())
        })();
        std::fs::remove_file(&tmp).ok();
        result?;
        Ok(sha)
    }

    /// A file named `<sha256>.json` holding `bytes`, in the staging folder.
    /// gh picks how to read a `--bundle` from its extension and refuses a
    /// file with none, which the content-addressed blob path is.
    pub(crate) fn json_file(&self, bytes: &[u8]) -> Result<PathBuf> {
        let dest = self
            .root
            .join("tmp")
            .join(format!("{}.json", sha256_hex(bytes)));
        if std::fs::read(&dest).is_ok_and(|held| held == bytes) {
            return Ok(dest);
        }
        let blob = self.blob_path(&self.store(bytes)?);
        // Never write through `dest`: it may be a link to the blob another
        // process is reading. Link (copy where a filesystem cannot link) to a
        // name of our own, so that a reader never sees half a file, and rename it
        // over `dest`.
        let staged = self.staging_path()?;
        let result = (|| -> Result<()> {
            if std::fs::hard_link(&blob, &staged).is_err() {
                std::fs::copy(&blob, &staged)
                    .with_context(|| format!("writing {}", staged.display()))?;
            }
            // A rename that loses to another process's is fine: it wrote the same bytes.
            if let Err(error) = std::fs::rename(&staged, &dest)
                && !std::fs::read(&dest).is_ok_and(|held| held == bytes)
            {
                return Err(error).with_context(|| format!("writing {}", dest.display()));
            }
            Ok(())
        })();
        std::fs::remove_file(&staged).ok();
        result?;
        Ok(dest)
    }

    /// A name no other process or thread stages under, in the staging folder.
    fn staging_path(&self) -> Result<PathBuf> {
        static NEXT_TMP: AtomicU64 = AtomicU64::new(0);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        Ok(self.root.join("tmp").join(format!(
            "{}-{stamp}-{}",
            std::process::id(),
            NEXT_TMP.fetch_add(1, Ordering::Relaxed)
        )))
    }

    /// The stored bytes for a digest, if they are there and still hash to it.
    /// Bytes that do not are a miss and are left: removing them could remove a
    /// good blob another process has just renamed into place, and `store`
    /// renames over them.
    pub(crate) fn load(&self, sha: &str) -> Result<Option<Vec<u8>>> {
        Ok(match self.lookup(sha) {
            Stored::Intact(bytes) => Some(bytes),
            Stored::Corrupt { .. } | Stored::Absent => None,
        })
    }

    /// What the store holds under a digest, told apart: a caller that must
    /// say why it has nothing can tell a blob that is not there from one that
    /// is there and wrong. Nothing is removed.
    pub(crate) fn lookup(&self, sha: &str) -> Stored {
        if !valid_sha256(sha) {
            return Stored::Absent;
        }
        let Ok(bytes) = std::fs::read(self.blob_path(sha)) else {
            return Stored::Absent;
        };
        match sha256_hex(&bytes) {
            found if found == sha => Stored::Intact(bytes),
            found => Stored::Corrupt {
                found_sha256: found,
            },
        }
    }

    pub(crate) fn blob_path(&self, sha: &str) -> PathBuf {
        self.root
            .join("content")
            .join("sha256")
            .join(&sha[..2])
            .join(sha)
    }
}

fn is_zip(path: &Path) -> bool {
    use std::io::Read;
    let mut magic = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .is_ok_and(|()| magic == *b"PK\x03\x04")
}

/// Put archives moved aside by `remove_entries` back where they were: best
/// effort, the caller is already returning the error that made it necessary.
fn restore(staged: &[(PathBuf, PathBuf, u64)]) {
    for (blob, aside, _) in staged {
        std::fs::rename(aside, blob).ok();
    }
}

fn valid_sha256(sha: &str) -> bool {
    sha.len() == 64
        && sha
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn file_modified(metadata: &std::fs::Metadata) -> Option<String> {
    metadata
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_nanos().to_string())
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    finish_hex(h)
}

/// A finished hash as lower-case hex.
pub(crate) fn finish_hex(h: Sha256) -> String {
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("lvpm-cache-test-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&p).ok();
        p
    }

    #[test]
    fn a_stored_body_comes_back_under_its_digest() {
        let root = temp_root("blobs");
        let c = Cache::open(&root).unwrap();

        let sha = c.store(b"[Self]\n").unwrap();
        assert_eq!(sha, sha256_hex(b"[Self]\n"));
        assert_eq!(c.load(&sha).unwrap().as_deref(), Some(&b"[Self]\n"[..]));
        // Storing the same bytes twice is one blob, not two.
        assert_eq!(c.store(b"[Self]\n").unwrap(), sha);

        assert!(c.load(&sha256_hex(b"never stored")).unwrap().is_none());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn the_contents_count_an_archive_once_and_split_off_what_no_entry_holds() {
        let root = temp_root("contents");
        let c = Cache::open(&root).unwrap();
        let entry = |name: &str, version: &str| LocalEntry {
            name: name.into(),
            version: version.into(),
            display_name: None,
            requires: Vec::new(),
            lv_min: None,
        };
        let shared = c.store(b"shared").unwrap();
        c.record_download(&entry("b", "10.0"), "http://feed/b", &shared, "m")
            .unwrap();
        c.record_import(Path::new("b.vip"), None, &entry("b", "9.0"), &shared, "m")
            .unwrap();
        c.record_import(Path::new("A.vip"), None, &entry("A", "1.0"), &shared, "m")
            .unwrap();
        let held = c.store(b"PK\x03\x04kept by sync").unwrap();
        // A superseded index body is text: not an archive held for sync.
        c.store(b"an old index body").unwrap();
        let body = c.store(b"an index body").unwrap();
        c.record(
            "http://feed/",
            "feed",
            "http://feed/",
            &SourceState {
                sha256: Some(body),
                ..Default::default()
            },
        )
        .unwrap();

        let all = c.contents(None).unwrap();
        let names: Vec<_> = all
            .entries
            .iter()
            .map(|e| (&*e.name, &*e.version))
            .collect();
        assert_eq!(names, [("A", "1.0"), ("b", "9.0"), ("b", "10.0")]);
        assert_eq!(all.archives, Archives { count: 1, bytes: 6 });
        assert_eq!(
            all.held_for_sync,
            Archives {
                count: 1,
                bytes: 16
            }
        );
        assert!(c.blob_path(&held).is_file());
        assert_eq!(c.contents(Some("B")).unwrap().entries.len(), 2);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn removing_entries_deletes_an_archive_only_when_no_entry_still_refers_to_it() {
        let root = temp_root("remove");
        let c = Cache::open(&root).unwrap();
        let entry = |version: &str| LocalEntry {
            name: "a".into(),
            version: version.into(),
            display_name: None,
            requires: Vec::new(),
            lv_min: None,
        };
        let shared = c.store(b"PK\x03\x04shared").unwrap();
        let own = c.store(b"PK\x03\x04own").unwrap();
        c.record_download(&entry("1.0"), "http://feed/a", &shared, "m")
            .unwrap();
        c.record_import(Path::new("a.vip"), None, &entry("1.0"), &shared, "m")
            .unwrap();
        c.record_import(Path::new("b.vip"), None, &entry("2.0"), &own, "m")
            .unwrap();

        let both = c.find("A", Some("1.0.0")).unwrap();
        assert_eq!(both.len(), 2, "any case, and 1.0 is 1.0.0");
        let one = &both[..1];
        assert_eq!(c.remove_entries(one).unwrap(), Archives::default());
        assert!(c.blob_path(&shared).is_file(), "the other entry keeps it");

        let rest = c.find("a", None).unwrap();
        let deleted = c.remove_entries(&rest).unwrap();
        assert_eq!(
            deleted,
            Archives {
                count: 2,
                bytes: (b"PK\x03\x04shared".len() + b"PK\x03\x04own".len()) as u64
            }
        );
        assert!(!c.blob_path(&shared).exists() && !c.blob_path(&own).exists());
        assert!(c.contents(None).unwrap().entries.is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn recording_refuses_an_archive_a_removal_deleted_after_it_was_stored() {
        let root = temp_root("remove-race");
        let writer = Cache::open(&root).unwrap();
        let remover = Cache::open(&root).unwrap();
        let entry = LocalEntry {
            name: "a".into(),
            version: "1.0".into(),
            display_name: None,
            requires: Vec::new(),
            lv_min: None,
        };
        let sha = writer.store(b"PKbytes").unwrap();
        remover
            .record_import(Path::new("a.vip"), None, &entry, &sha, "m")
            .unwrap();
        // The writer stored the same bytes (found them there) before this removal.
        let removed = remover.find("a", None).unwrap();
        assert_eq!(remover.remove_entries(&removed).unwrap().count, 1);

        let error = writer
            .record_download(&entry, "http://feed/a", &sha, "m")
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("was removed from the cache"),
            "{error:#}"
        );
        let error = writer
            .record_import(Path::new("a.vip"), None, &entry, &sha, "m")
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("was removed from the cache"),
            "{error:#}"
        );
        assert!(writer.contents(None).unwrap().entries.is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn removing_an_entry_that_changed_since_it_was_listed_removes_nothing() {
        let root = temp_root("remove-stale");
        let c = Cache::open(&root).unwrap();
        let entry = LocalEntry {
            name: "a".into(),
            version: "1.0".into(),
            display_name: None,
            requires: Vec::new(),
            lv_min: None,
        };
        let first = c.store(b"PKfirst").unwrap();
        let second = c.store(b"PKsecond").unwrap();
        c.record_import(Path::new("a.vip"), None, &entry, &first, "m")
            .unwrap();
        c.record_import(Path::new("b.vip"), None, &entry, &second, "m")
            .unwrap();
        let listed = c.find("a", None).unwrap();
        assert_eq!(listed.len(), 2);
        // Another process imports a different archive under the LAST entry's key,
        // so the first row is already deleted when the stale one is met.
        c.record_import(Path::new("b.vip"), None, &entry, &first, "m")
            .unwrap();

        let error = c.remove_entries(&listed).unwrap_err();
        assert!(
            format!("{error:#}").contains("changed in the cache"),
            "{error:#}"
        );
        assert_eq!(c.find("a", None).unwrap().len(), 2, "rolled back");
        assert!(c.blob_path(&first).is_file() && c.blob_path(&second).is_file());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn an_archive_an_index_refers_to_survives_and_a_duplicate_entry_is_removed_once() {
        let root = temp_root("remove-sources");
        let c = Cache::open(&root).unwrap();
        let entry = LocalEntry {
            name: "a".into(),
            version: "1.0".into(),
            display_name: None,
            requires: Vec::new(),
            lv_min: None,
        };
        let sha = c.store(b"PK\x03\x04indexed").unwrap();
        c.record_import(Path::new("a.vip"), None, &entry, &sha, "m")
            .unwrap();
        c.db.execute(
            "INSERT INTO sources (ref, kind, base_url, sha256, fetched_at) VALUES ('feed', 'x', 'http://feed', ?1, 0)",
            params![sha],
        )
        .unwrap();

        let listed = c.find("a", None).unwrap();
        let twice = [listed[0].clone(), listed[0].clone()];
        assert_eq!(c.remove_entries(&twice).unwrap(), Archives::default());
        assert!(c.blob_path(&sha).is_file(), "an index still refers to it");
        assert!(c.find("a", None).unwrap().is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn pruning_deletes_only_the_archives_nothing_refers_to() {
        let root = temp_root("prune");
        let c = Cache::open(&root).unwrap();
        let entry = LocalEntry {
            name: "a".into(),
            version: "1.0".into(),
            display_name: None,
            requires: Vec::new(),
            lv_min: None,
        };
        let kept = c.store(b"PK\x03\x04kept").unwrap();
        let indexed = c.store(b"PK\x03\x04indexed").unwrap();
        let held = c.store(b"PK\x03\x04held").unwrap();
        let text = c.store(b"not a zip").unwrap();
        std::fs::write(root.join("content").join("sha256").join(".DS_Store"), b"x").unwrap();
        c.record_import(Path::new("a.vip"), None, &entry, &kept, "m")
            .unwrap();
        c.db.execute(
            "INSERT INTO sources (ref, kind, base_url, sha256, fetched_at) VALUES ('feed', 'x', 'http://feed', ?1, 0)",
            params![indexed],
        )
        .unwrap();

        c.db.execute(
            "INSERT INTO local_files (path, size, modified, entry, sha256) VALUES ('h.vip', '1', '1', '{}', ?1)",
            params![held],
        )
        .unwrap();

        let deleted = c.prune().unwrap();
        let rows: i64 =
            c.db.query_row(
                "SELECT COUNT(*) FROM local_files WHERE sha256=?1",
                params![held],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(rows, 0, "the shortcut to a pruned archive goes with it");
        assert_eq!(
            deleted,
            Archives {
                count: 1,
                bytes: b"PK\x03\x04held".len() as u64
            }
        );
        assert!(!c.blob_path(&held).exists());
        assert!(c.blob_path(&kept).is_file() && c.blob_path(&indexed).is_file());
        assert!(
            c.blob_path(&text).is_file(),
            "an index body is not an archive"
        );
        assert_eq!(c.prune().unwrap(), Archives::default(), "nothing left");
        assert_eq!(c.find("a", None).unwrap().len(), 1);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_corrupted_blob_reads_as_a_miss() {
        let root = temp_root("corrupt");
        let c = Cache::open(&root).unwrap();

        let sha = c.store(b"original").unwrap();
        std::fs::write(c.blob_path(&sha), b"tampered").unwrap();
        assert!(
            c.load(&sha).unwrap().is_none(),
            "bytes that do not hash to their name are not trusted"
        );
        assert!(
            c.blob_path(&sha).is_file(),
            "a miss leaves the file: it may have been replaced by now"
        );
        assert_eq!(c.store(b"original").unwrap(), sha, "store replaces it");
        assert!(c.load(&sha).unwrap().is_some());
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn two_threads_making_the_same_json_file_leave_the_blob_whole() {
        let root = temp_root("json-file-race");
        let cache = Cache::open(&root).unwrap();
        for round in 0..200 {
            let bytes = format!("{{\"round\": {round}}}").into_bytes();
            let gate = std::sync::Barrier::new(2);
            let paths: Vec<PathBuf> = std::thread::scope(|scope| {
                // Two processes, as two caches on one folder: a `Cache` is not `Sync`.
                let workers: Vec<_> = (0..2)
                    .map(|_| {
                        scope.spawn(|| {
                            let cache = Cache::open(&root).unwrap();
                            gate.wait();
                            cache.json_file(&bytes).unwrap()
                        })
                    })
                    .collect();
                workers.into_iter().map(|w| w.join().unwrap()).collect()
            });
            for path in paths {
                assert_eq!(std::fs::read(path).unwrap(), bytes, "round {round}");
            }
            let sha = sha256_hex(&bytes);
            assert!(
                matches!(cache.lookup(&sha), Stored::Intact(_)),
                "round {round}: the shared blob was truncated"
            );
        }
        drop(cache);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_lookup_tells_a_blob_that_is_wrong_from_one_that_is_not_there() {
        let root = temp_root("lookup");
        let c = Cache::open(&root).unwrap();
        let sha = c.store(b"original").unwrap();
        assert!(matches!(c.lookup(&sha), Stored::Intact(bytes) if bytes == b"original"));
        assert!(matches!(
            c.lookup(&sha256_hex(b"never stored")),
            Stored::Absent
        ));
        assert!(matches!(c.lookup("not a digest"), Stored::Absent));

        std::fs::write(c.blob_path(&sha), b"tampered").unwrap();
        assert!(matches!(
            c.lookup(&sha),
            Stored::Corrupt { found_sha256 } if found_sha256 == sha256_hex(b"tampered")
        ));
        assert!(
            c.blob_path(&sha).is_file(),
            "a lookup leaves the blob where it is"
        );
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn an_existing_metadata_database_gains_the_import_column() {
        let root = temp_root("local-migration");
        std::fs::create_dir_all(&root).unwrap();
        let db = Connection::open(root.join(DB_FILE)).unwrap();
        db.execute_batch("CREATE TABLE local_files (path TEXT PRIMARY KEY, size TEXT NOT NULL, modified TEXT NOT NULL, entry TEXT NOT NULL);
            INSERT INTO local_files VALUES ('old.vip', '12', '34', '{}'); PRAGMA user_version=1;").unwrap();
        drop(db);
        let cache = Cache::open(&root).unwrap();
        let (size, sha): (String, Option<String>) = cache
            .db
            .query_row(
                "SELECT size, sha256 FROM local_files WHERE path='old.vip'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(size, "12");
        assert!(sha.is_none());
        drop(cache);
        std::fs::remove_dir_all(root).ok();
    }

    /// A cache from before the import column. It is in WAL mode already, as
    /// every cache lvpm made is, so opening it does not switch the mode.
    fn old_cache(name: &str) -> PathBuf {
        let root = temp_root(name);
        std::fs::create_dir_all(&root).unwrap();
        Connection::open(root.join(DB_FILE))
            .unwrap()
            .execute_batch(
                "PRAGMA journal_mode=WAL;
                 CREATE TABLE local_files (path TEXT PRIMARY KEY, size TEXT NOT NULL, modified TEXT NOT NULL, entry TEXT NOT NULL);
                 PRAGMA user_version=1;",
            )
            .unwrap();
        root
    }

    #[test]
    fn a_migration_that_finds_the_column_already_added_by_another_process_is_fine() {
        let root = old_cache("migration-twice");
        let db = Connection::open(root.join(DB_FILE)).unwrap();
        // Both openers saw the column missing; the second runs after the first.
        migrate(&db).unwrap();
        migrate(&db).unwrap();
        assert!(has_sha256(&db).unwrap());
        drop(db);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn many_processes_opening_an_old_cache_at_once_all_open_it() {
        let root = old_cache("migration-race");
        let gate = std::sync::Barrier::new(8);
        let opened: Vec<Result<()>> = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        gate.wait();
                        Cache::open(&root).map(drop)
                    })
                })
                .collect();
            workers.into_iter().map(|w| w.join().unwrap()).collect()
        });
        for open in opened {
            open.unwrap();
        }
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_failed_blob_rename_is_reported_and_staging_is_cleaned() {
        let root = temp_root("rename-failure");
        let cache = Cache::open(&root).unwrap();
        let bytes = b"cannot replace a directory";
        std::fs::create_dir_all(cache.blob_path(&sha256_hex(bytes))).unwrap();
        assert!(cache.store(bytes).is_err());
        assert_eq!(std::fs::read_dir(root.join("tmp")).unwrap().count(), 0);
        drop(cache);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn storing_repairs_corrupt_content_and_invalid_hashes_are_misses() {
        let root = temp_root("repair");
        let cache = Cache::open(&root).unwrap();
        let sha = cache.store(b"correct").unwrap();
        std::fs::write(cache.blob_path(&sha), b"wrong").unwrap();
        assert_eq!(cache.store(b"correct").unwrap(), sha);
        assert_eq!(cache.load(&sha).unwrap().unwrap(), b"correct");
        assert!(cache.load("").unwrap().is_none());
        assert!(cache.load(&"../".repeat(22)).unwrap().is_none());
        drop(cache);
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_source_keeps_its_validators_and_the_newest_fetch_wins() {
        let root = temp_root("sources");
        let c = Cache::open(&root).unwrap();
        let url = "http://example.test/index.vipr";

        assert!(c.state(url).unwrap().is_none());

        let first = SourceState {
            resolved_url: Some("http://cdn.example.test/index.vipr".into()),
            etag: Some("\"aaa\"".into()),
            last_modified: Some("Mon, 01 Jan 2024 00:00:00 GMT".into()),
            sha256: Some(c.store(b"body one").unwrap()),
        };
        c.record(url, "remote", "http://example.test/", &first)
            .unwrap();
        assert_eq!(c.state(url).unwrap().as_ref(), Some(&first));

        let second = SourceState {
            etag: Some("\"bbb\"".into()),
            ..first
        };
        c.record(url, "remote", "http://example.test/", &second)
            .unwrap();
        assert_eq!(c.state(url).unwrap().as_ref(), Some(&second));

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn opening_an_existing_cache_again_keeps_what_is_in_it() {
        let root = temp_root("reopen");
        let st = SourceState {
            sha256: Some("f".repeat(64)),
            ..SourceState::default()
        };
        Cache::open(&root)
            .unwrap()
            .record("dir", "local", "dir", &st)
            .unwrap();

        assert_eq!(Cache::open(&root).unwrap().state("dir").unwrap(), Some(st));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn opening_a_cache_records_the_schema_version() {
        let root = temp_root("version");
        let c = Cache::open(&root).unwrap();
        let version: i32 =
            c.db.pragma_query_value(None, "user_version", |row| row.get(0))
                .unwrap();
        assert_eq!(version, CACHE_SCHEMA_VERSION);
        drop(c);

        let db = Connection::open(root.join(DB_FILE)).unwrap();
        let version: i32 = db
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, CACHE_SCHEMA_VERSION);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn opening_a_newer_cache_schema_fails_before_use() {
        let root = temp_root("newer-version");
        std::fs::create_dir_all(&root).unwrap();
        let db = Connection::open(root.join(DB_FILE)).unwrap();
        db.pragma_update(None, "user_version", CACHE_SCHEMA_VERSION + 1)
            .unwrap();
        drop(db);

        let error = match Cache::open(&root) {
            Ok(_) => panic!("a newer schema must not open"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("newer than lvpm supports"));
        std::fs::remove_dir_all(&root).ok();
    }
}
