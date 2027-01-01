use std::io::SeekFrom;
use std::path::{Component, Path, PathBuf};

use bytes::Bytes;
use futures_util::Stream;
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::fs::{self, File, OpenOptions};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use uuid::Uuid;

/// Buffer size for streaming file reads and block concatenation (64 KiB).
pub const STREAM_BUFFER_BYTES: usize = 64 * 1024;

/// Errors returned by NVMe cache blob storage operations.
#[derive(Debug, Error)]
pub enum CacheStorageError {
    #[error("invalid storage path: {0}")]
    InvalidStoragePath(String),
    #[error("invalid block list XML: {0}")]
    InvalidBlockList(String),
    #[error("missing staged block `{0}`")]
    MissingStagedBlock(String),
    #[error("no staged upload found for entry")]
    MissingStagedUpload,
    #[error("invalid byte range: {0}")]
    InvalidRange(String),
    #[error("range not satisfiable for file of size {file_size}")]
    RangeNotSatisfiable { file_size: u64 },
    #[error("blob file not found")]
    BlobNotFound,
    #[error("upload stream error: {0}")]
    Stream(String),
    #[error("cache storage I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Parsed single byte range (`start..=end`) inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

impl ByteRange {
    #[must_use]
    pub const fn length(self) -> u64 {
        self.end.saturating_sub(self.start).saturating_add(1)
    }
}

/// Parsed `Content-Range: bytes <start>-<end>/*` header for v1 chunked `PATCH` uploads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRange {
    pub start: u64,
    pub end: u64,
}

impl ContentRange {
    #[must_use]
    pub const fn expected_length(self) -> u64 {
        self.end.saturating_sub(self.start).saturating_add(1)
    }
}

/// On-disk NVMe blob and staging storage manager.
///
/// All paths are derived strictly from opaque UUIDs (`blobs/<uuid>.blob`, `staging/<uuid>/`),
/// never from user-supplied `cache_key` or `cache_version` strings.
#[derive(Clone, Debug)]
pub struct CacheStorage {
    root: PathBuf,
    blobs_dir: PathBuf,
    staging_dir: PathBuf,
}

