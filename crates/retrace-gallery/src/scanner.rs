//! Directory scanning, filename metadata extraction, incremental resync, thumbnail cache
//! management, and orphaned-entry pruning for `retrace-gallery`.

use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use retrace_core::RetraceError;
use retrace_media::{ClipDecoder, TEMP_FILE_SUFFIX, Thumbnailer};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::db::{self, IndexedClipMeta, UpsertClipParams, sqlite_err};

/// Default maximum width in pixels for cached JPEG gallery thumbnails.
pub const DEFAULT_THUMBNAIL_MAX_WIDTH: u32 = 320;

/// Fallback application name used when a clip filename carries no identifiable app segment.
const FALLBACK_APP_NAME: &str = "Unknown";

/// Length of a `YYYY-MM-DD_HH-MM-SS` timestamp prefix in ASCII bytes.
const TIMESTAMP_PREFIX_LEN: usize = 19;

/// Summary counts produced by [`crate::GalleryStore::sync_directory`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    /// Number of newly discovered clips inserted into the SQLite index.
    pub added: usize,
    /// Number of previously indexed clips updated due to file modification or thumbnail recovery.
    pub updated: usize,
    /// Number of unchanged clips skipped during incremental resync.
    pub skipped: usize,
    /// Number of missing/deleted clips pruned from the SQLite index (with cached thumbnails removed).
    pub pruned: usize,
    /// Number of candidate clip files that failed to probe and were skipped without aborting sync.
    pub failed: usize,
}

/// Returns `true` if `path` has a supported `.mp4` or `.mkv` extension (case-insensitive)
/// and is not an in-progress temporary file (`*.retrace.tmp` or `*.tmp`).
pub fn is_supported_clip_path(path: &Path) -> bool {
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower_name = file_name.to_ascii_lowercase();
    if lower_name.ends_with(TEMP_FILE_SUFFIX) || lower_name.ends_with(".tmp") {
        return false;
    }

    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("mp4" | "mkv")
    )
}

/// Parses a human-readable application name from a Retrace clip filename such as
/// `2026-12-22_20-00-00_Valorant.mp4` or `2026-12-22_20-00-00_Valorant_trimmed_2.mp4`.
pub fn parse_app_name_from_filename(file_name: &str) -> String {
    let base_name = Path::new(file_name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(file_name);
    let stem = Path::new(base_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(base_name);

    let without_ts = strip_timestamp_prefix(stem);
    let cleaned = strip_copy_suffixes(without_ts).trim();
    if cleaned.is_empty() {
        FALLBACK_APP_NAME.to_string()
    } else {
        cleaned.to_string()
    }
}

/// Parses a leading `YYYY-MM-DD_HH-MM-SS` timestamp from a clip filename into Unix epoch seconds.
///
/// Returns `None` if the filename does not begin with a valid calendar date and wall-clock time.
pub fn parse_timestamp_from_filename(file_name: &str) -> Option<i64> {
    let base_name = Path::new(file_name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(file_name);
    let stem = Path::new(base_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(base_name);

    let (year, month, day, hour, minute, second) = parse_timestamp_components(stem)?;
    let days = days_from_civil(i64::from(year), month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3_600 + i64::from(minute) * 60 + i64::from(second))?;
    Some(secs)
}

/// Canonicalizes `path` when it (or its parent directory) exists on disk and strips Windows
/// verbatim `\\?\` prefixes so stored paths remain consistent across `register_clip`,
/// `sync_directory`, and UI consumers.
pub(crate) fn canonicalize_clean(path: &Path) -> PathBuf {
    if let Ok(resolved) = std::fs::canonicalize(path) {
        return strip_windows_verbatim_prefix(resolved);
    }
    if let (Some(parent), Some(file_name)) = (path.parent(), path.file_name()) {
        let parent_dir = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        if let Ok(resolved_parent) = std::fs::canonicalize(parent_dir) {
            return strip_windows_verbatim_prefix(resolved_parent.join(file_name));
        }
    }
    strip_windows_verbatim_prefix(path.to_path_buf())
}

#[cfg(windows)]
fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    let Some(s) = path.to_str() else {
        return path;
    };
    if let Some(unc_rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc_rest}"))
    } else if let Some(drive_rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(drive_rest)
    } else {
        path
    }
}

#[cfg(not(windows))]
fn strip_windows_verbatim_prefix(path: PathBuf) -> PathBuf {
    path
}

/// Converts a filesystem path into UTF-8 for SQLite storage.
pub(crate) fn path_to_utf8(path: &Path) -> Result<String, RetraceError> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        RetraceError::InvalidArgument(format!("path is not valid UTF-8: {}", path.display()))
    })
}

