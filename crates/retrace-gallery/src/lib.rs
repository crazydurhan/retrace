//! Clip gallery directory scanner, SQLite metadata index, JPEG thumbnail cache,
//! and search/filter engine for Retrace.
//!
//! [`GalleryStore`] persists clip metadata in a bundled SQLite database running in WAL mode so
//! `retrace-engine` and `retrace-ui` can access the index concurrently without blocking gameplay.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use retrace_core::{RetraceError, sanitize_filename_component};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

pub mod db;
pub mod query;
pub mod scanner;

pub use query::{DEFAULT_QUERY_LIMIT, GalleryFilter};
pub use scanner::{
    DEFAULT_THUMBNAIL_MAX_WIDTH, SyncReport, is_supported_clip_path, parse_app_name_from_filename,
    parse_timestamp_from_filename,
};

use db::LimitedKind;

/// Folder inside the clips folder that holds recordings of whole games.
pub const MATCHES_FOLDER: &str = "Matches";

/// Indexed metadata for a single clip stored in the gallery SQLite database.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipRecord {
    /// SQLite primary key identifier.
    pub id: i64,
    /// Canonical filesystem path to the clip file.
    pub file_path: PathBuf,
    /// Base filename including extension (e.g. `2026-12-22_20-00-00_Valorant.mp4`).
    pub file_name: String,
    /// Associated application or game name.
    pub app_name: String,
    /// Clip creation timestamp in Unix seconds.
    pub created_at_unix: i64,
    /// Probed clip duration in milliseconds.
    pub duration_ms: u64,
    /// Clip file size on disk in bytes.
    pub size_bytes: u64,
    /// Probed video width in pixels.
    pub width: u32,
    /// Probed video height in pixels.
    pub height: u32,
    /// Probed nominal video frame rate in frames per second.
    pub fps: f32,
    /// Probed canonical video codec short name (e.g. `"h264"`, `"hevc"`, `"av1"`).
    pub codec: String,
    /// Probed audio track titles in container order.
    pub audio_track_names: Vec<String>,
    /// Path to the cached JPEG thumbnail, if one was extracted.
    pub thumbnail_path: Option<PathBuf>,
    /// Whether the recorder wrote this file. `false` for trimmed copies, other videos in the
    /// folder, and clips saved by older versions. Only recorded clips are ever deleted automatically.
    pub recorded: bool,
    /// Whether the user protected this clip from automatic deletion.
    pub kept: bool,
    /// Whether the user named this clip. The name is its file name.
    pub named: bool,
    /// Kills in the round that this clip was saved for without a key press. `None` if the user
    /// saved it.
    pub auto_kills: Option<u32>,
    /// Whether this is the recording of a whole game instead of a clip.
    pub full_match: bool,
    /// Where the user's kills are in a match, in milliseconds from its start. Empty if the game
    /// does not tell.
    pub kill_marks: Vec<u64>,
    /// Moments of a match that the user marked with a key, likewise.
    pub user_marks: Vec<u64>,
}

/// Persistent SQLite-backed clip gallery index and thumbnail cache manager.
pub struct GalleryStore {
    conn: Connection,
    db_path: PathBuf,
    thumb_cache_dir: PathBuf,
}

impl GalleryStore {
    /// Opens or creates a SQLite gallery database at `db_path` (in WAL mode) and ensures
    /// `thumb_cache_dir` exists.
    pub fn open(db_path: &Path, thumb_cache_dir: &Path) -> Result<Self, RetraceError> {
        std::fs::create_dir_all(thumb_cache_dir)?;
        let conn = db::open_and_init(db_path)?;

        Ok(Self {
            conn,
            db_path: scanner::canonicalize_clean(db_path),
            thumb_cache_dir: scanner::canonicalize_clean(thumb_cache_dir),
        })
    }