impl CacheStorage {
    #[must_use]
    pub fn new(root: PathBuf) -> Self {
        let blobs_dir = root.join("blobs");
        let staging_dir = root.join("staging");
        Self {
            root,
            blobs_dir,
            staging_dir,
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn blobs_dir(&self) -> &Path {
        &self.blobs_dir
    }

    #[must_use]
    pub fn staging_dir(&self) -> &Path {
        &self.staging_dir
    }

    /// Ensure `blobs/` and `staging/` directories exist on disk.
    pub async fn ensure_directories(&self) -> Result<(), CacheStorageError> {
        fs::create_dir_all(&self.blobs_dir).await?;
        fs::create_dir_all(&self.staging_dir).await?;
        Ok(())
    }

    /// Allocate a fresh opaque relative storage path (`blobs/<uuid>.blob`) for a new cache entry.
    #[must_use]
    pub fn allocate_storage_path() -> String {
        format!("blobs/{}.blob", Uuid::new_v4())
    }

    /// Extract the opaque entry UUID stem from a validated `storage_path` (`blobs/<uuid>.blob`).
    pub fn entry_stem_from_storage_path(storage_path: &str) -> Result<String, CacheStorageError> {
        let normalized = validate_relative_blob_path(storage_path)?;
        let stem = normalized
            .strip_prefix("blobs/")
            .and_then(|rest| rest.strip_suffix(".blob"))
            .ok_or_else(|| CacheStorageError::InvalidStoragePath(storage_path.to_owned()))?;
        if stem.is_empty() || stem.contains('/') || stem.contains('\\') || stem.contains("..") {
            return Err(CacheStorageError::InvalidStoragePath(storage_path.to_owned()));
        }
        Ok(stem.to_owned())
    }

    /// Resolve a validated relative `storage_path` to its final absolute blob path under `blobs/`.
    pub fn resolve_blob_path(&self, storage_path: &str) -> Result<PathBuf, CacheStorageError> {
        let stem = Self::entry_stem_from_storage_path(storage_path)?;
        Ok(self.blobs_dir.join(format!("{stem}.blob")))
    }

    /// Resolve the per-entry staging directory (`staging/<uuid>`) on the same filesystem as `blobs/`.
    pub fn resolve_staging_dir(&self, storage_path: &str) -> Result<PathBuf, CacheStorageError> {
        let stem = Self::entry_stem_from_storage_path(storage_path)?;
        Ok(self.staging_dir.join(stem))
    }

    /// Stream an incoming single-`PUT` body directly to `<staging>/<uuid>/single.part` in O(1) RAM.
    pub async fn write_single_put<S, E>(&self, storage_path: &str, stream: S) -> Result<u64, CacheStorageError>
    where
        S: Stream<Item = Result<Bytes, E>> + Unpin,
        E: std::fmt::Display,
    {
        self.ensure_directories().await?;
        let dir = self.resolve_staging_dir(storage_path)?;
        fs::create_dir_all(&dir).await?;
        let target = dir.join("single.part");
        let mut file = File::create(&target).await?;
        let written = stream_to_file(&mut file, stream).await?;
        file.sync_all().await?;
        Ok(written)
    }

    /// Stream an Azure Block Blob staged block (`PUT ?comp=block&blockid=<id>`) into
    /// `<staging>/<uuid>/blocks/<sha256(blockid)>.part` in O(1) RAM.
    pub async fn write_staged_block<S, E>(
        &self,
        storage_path: &str,
        block_id: &str,
        stream: S,
    ) -> Result<u64, CacheStorageError>
    where
        S: Stream<Item = Result<Bytes, E>> + Unpin,
        E: std::fmt::Display,
    {
        if block_id.is_empty() {
            return Err(CacheStorageError::InvalidBlockList("empty blockid".to_owned()));
        }
        self.ensure_directories().await?;
        let blocks_dir = self.resolve_staging_dir(storage_path)?.join("blocks");
        fs::create_dir_all(&blocks_dir).await?;
        let target = blocks_dir.join(block_filename(block_id));
        let mut file = File::create(&target).await?;
        let written = stream_to_file(&mut file, stream).await?;
        file.sync_all().await?;
        Ok(written)
    }

    /// Assemble staged blocks referenced by an Azure Block Blob XML `<BlockList>` into
    /// `<staging>/<uuid>/assembled.part` using bounded-memory streaming I/O.
    pub async fn assemble_block_list(&self, storage_path: &str, xml_body: &str) -> Result<u64, CacheStorageError> {
        let block_ids = parse_block_list_xml(xml_body)?;
        self.ensure_directories().await?;
        let dir = self.resolve_staging_dir(storage_path)?;
        let blocks_dir = dir.join("blocks");
        fs::create_dir_all(&dir).await?;

        let assembled_path = dir.join("assembled.part");
        let mut out = File::create(&assembled_path).await?;
        let mut total_bytes: u64 = 0;

        for block_id in &block_ids {
            let block_path = blocks_dir.join(block_filename(block_id));
            let mut block_file = match File::open(&block_path).await {
                Ok(file) => file,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Err(CacheStorageError::MissingStagedBlock(block_id.clone()));
                }
                Err(err) => return Err(CacheStorageError::Io(err)),
            };
            let copied = tokio::io::copy(&mut block_file, &mut out).await?;
            total_bytes = total_bytes.saturating_add(copied);
        }

        out.sync_all().await?;
        Ok(total_bytes)
    }

    /// Stream a v1 chunked `PATCH` upload into `<staging>/<uuid>/v1.part` at `range.start` in O(1) RAM.
    pub async fn write_v1_chunk<S, E>(
        &self,
        storage_path: &str,
        range: ContentRange,
        stream: S,
    ) -> Result<u64, CacheStorageError>
    where
        S: Stream<Item = Result<Bytes, E>> + Unpin,
        E: std::fmt::Display,
    {
        self.ensure_directories().await?;
        let dir = self.resolve_staging_dir(storage_path)?;
        fs::create_dir_all(&dir).await?;
        let target = dir.join("v1.part");

        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&target)
            .await?;
        file.seek(SeekFrom::Start(range.start)).await?;
        let written = stream_to_file(&mut file, stream).await?;
        file.flush().await?;
        Ok(written)
    }