/// Extracts `(mtime_secs, mtime_nanos)` from filesystem metadata.
pub(crate) fn metadata_mtime_parts(meta: &std::fs::Metadata) -> Result<(i64, u32), RetraceError> {
    let modified = meta.modified()?;
    Ok(system_time_to_unix_parts(modified))
}

/// Computes the deterministic JPEG thumbnail cache path for a clip keyed by path, size, and mtime.
pub(crate) fn thumbnail_cache_path(
    thumb_cache_dir: &Path,
    clip_path: &Path,
    size_bytes: u64,
    mtime_secs: i64,
    mtime_nanos: u32,
) -> PathBuf {
    let path_bytes = clip_path.to_string_lossy();
    let hash = fnv1a_128(&[
        path_bytes.as_bytes(),
        &size_bytes.to_le_bytes(),
        &mtime_secs.to_le_bytes(),
        &mtime_nanos.to_le_bytes(),
    ]);
    thumb_cache_dir.join(format!("{hash:032x}.jpg"))
}

/// Where a clip goes when it is called `name`: next to its old place, with a number if another
/// file has the name.
pub(crate) fn free_path(clip: &Path, name: &str) -> PathBuf {
    let extension = clip.extension().and_then(|ext| ext.to_str());
    let extension = extension.unwrap_or("mp4");
    let own = std::fs::canonicalize(clip).ok();
    // Changing only the case of a name leads to the same file on Windows.
    let free = |path: &PathBuf| {
        !path.exists() || (own.is_some() && std::fs::canonicalize(path).ok() == own)
    };
    std::iter::once(format!("{name}.{extension}"))
        .chain((2..).map(|number: u32| format!("{name} ({number}).{extension}")))
        .map(|file_name| clip.with_file_name(file_name))
        .find(free)
        .expect("there are more numbers than files")
}

/// Removes a file if it exists, treating [`ErrorKind::NotFound`] as `Ok(())`.
pub(crate) fn remove_file_if_exists(path: &Path) -> Result<(), RetraceError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(RetraceError::Io(err)),
    }
}

/// Returns `true` only when `thumb_path` is a direct child file inside `thumb_cache_dir`
/// with no `..` traversal components.
fn is_direct_child_of_cache_dir(thumb_cache_dir: &Path, thumb_path: &Path) -> bool {
    let Some(file_name) = thumb_path.file_name() else {
        return false;
    };
    if thumb_path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    let Some(parent) = thumb_path.parent() else {
        return false;
    };
    let canon_cache = canonicalize_clean(thumb_cache_dir);
    let canon_parent = canonicalize_clean(parent);
    canon_parent == canon_cache && Path::new(file_name).components().count() == 1
}

/// Removes an orphaned cached thumbnail if it resides directly inside `thumb_cache_dir`,
/// logging a warning instead of failing if cleanup encounters a non-`NotFound` I/O error.
pub(crate) fn remove_cached_thumbnail_safely(thumb_cache_dir: &Path, thumb_path: &Path) {
    if !is_direct_child_of_cache_dir(thumb_cache_dir, thumb_path) {
        tracing::warn!(
            thumb_path = %thumb_path.display(),
            cache_dir = %thumb_cache_dir.display(),
            "refusing to delete thumbnail outside thumb_cache_dir"
        );
        return;
    }

    if let Err(err) = remove_file_if_exists(thumb_path) {
        tracing::warn!(
            thumb_path = %thumb_path.display(),
            error = %err,
            "failed to remove orphaned cached thumbnail"
        );
    }
}