    /// Like [`Self::open`], but sets a damaged database aside and starts a new one. Returns
    /// whether it did, so that the caller can fill the new one with [`Self::sync_directory`].
    ///
    /// Which clips were recorded or kept is lost, so none of the old ones is deleted
    /// automatically afterwards. The clip files themselves are not touched.
    pub fn open_or_rebuild(
        db_path: &Path,
        thumb_cache_dir: &Path,
    ) -> Result<(Self, bool), RetraceError> {
        let rebuilt = match db::find_damage(db_path) {
            Some(damage) => {
                tracing::error!(db_path = %db_path.display(), damage, "the gallery is damaged");
                db::set_aside(db_path)
                    .inspect_err(|err| tracing::error!(error = %err, "it cannot be set aside"))
                    .is_ok()
            }
            None => false,
        };
        Ok((Self::open(db_path, thumb_cache_dir)?, rebuilt))
    }

    /// Synchronizes `clips_dir` into the SQLite index:
    ///
    /// - Indexes new `.mp4` and `.mkv` clips (case-insensitive).
    /// - Ignores `*.retrace.tmp`, `*.tmp`, and unsupported files.
    /// - Skips unchanged clips whose `(size_bytes, mtime)` have not changed.
    /// - Re-indexes modified clips and repairs externally deleted cached thumbnails.
    /// - Prunes DB entries under `clips_dir` whose files no longer exist on disk, deleting their
    ///   orphaned cached thumbnail files.
    pub fn sync_directory(&mut self, clips_dir: &Path) -> Result<SyncReport, RetraceError> {
        scanner::sync_directory_impl(
            &mut self.conn,
            &self.thumb_cache_dir,
            clips_dir,
            &HashSet::new(),
        )
    }

    /// Probes, generates a cached JPEG thumbnail for, and registers (or updates) a single clip
    /// at `path` with an explicit `app_name`.
    ///
    /// If `app_name` is blank, the application name is inferred from the filename.
    pub fn register_clip(
        &mut self,
        path: &Path,
        app_name: &str,
    ) -> Result<ClipRecord, RetraceError> {
        let meta = std::fs::metadata(path)?;
        if !meta.is_file() {
            return Err(RetraceError::InvalidArgument(format!(
                "clip path '{}' is not a regular file",
                path.display()
            )));
        }

        let canon_path = scanner::canonicalize_clean(path);
        let canon_path_str = scanner::path_to_utf8(&canon_path)?;
        let prev_thumb = db::get_clip_by_path(&self.conn, &canon_path_str)?
            .and_then(|record| record.thumbnail_path);

        let params = scanner::probe_and_thumbnail(
            &canon_path,
            Some(app_name),
            &self.thumb_cache_dir,
            &meta,
        )?;
        let id = db::upsert_clip(&self.conn, &params)?;

        if let Some(old_thumb) = prev_thumb
            && params.thumbnail_path.as_deref() != old_thumb.to_str()
        {
            scanner::remove_cached_thumbnail_safely(&self.thumb_cache_dir, &old_thumb);
        }

        Ok(params.into_clip_record(id))
    }

    /// Registers a clip that the recorder just wrote. Unlike clips added with
    /// [`Self::register_clip`], it counts toward the limit of [`Self::delete_oldest_recorded`].
    pub fn register_recorded_clip(
        &mut self,
        path: &Path,
        app_name: &str,
    ) -> Result<ClipRecord, RetraceError> {
        self.register_new_clip(path, app_name, None)
    }

    /// Registers a clip that the recorder just wrote because of `kills`, without a key press. It
    /// counts toward the limit of [`Self::delete_oldest_automatic`] instead.
    pub fn register_automatic_clip(
        &mut self,
        path: &Path,
        app_name: &str,
        kills: u32,
    ) -> Result<ClipRecord, RetraceError> {
        self.register_new_clip(path, app_name, Some(kills))
    }