    /// Return the current byte length of the staged upload file if one exists.
    pub async fn staged_blob_size(&self, storage_path: &str) -> Result<Option<u64>, CacheStorageError> {
        let dir = self.resolve_staging_dir(storage_path)?;
        for path in [dir.join("assembled.part"), dir.join("single.part"), dir.join("v1.part")] {
            if let Ok(meta) = fs::metadata(&path).await
                && meta.is_file()
            {
                return Ok(Some(meta.len()));
            }
        }
        Ok(None)
    }

    /// Fsync the staged blob (`assembled.part`, `single.part`, or `v1.part`) and atomically `rename`
    /// it into `<blobs>/<uuid>.blob`, then remove the staging directory.
    ///
    /// Returns the finalized blob size in bytes.
    pub async fn commit_staged_blob(&self, storage_path: &str) -> Result<u64, CacheStorageError> {
        self.ensure_directories().await?;
        let dir = self.resolve_staging_dir(storage_path)?;
        let final_path = self.resolve_blob_path(storage_path)?;

        let mut candidate = None;
        for path in [dir.join("assembled.part"), dir.join("single.part"), dir.join("v1.part")] {
            if fs::metadata(&path).await.is_ok_and(|meta| meta.is_file()) {
                candidate = Some(path);
                break;
            }
        }

        let Some(staged_file) = candidate else {
            // Idempotency guard: if the final blob is already in place, report its size.
            if let Ok(meta) = fs::metadata(&final_path).await {
                return Ok(meta.len());
            }
            return Err(CacheStorageError::MissingStagedUpload);
        };

        // Ensure durability before atomic rename.
        let file = OpenOptions::new().write(true).open(&staged_file).await?;
        file.sync_all().await?;
        let size_bytes = file.metadata().await?.len();
        drop(file);

        fs::rename(&staged_file, &final_path).await?;
        let _ = fs::remove_dir_all(&dir).await;
        Ok(size_bytes)
    }

    /// Open a committed blob file and return `(file, total_size_bytes)`.
    pub async fn open_blob(&self, storage_path: &str) -> Result<(File, u64), CacheStorageError> {
        let path = self.resolve_blob_path(storage_path)?;
        let file = match File::open(&path).await {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Err(CacheStorageError::BlobNotFound),
            Err(err) => return Err(CacheStorageError::Io(err)),
        };
        let meta = file.metadata().await?;
        Ok((file, meta.len()))
    }

    /// Return the on-disk size of a committed blob without opening a stream.
    pub async fn blob_size(&self, storage_path: &str) -> Result<u64, CacheStorageError> {
        let path = self.resolve_blob_path(storage_path)?;
        match fs::metadata(&path).await {
            Ok(meta) if meta.is_file() => Ok(meta.len()),
            Ok(_) => Err(CacheStorageError::BlobNotFound),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(CacheStorageError::BlobNotFound),
            Err(err) => Err(CacheStorageError::Io(err)),
        }
    }

    /// Check whether a committed blob exists on disk.
    pub async fn blob_exists(&self, storage_path: &str) -> bool {
        self.blob_size(storage_path).await.is_ok()
    }

    /// Unlink a committed blob file (safe while concurrent `GET` readers hold open file descriptors).
    pub async fn remove_blob(&self, storage_path: &str) -> Result<bool, CacheStorageError> {
        let path = self.resolve_blob_path(storage_path)?;
        match fs::remove_file(&path).await {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(CacheStorageError::Io(err)),
        }
    }

    /// Remove a staging directory for a pending or expired entry.
    pub async fn remove_staging_dir(&self, storage_path: &str) -> Result<bool, CacheStorageError> {
        let dir = self.resolve_staging_dir(storage_path)?;
        match fs::remove_dir_all(&dir).await {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(CacheStorageError::Io(err)),
        }
    }
}