/// Probes media metadata via [`ClipDecoder`] and extracts (or reuses) a cached JPEG thumbnail.
///
/// Thumbnail extraction failures are logged and mapped to `thumbnail_path = None` so the clip
/// can still be indexed cleanly.
pub(crate) fn probe_and_thumbnail(
    clip_path: &Path,
    explicit_app_name: Option<&str>,
    thumb_cache_dir: &Path,
    meta: &std::fs::Metadata,
) -> Result<UpsertClipParams, RetraceError> {
    let file_path_str = path_to_utf8(clip_path)?;
    let file_name = clip_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            RetraceError::InvalidArgument(format!(
                "clip path has no valid UTF-8 filename: {}",
                clip_path.display()
            ))
        })?
        .to_string();

    let size_bytes = meta.len();
    let (mtime_secs, mtime_nanos) = metadata_mtime_parts(meta)?;
    let created_at_unix = resolve_created_at_unix(&file_name, meta, mtime_secs);

    let app_name = match explicit_app_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => name.to_string(),
        None => parse_app_name_from_filename(&file_name),
    };

    // Probe container and streams, then drop decoder before thumbnailing to avoid holding
    // duplicate file handles (important on Windows).
    let info = {
        let decoder = ClipDecoder::open(clip_path, false)?;
        decoder.probe_info()
    };

    let audio_track_names = info.audio_tracks.into_iter().map(|t| t.name).collect();
    let fps = if info.fps.is_finite() && info.fps >= 0.0 {
        info.fps
    } else {
        0.0
    };

    let thumbnail_path = ensure_thumbnail(
        clip_path,
        thumb_cache_dir,
        size_bytes,
        mtime_secs,
        mtime_nanos,
    )
    .and_then(|p| path_to_utf8(&p).ok());

    Ok(UpsertClipParams {
        file_path: file_path_str,
        file_name,
        app_name,
        created_at_unix,
        mtime_secs,
        mtime_nanos,
        duration_ms: info.duration_ms,
        size_bytes,
        width: info.width,
        height: info.height,
        fps,
        codec: info.codec_name,
        audio_track_names,
        thumbnail_path,
    })
}

/// Synchronizes all `.mp4` and `.mkv` clips directly inside `clips_dir` into SQLite, except
/// `skipped`.
///
/// FFmpeg probing and thumbnail extraction run outside any SQLite write transaction so
/// concurrent readers/writers (e.g. `retrace-engine` and `retrace-ui`) are never stalled.
pub(crate) fn sync_directory_impl(
    conn: &mut Connection,
    thumb_cache_dir: &Path,
    clips_dir: &Path,
    skipped: &HashSet<PathBuf>,
) -> Result<SyncReport, RetraceError> {
    let canon_clips_dir = canonicalize_clean(clips_dir);
    let read_dir = std::fs::read_dir(&canon_clips_dir)?;

    let existing_metas = db::load_indexed_metas(conn)?;
    let indexed_by_path: HashMap<PathBuf, IndexedClipMeta> = existing_metas
        .into_iter()
        .map(|m| (m.file_path.clone(), m))
        .collect();

    let mut report = SyncReport::default();
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut pending_upserts: Vec<UpsertClipParams> = Vec::new();
    let mut pending_thumb_repairs: Vec<(i64, Option<String>)> = Vec::new();
    let mut pending_prunes: Vec<i64> = Vec::new();
    let mut thumbs_to_delete: Vec<PathBuf> = Vec::new();

    for entry_res in read_dir {
        let entry = match entry_res {
            Ok(e) => e,
            Err(err) => {
                tracing::warn!(
                    dir = %canon_clips_dir.display(),
                    error = %err,
                    "failed to read directory entry during gallery sync"
                );
                report.failed += 1;
                continue;
            }
        };

        let raw_path = entry.path();
        if !is_supported_clip_path(&raw_path) {
            continue;
        }

        let meta = match std::fs::metadata(&raw_path) {
            Ok(m) => m,
            Err(err) => {
                tracing::warn!(
                    path = %raw_path.display(),
                    error = %err,
                    "failed to stat clip candidate during gallery sync"
                );
                report.failed += 1;
                continue;
            }
        };
        if !meta.is_file() {
            continue;
        }

        let canon_path = canonicalize_clean(&raw_path);
        if skipped.contains(&canon_path) {
            continue;
        }
        if !seen_paths.insert(canon_path.clone()) {
            continue;
        }

        let size_bytes = meta.len();
        let (mtime_secs, mtime_nanos) = match metadata_mtime_parts(&meta) {
            Ok(parts) => parts,
            Err(err) => {
                tracing::warn!(
                    path = %canon_path.display(),
                    error = %err,
                    "failed to read clip modification time during gallery sync"
                );
                report.failed += 1;
                continue;
            }
        };

        if let Some(prev) = indexed_by_path.get(&canon_path)
            && prev.size_bytes == size_bytes
            && prev.mtime_secs == mtime_secs
            && prev.mtime_nanos == mtime_nanos
        {
            if let Some(ref recorded_thumb) = prev.thumbnail_path
                && !recorded_thumb.is_file()
            {
                // Self-heal externally evicted thumbnail without overwriting custom app_name.
                let repaired = ensure_thumbnail(
                    &canon_path,
                    thumb_cache_dir,
                    size_bytes,
                    mtime_secs,
                    mtime_nanos,
                )
                .and_then(|p| path_to_utf8(&p).ok());
                pending_thumb_repairs.push((prev.id, repaired));
                report.updated += 1;
            } else {
                report.skipped += 1;
            }
            continue;
        }

        match probe_and_thumbnail(&canon_path, None, thumb_cache_dir, &meta) {
            Ok(params) => {
                if let Some(prev) = indexed_by_path.get(&canon_path) {
                    if let Some(ref old_thumb) = prev.thumbnail_path
                        && params.thumbnail_path.as_deref() != old_thumb.to_str()
                    {
                        thumbs_to_delete.push(old_thumb.clone());
                    }
                    report.updated += 1;
                } else {
                    report.added += 1;
                }
                pending_upserts.push(params);
            }
            Err(err) => {
                tracing::warn!(
                    path = %canon_path.display(),
                    error = %err,
                    "failed to probe clip during gallery sync; skipping file"
                );
                report.failed += 1;
            }
        }
    }

    for meta in indexed_by_path.values() {
        if meta.file_path.starts_with(&canon_clips_dir)
            && !seen_paths.contains(&meta.file_path)
            && is_clip_missing_on_disk(&meta.file_path)
        {
            pending_prunes.push(meta.id);
            if let Some(ref old_thumb) = meta.thumbnail_path {
                thumbs_to_delete.push(old_thumb.clone());
            }
            report.pruned += 1;
        }
    }

    if !pending_upserts.is_empty()
        || !pending_thumb_repairs.is_empty()
        || !pending_prunes.is_empty()
    {
        let tx = conn
            .transaction()
            .map_err(|err| sqlite_err("failed to begin gallery sync transaction", err))?;

        for params in &pending_upserts {
            // The recorder may have added it since, and it knows the real name of the app.
            if db::is_current(&tx, params)? {
                continue;
            }
            db::upsert_clip(&tx, params)?;
        }
        for (id, thumb) in &pending_thumb_repairs {
            db::update_thumbnail_path(&tx, *id, thumb.as_deref())?;
        }
        for id in &pending_prunes {
            db::delete_clip_row(&tx, *id)?;
        }

        tx.commit()
            .map_err(|err| sqlite_err("failed to commit gallery sync transaction", err))?;
    }

    for stale_thumb in thumbs_to_delete {
        remove_cached_thumbnail_safely(thumb_cache_dir, &stale_thumb);
    }

    Ok(report)
}