    fn register_new_clip(
        &mut self,
        path: &Path,
        app_name: &str,
        auto_kills: Option<u32>,
    ) -> Result<ClipRecord, RetraceError> {
        let record = self.register_clip(path, app_name)?;
        db::mark_recorded(&self.conn, record.id, auto_kills)?;
        Ok(ClipRecord {
            recorded: true,
            auto_kills,
            ..record
        })
    }

    /// Remembers the recording of a whole game that is about to be written to `path`, so that
    /// [`Self::sync_matches`] finds it if its end is never written.
    pub fn match_begun(&self, path: &Path, app_name: &str) -> Result<(), RetraceError> {
        let path = scanner::path_to_utf8(&scanner::canonicalize_clean(path))?;
        db::add_unfinished_match(&self.conn, &path, app_name)
    }

    /// Notes where the user's kills and own marks are in a match since [`Self::match_begun`], in
    /// milliseconds.
    /// They become part of its record in [`Self::register_match`].
    pub fn set_match_marks(
        &self,
        path: &Path,
        kills: &[u64],
        marks: &[u64],
    ) -> Result<(), RetraceError> {
        let path = scanner::path_to_utf8(&scanner::canonicalize_clean(path))?;
        db::set_match_marks(&self.conn, &path, kills, marks)
    }

    /// Registers the recording of a whole game that the recorder just finished. It is no clip:
    /// [`Self::query`] returns it only when asked for matches, and it counts toward the limit of
    /// [`Self::delete_oldest_matches`].
    pub fn register_match(
        &mut self,
        path: &Path,
        app_name: &str,
    ) -> Result<ClipRecord, RetraceError> {
        let record = self.register_clip(path, app_name)?;
        db::mark_match(&self.conn, record.id)?;
        let path = scanner::path_to_utf8(&record.file_path)?;
        db::remove_unfinished_match(&self.conn, &path)?;
        let marked = db::get_clip_by_id(&self.conn, record.id)?;
        Ok(marked.unwrap_or(record))
    }

    /// Brings the index of matches up to date with their folder. That adds those whose end was
    /// never written because of a crash, but not those that are still `being_written`.
    pub fn sync_matches(
        &mut self,
        folder: &Path,
        being_written: &HashSet<PathBuf>,
    ) -> Result<(), RetraceError> {
        let skipped: HashSet<PathBuf> = being_written
            .iter()
            .map(|path| scanner::canonicalize_clean(path))
            .collect();
        for (path, app_name) in db::unfinished_matches(&self.conn)? {
            let file = PathBuf::from(&path);
            if skipped.contains(&file) {
                continue;
            }
            if scanner::is_clip_missing_on_disk(&file) {
                db::remove_unfinished_match(&self.conn, &path)?;
            } else if let Err(err) = self.register_match(&file, &app_name) {
                // Nothing in it can be played.
                tracing::warn!(path, error = %err, "interrupted match not added");
                db::remove_unfinished_match(&self.conn, &path)?;
            } else {
                tracing::info!(path, "interrupted match added");
            }
        }
        self.index_matches(folder, &skipped)
    }

    /// Like [`Self::sync_matches`], for a program that does not know which of them are still being
    /// written. It leaves out all whose end is missing.
    pub fn refresh_matches(&mut self, folder: &Path) -> Result<(), RetraceError> {
        let unfinished = db::unfinished_matches(&self.conn)?;
        let skipped = unfinished.into_iter().map(|(path, _)| path.into());
        self.index_matches(folder, &skipped.collect())
    }

    fn index_matches(
        &mut self,
        folder: &Path,
        skipped: &HashSet<PathBuf>,
    ) -> Result<(), RetraceError> {
        if !folder.is_dir() {
            return Ok(());
        }
        let folder = scanner::canonicalize_clean(folder);
        let (conn, thumbs) = (&mut self.conn, &self.thumb_cache_dir);
        scanner::sync_directory_impl(conn, thumbs, &folder, skipped)?;
        // With the separator at its end, so that no other folder starts like it.
        let within = scanner::path_to_utf8(&folder.join(""))?;
        db::mark_folder_as_matches(&self.conn, &within)
    }