async fn stream_to_file<S, E>(file: &mut File, mut stream: S) -> Result<u64, CacheStorageError>
where
    S: Stream<Item = Result<Bytes, E>> + Unpin,
    E: std::fmt::Display,
{
    use futures_util::StreamExt;

    let mut total: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|err| CacheStorageError::Stream(err.to_string()))?;
        if !bytes.is_empty() {
            file.write_all(&bytes).await?;
            total = total.saturating_add(u64::try_from(bytes.len()).unwrap_or(0));
        }
    }
    Ok(total)
}

fn validate_relative_blob_path(storage_path: &str) -> Result<&str, CacheStorageError> {
    let path = Path::new(storage_path);
    if path.is_absolute() {
        return Err(CacheStorageError::InvalidStoragePath(storage_path.to_owned()));
    }
    for component in path.components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(CacheStorageError::InvalidStoragePath(storage_path.to_owned()));
        }
    }
    Ok(storage_path)
}

fn block_filename(block_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(block_id.as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("block_{digest}.part")
}

/// Parse an Azure Block Blob `<BlockList>` XML document into an ordered list of block IDs.
///
/// Supports `<Latest>`, `<Uncommitted>`, and `<Committed>` elements in document order.
pub fn parse_block_list_xml(xml: &str) -> Result<Vec<String>, CacheStorageError> {
    let mut blocks = Vec::new();
    let mut rest = xml;

    while let Some(open_idx) = rest.find('<') {
        rest = &rest[open_idx + 1..];
        let Some(close_idx) = rest.find('>') else {
            return Err(CacheStorageError::InvalidBlockList("unterminated XML tag".to_owned()));
        };
        let tag_content = rest[..close_idx].trim();
        rest = &rest[close_idx + 1..];

        // Ignore declarations (`<?xml ...?>`), comments (`<!-- ... -->`), closing tags, and wrapper tags.
        if tag_content.starts_with('?')
            || tag_content.starts_with('!')
            || tag_content.starts_with('/')
            || tag_content.ends_with('/')
        {
            continue;
        }

        let tag_name = tag_content.split_whitespace().next().unwrap_or("");
        if matches!(tag_name, "Latest" | "Uncommitted" | "Committed") {
            let close_tag = format!("</{tag_name}>");
            let Some(end_idx) = rest.find(&close_tag) else {
                return Err(CacheStorageError::InvalidBlockList(format!(
                    "missing closing tag `{close_tag}`"
                )));
            };
            let value = rest[..end_idx].trim();
            if value.is_empty() {
                return Err(CacheStorageError::InvalidBlockList(format!(
                    "empty `<{tag_name}>` element"
                )));
            }
            blocks.push(value.to_owned());
            rest = &rest[end_idx + close_tag.len()..];
        }
    }

    if blocks.is_empty() {
        return Err(CacheStorageError::InvalidBlockList(
            "block list contains no block entries".to_owned(),
        ));
    }

    Ok(blocks)
}

/// Parse an HTTP `Range` header for a single byte range against a file of `file_size` bytes.
pub fn parse_single_byte_range(header_value: &str, file_size: u64) -> Result<ByteRange, CacheStorageError> {
    let trimmed = header_value.trim();
    let Some(spec) = trimmed.strip_prefix("bytes=") else {
        return Err(CacheStorageError::InvalidRange(trimmed.to_owned()));
    };
    let spec = spec.trim();
    if spec.is_empty() || spec.contains(',') {
        return Err(CacheStorageError::RangeNotSatisfiable { file_size });
    }
    if file_size == 0 {
        return Err(CacheStorageError::RangeNotSatisfiable { file_size });
    }

    let Some((start_str, end_str)) = spec.split_once('-') else {
        return Err(CacheStorageError::InvalidRange(trimmed.to_owned()));
    };
    let start_str = start_str.trim();
    let end_str = end_str.trim();

    if start_str.is_empty() {
        // Suffix range: `bytes=-N`
        let suffix: u64 = end_str
            .parse()
            .map_err(|_| CacheStorageError::InvalidRange(trimmed.to_owned()))?;
        if suffix == 0 {
            return Err(CacheStorageError::RangeNotSatisfiable { file_size });
        }
        let start = file_size.saturating_sub(suffix);
        return Ok(ByteRange {
            start,
            end: file_size - 1,
        });
    }

    let start: u64 = start_str
        .parse()
        .map_err(|_| CacheStorageError::InvalidRange(trimmed.to_owned()))?;
    if start >= file_size {
        return Err(CacheStorageError::RangeNotSatisfiable { file_size });
    }

    let end = if end_str.is_empty() {
        file_size - 1
    } else {
        let parsed_end: u64 = end_str
            .parse()
            .map_err(|_| CacheStorageError::InvalidRange(trimmed.to_owned()))?;
        if parsed_end < start {
            return Err(CacheStorageError::RangeNotSatisfiable { file_size });
        }
        parsed_end.min(file_size - 1)
    };

    Ok(ByteRange { start, end })
}

/// Parse a v1 `Content-Range: bytes <start>-<end>/*` (or `/<total>`) header.
pub fn parse_content_range(header_value: &str) -> Result<ContentRange, CacheStorageError> {
    let trimmed = header_value.trim();
    let Some(rest) = trimmed.strip_prefix("bytes ") else {
        return Err(CacheStorageError::InvalidRange(trimmed.to_owned()));
    };
    let Some((range_part, _total_part)) = rest.trim().split_once('/') else {
        return Err(CacheStorageError::InvalidRange(trimmed.to_owned()));
    };
    let Some((start_str, end_str)) = range_part.trim().split_once('-') else {
        return Err(CacheStorageError::InvalidRange(trimmed.to_owned()));
    };
    let start: u64 = start_str
        .trim()
        .parse()
        .map_err(|_| CacheStorageError::InvalidRange(trimmed.to_owned()))?;
    let end: u64 = end_str
        .trim()
        .parse()
        .map_err(|_| CacheStorageError::InvalidRange(trimmed.to_owned()))?;
    if end < start {
        return Err(CacheStorageError::InvalidRange(trimmed.to_owned()));
    }
    Ok(ContentRange { start, end })
}

#[cfg(test)]
mod tests {
    use super::{ByteRange, ContentRange, parse_block_list_xml, parse_content_range, parse_single_byte_range};

    #[test]
    fn parses_azure_block_list_xml_in_order() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<BlockList>
  <Latest>YmxvY2swMQ==</Latest>
  <Uncommitted>YmxvY2swMg==</Uncommitted>
  <Committed>YmxvY2swMw==</Committed>
</BlockList>"#;
        let ids = parse_block_list_xml(xml).expect("parse block list");
        assert_eq!(ids, vec!["YmxvY2swMQ==", "YmxvY2swMg==", "YmxvY2swMw=="]);
    }

    #[test]
    fn parses_single_byte_ranges_and_rejects_unsatisfiable() {
        assert_eq!(
            parse_single_byte_range("bytes=0-9", 100).expect("range"),
            ByteRange { start: 0, end: 9 }
        );
        assert_eq!(
            parse_single_byte_range("bytes=90-500", 100).expect("clamped"),
            ByteRange { start: 90, end: 99 }
        );
        assert_eq!(
            parse_single_byte_range("bytes=50-", 100).expect("open ended"),
            ByteRange { start: 50, end: 99 }
        );
        assert_eq!(
            parse_single_byte_range("bytes=-10", 100).expect("suffix"),
            ByteRange { start: 90, end: 99 }
        );
        assert!(parse_single_byte_range("bytes=100-110", 100).is_err());
        assert!(parse_single_byte_range("bytes=10-5", 100).is_err());
    }

    #[test]
    fn parses_v1_content_range() {
        assert_eq!(
            parse_content_range("bytes 0-1023/*").expect("content range"),
            ContentRange { start: 0, end: 1023 }
        );
        assert_eq!(
            parse_content_range("bytes 1024-2047/2048").expect("content range with total"),
            ContentRange { start: 1024, end: 2047 }
        );
        assert!(parse_content_range("bytes 10-5/*").is_err());
    }
}