/// Extracts or reuses a cached JPEG thumbnail (`max_width = 320`) inside `thumb_cache_dir`.
fn ensure_thumbnail(
    clip_path: &Path,
    thumb_cache_dir: &Path,
    size_bytes: u64,
    mtime_secs: i64,
    mtime_nanos: u32,
) -> Option<PathBuf> {
    let thumb_path = thumbnail_cache_path(
        thumb_cache_dir,
        clip_path,
        size_bytes,
        mtime_secs,
        mtime_nanos,
    );

    if std::fs::metadata(&thumb_path).is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Some(thumb_path);
    }

    if let Err(err) = std::fs::create_dir_all(thumb_cache_dir) {
        tracing::warn!(
            cache_dir = %thumb_cache_dir.display(),
            error = %err,
            "failed to ensure thumbnail cache directory; indexing clip without thumbnail"
        );
        return None;
    }

    match Thumbnailer::extract_jpeg(clip_path, &thumb_path, DEFAULT_THUMBNAIL_MAX_WIDTH) {
        Ok(()) => Some(thumb_path),
        Err(err) => {
            tracing::warn!(
                clip_path = %clip_path.display(),
                thumb_path = %thumb_path.display(),
                error = %err,
                "failed to extract JPEG thumbnail; indexing clip without thumbnail"
            );
            None
        }
    }
}