    /// Gives a clip and its file a name, which may have a number added if it is taken. Characters
    /// that a file name cannot have are left out. `created_at_unix` replaces the old time, which
    /// can be local time if it came from the old file name.
    ///
    /// Fails if nothing is left of the name, or while another program has the file open.
    pub fn rename_clip(
        &mut self,
        id: i64,
        name: &str,
        created_at_unix: i64,
    ) -> Result<ClipRecord, RetraceError> {
        let clip = self
            .get_clip(id)?
            .ok_or_else(|| RetraceError::InvalidArgument(format!("there is no clip {id}")))?;
        let name = sanitize_filename_component(name);
        if name.is_empty() {
            return Err(RetraceError::InvalidArgument(
                "no usable character in the name".into(),
            ));
        }
        let path = scanner::free_path(&clip.file_path, &name);
        let file_name = path.file_name().and_then(|name| name.to_str());
        let file_name = file_name.unwrap_or(&name);
        db::rename_clip(
            &mut self.conn,
            id,
            (&scanner::path_to_utf8(&path)?, file_name),
            created_at_unix,
            || Ok(std::fs::rename(&clip.file_path, &path)?),
        )?;
        Ok(ClipRecord {
            file_name: file_name.to_string(),
            created_at_unix,
            named: true,
            file_path: path.clone(),
            ..clip
        })
    }

    /// Marks a clip as named by the user, for a copy of a named clip.
    pub fn mark_named(&self, id: i64) -> Result<(), RetraceError> {
        db::mark_named(&self.conn, id)
    }

    /// Protects a clip from automatic deletion, or stops protecting it.
    pub fn set_kept(&self, id: i64, kept: bool) -> Result<(), RetraceError> {
        db::set_kept(&self.conn, id, kept)
    }

    /// Permanently deletes the oldest recorded clips until the rest fit in `max_bytes`, and
    /// returns how many. Kept clips, automatic clips, and files that the recorder did not write
    /// are neither counted nor deleted, and `newest` always stays.
    ///
    /// Stops at the first file that cannot be deleted, so that one stuck file does not cost the
    /// user every newer clip.
    pub fn delete_oldest_recorded(
        &mut self,
        max_bytes: u64,
        newest: &Path,
    ) -> Result<usize, RetraceError> {
        self.delete_oldest(max_bytes, Some(newest), LimitedKind::Saved)
    }

    /// Like [`Self::delete_oldest_recorded`], but for clips that were saved without a key press.
    /// Those that the user named are neither counted nor deleted either.
    pub fn delete_oldest_automatic(
        &mut self,
        max_bytes: u64,
        newest: &Path,
    ) -> Result<usize, RetraceError> {
        self.delete_oldest(max_bytes, Some(newest), LimitedKind::Automatic)
    }

    /// Like [`Self::delete_oldest_recorded`], but for recordings of whole games. None is spared
    /// for being the newest.
    pub fn delete_oldest_matches(&mut self, max_bytes: u64) -> Result<usize, RetraceError> {
        self.delete_oldest(max_bytes, None, LimitedKind::Match)
    }

    fn delete_oldest(
        &mut self,
        max_bytes: u64,
        newest: Option<&Path>,
        kind: LimitedKind,
    ) -> Result<usize, RetraceError> {
        let newest = newest.map(scanner::canonicalize_clean);
        // Files on a disconnected drive take no space here, and a file with another size has been
        // replaced since it was indexed.
        let clips: Vec<_> = db::oldest_recorded(&self.conn, kind)?
            .into_iter()
            .filter(|(_, path, size)| {
                std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() == *size)
            })
            .collect();
        let mut total: u64 = clips.iter().map(|(_, _, size)| size).sum();
        let mut deleted = 0;
        for (id, path, size) in clips {
            if total <= max_bytes {
                break;
            }
            if Some(&path) == newest.as_ref() {
                continue;
            }
            self.delete_clip(id, true)?;
            tracing::info!(path = %path.display(), "deleted an old clip to stay within the limit");
            total -= size;
            deleted += 1;
        }
        Ok(deleted)
    }

    /// Queries indexed clips matching `filter`, ordered newest-first (`created_at_unix DESC, id DESC`).
    pub fn query(&self, filter: &GalleryFilter) -> Result<Vec<ClipRecord>, RetraceError> {
        query::query_clips(&self.conn, filter)
    }

    /// Fetches a single clip record by database `id`.
    pub fn get_clip(&self, id: i64) -> Result<Option<ClipRecord>, RetraceError> {
        db::get_clip_by_id(&self.conn, id)
    }

    /// Fetches a single clip record by filesystem `path`.
    pub fn get_clip_by_path(&self, path: &Path) -> Result<Option<ClipRecord>, RetraceError> {
        let canon_path = scanner::canonicalize_clean(path);
        let canon_path_str = scanner::path_to_utf8(&canon_path)?;
        db::get_clip_by_path(&self.conn, &canon_path_str)
    }

    /// Returns how many clips were saved without a key press.
    pub fn count_automatic(&self) -> Result<u64, RetraceError> {
        db::count_automatic(&self.conn)
    }

    /// Returns every app that has clips with the number of its clips, sorted by name.
    pub fn list_apps(&self) -> Result<Vec<(String, u64)>, RetraceError> {
        db::list_apps(&self.conn, false)
    }

    /// Like [`Self::list_apps`], but for matches.
    pub fn list_match_apps(&self) -> Result<Vec<(String, u64)>, RetraceError> {
        db::list_apps(&self.conn, true)
    }

    /// Returns how many matches there are.
    pub fn count_matches(&self) -> Result<u64, RetraceError> {
        db::count_matches(&self.conn)
    }

    /// Removes the database row and cached thumbnail for `id`.
    ///
    /// When `delete_file` is `true`, also removes the underlying clip file from disk, treating
    /// [`std::io::ErrorKind::NotFound`] gracefully. If `id` does not exist in the database,
    /// returns `Ok(())`.
    pub fn delete_clip(&mut self, id: i64, delete_file: bool) -> Result<(), RetraceError> {
        self.delete_clip_with(id, |path| {
            if delete_file {
                scanner::remove_file_if_exists(path)?;
            }
            Ok(())
        })
    }

    /// Deletes a clip from the index after `dispose_file` has dealt with its file, for example by
    /// moving it to the Recycle Bin. When that fails, the clip stays in the gallery.
    pub fn delete_clip_with(
        &mut self,
        id: i64,
        dispose_file: impl FnOnce(&Path) -> Result<(), RetraceError>,
    ) -> Result<(), RetraceError> {
        let Some((file_path, thumb_path)) = db::get_paths_by_id(&self.conn, id)? else {
            return Ok(());
        };

        dispose_file(&file_path)?;

        db::delete_clip_row(&self.conn, id)?;

        if let Some(thumb) = thumb_path {
            scanner::remove_cached_thumbnail_safely(&self.thumb_cache_dir, &thumb);
        }

        Ok(())
    }

    /// Returns the number of indexed clips. Matches do not count.
    pub fn count(&self) -> Result<usize, RetraceError> {
        db::count_clips(&self.conn)
    }

    /// Returns the active SQLite journal mode (typically `"wal"`).
    pub fn journal_mode(&self) -> Result<String, RetraceError> {
        db::journal_mode(&self.conn)
    }

    /// Returns the canonical path to the gallery SQLite database file.
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Returns the canonical path to the cached thumbnail directory.
    pub fn thumb_cache_dir(&self) -> &Path {
        &self.thumb_cache_dir
    }
}