/// Returns `true` when `path` no longer exists as a regular file on disk.
///
/// Transient permission errors return `false` so unreadable files are not prematurely pruned.
pub(crate) fn is_clip_missing_on_disk(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(meta) => !meta.is_file(),
        Err(err) if err.kind() == ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

/// Resolves `created_at_unix` preferring the filename timestamp (`YYYY-MM-DD_HH-MM-SS`),
/// falling back to OS creation time and finally modification time.
fn resolve_created_at_unix(file_name: &str, meta: &std::fs::Metadata, mtime_secs: i64) -> i64 {
    if let Some(parsed) = parse_timestamp_from_filename(file_name) {
        return parsed;
    }
    if let Ok(created) = meta.created() {
        return system_time_to_unix_parts(created).0;
    }
    mtime_secs
}

fn system_time_to_unix_parts(time: SystemTime) -> (i64, u32) {
    match time.duration_since(UNIX_EPOCH) {
        Ok(dur) => (
            i64::try_from(dur.as_secs()).unwrap_or(i64::MAX),
            dur.subsec_nanos(),
        ),
        Err(err) => {
            let dur = err.duration();
            let secs = i64::try_from(dur.as_secs()).unwrap_or(i64::MAX);
            let nanos = dur.subsec_nanos();
            if nanos == 0 {
                (-secs, 0)
            } else {
                (-secs - 1, 1_000_000_000 - nanos)
            }
        }
    }
}

/// Strips a leading `YYYY-MM-DD_HH-MM-SS` prefix (plus single separator) if present.
fn strip_timestamp_prefix(stem: &str) -> &str {
    if parse_timestamp_components(stem).is_none() {
        return stem;
    }
    let rest = &stem[TIMESTAMP_PREFIX_LEN..];
    rest.strip_prefix('_')
        .or_else(|| rest.strip_prefix('-'))
        .or_else(|| rest.strip_prefix(' '))
        .unwrap_or(rest)
}

/// Repeatedly strips what Retrace adds to the names of copies: `_trimmed`, `_discord`, and
/// `_joined`, with or without a number (case-insensitive).
fn strip_copy_suffixes(mut s: &str) -> &str {
    while let Some(shorter) = ["_trimmed", "_discord", "_joined"]
        .iter()
        .find_map(|suffix| strip_suffix(s, suffix.as_bytes()))
    {
        s = shorter;
    }
    s
}

fn strip_suffix<'a>(s: &'a str, suffix: &[u8]) -> Option<&'a str> {
    let stem = match s.rsplit_once('_') {
        Some((stem, number))
            if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) =>
        {
            stem
        }
        _ => s,
    };
    let end = stem.len().checked_sub(suffix.len())?;
    stem.as_bytes()[end..]
        .eq_ignore_ascii_case(suffix)
        .then(|| &stem[..end])
}

/// Parses and validates a `YYYY-MM-DD_HH-MM-SS` prefix at the start of `stem`.
fn parse_timestamp_components(stem: &str) -> Option<(u32, u32, u32, u32, u32, u32)> {
    let bytes = stem.as_bytes();
    if bytes.len() < TIMESTAMP_PREFIX_LEN {
        return None;
    }
    if bytes.len() > TIMESTAMP_PREFIX_LEN
        && !matches!(bytes[TIMESTAMP_PREFIX_LEN], b'_' | b'-' | b' ')
    {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'_'
        || bytes[13] != b'-'
        || bytes[16] != b'-'
    {
        return None;
    }

    let year = parse_ascii_u32(&bytes[0..4])?;
    let month = parse_ascii_u32(&bytes[5..7])?;
    let day = parse_ascii_u32(&bytes[8..10])?;
    let hour = parse_ascii_u32(&bytes[11..13])?;
    let minute = parse_ascii_u32(&bytes[14..16])?;
    let second = parse_ascii_u32(&bytes[17..19])?;

    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }

    Some((year, month, day, hour, minute, second))
}

fn parse_ascii_u32(bytes: &[u8]) -> Option<u32> {
    let mut acc = 0u32;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        acc = acc * 10 + u32::from(b - b'0');
    }
    Some(acc)
}

fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's civil-from-days inverse: days since Unix epoch (`1970-01-01`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Deterministic, cross-platform 128-bit FNV-1a hash with length-prefixed field framing.
fn fnv1a_128(chunks: &[&[u8]]) -> u128 {
    const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;

    let mut hash = OFFSET_BASIS;
    for chunk in chunks {
        for byte in (chunk.len() as u64).to_le_bytes() {
            hash ^= u128::from(byte);
            hash = hash.wrapping_mul(PRIME);
        }
        for &byte in *chunk {
            hash ^= u128::from(byte);
            hash = hash.wrapping_mul(PRIME);
        }
    }
    hash
}
