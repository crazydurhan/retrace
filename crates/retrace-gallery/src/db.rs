//! SQLite connection lifecycle, WAL configuration, schema initialization, and low-level CRUD
//! helpers for `retrace-gallery`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use retrace_core::RetraceError;
use rusqlite::{Connection, ErrorCode, OptionalExtension, Row, TransactionBehavior, params};

use crate::ClipRecord;

/// Canonical column projection shared across all `SELECT` queries returning [`ClipRecord`].
pub(crate) const CLIP_SELECT_COLUMNS: &str = "id, file_path, file_name, app_name, \
    created_at_unix, duration_ms, size_bytes, width, height, fps, codec, \
    audio_track_names, thumbnail_path, recorded, kept, named, auto_kills, full_match, kill_marks, user_marks";

/// Busy timeout applied to SQLite connections so concurrent `retrace-engine` writes and
/// `retrace-ui` reads wait briefly instead of failing immediately with `SQLITE_BUSY`.
const SQLITE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Lightweight index snapshot used during incremental directory synchronization.
#[derive(Debug, Clone)]
pub(crate) struct IndexedClipMeta {
    pub(crate) id: i64,
    pub(crate) file_path: PathBuf,
    pub(crate) size_bytes: u64,
    pub(crate) mtime_secs: i64,
    pub(crate) mtime_nanos: u32,
    pub(crate) thumbnail_path: Option<PathBuf>,
}

/// Parameters for inserting or updating a clip row in SQLite.
#[derive(Debug, Clone)]
pub(crate) struct UpsertClipParams {
    pub(crate) file_path: String,
    pub(crate) file_name: String,
    pub(crate) app_name: String,
    pub(crate) created_at_unix: i64,
    pub(crate) mtime_secs: i64,
    pub(crate) mtime_nanos: u32,
    pub(crate) duration_ms: u64,
    pub(crate) size_bytes: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) fps: f32,
    pub(crate) codec: String,
    pub(crate) audio_track_names: Vec<String>,
    pub(crate) thumbnail_path: Option<String>,
}

impl UpsertClipParams {
    /// Converts these write parameters plus the assigned database `id` into a [`ClipRecord`].
    pub(crate) fn into_clip_record(self, id: i64) -> ClipRecord {
        ClipRecord {
            id,
            file_path: PathBuf::from(self.file_path),
            file_name: self.file_name,
            app_name: self.app_name,
            created_at_unix: self.created_at_unix,
            duration_ms: self.duration_ms,
            size_bytes: self.size_bytes,
            width: self.width,
            height: self.height,
            fps: self.fps,
            codec: self.codec,
            audio_track_names: self.audio_track_names,
            thumbnail_path: self.thumbnail_path.map(PathBuf::from),
            recorded: false,
            kept: false,
            named: false,
            auto_kills: None,
            full_match: false,
            kill_marks: Vec::new(),
            user_marks: Vec::new(),
        }
    }
}

/// Converts a [`rusqlite::Error`] into [`RetraceError::Gallery`] with operation context.
pub(crate) fn sqlite_err(context: &str, err: rusqlite::Error) -> RetraceError {
    RetraceError::Gallery(format!("{context}: {err}"))
}

/// Opens (or creates) the SQLite database at `db_path`, enables WAL mode and busy timeout,
/// and initializes the gallery schema and indexes.
pub(crate) fn open_and_init(db_path: &Path) -> Result<Connection, RetraceError> {
    if let Some(parent) = db_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let conn = Connection::open(db_path).map_err(|err| {
        sqlite_err(
            &format!("failed to open gallery database '{}'", db_path.display()),
            err,
        )
    })?;

    conn.busy_timeout(SQLITE_BUSY_TIMEOUT)
        .map_err(|err| sqlite_err("failed to configure SQLite busy timeout", err))?;

    let mode: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(|err| sqlite_err("failed to enable SQLite WAL journal mode", err))?;
    if !mode.eq_ignore_ascii_case("wal") {
        tracing::warn!(
            journal_mode = %mode,
            db_path = %db_path.display(),
            "SQLite did not switch to WAL mode"
        );
    }

    conn.execute_batch(
        "PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;",
    )
    .map_err(|err| sqlite_err("failed to apply SQLite pragmas", err))?;

    init_schema(&conn)?;
    Ok(conn)
}

/// Describes the damage of an existing database. Any other problem, such as a locked file, is not
/// damage: the database must not be given up for it.
pub(crate) fn find_damage(db_path: &Path) -> Option<String> {
    if !db_path.exists() {
        return None;
    }
    let check = || -> rusqlite::Result<String> {
        let conn = Connection::open(db_path)?;
        conn.busy_timeout(SQLITE_BUSY_TIMEOUT)?;
        conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
    };
    match check() {
        Ok(result) => (result != "ok").then_some(result),
        Err(err) => matches!(
            err.sqlite_error_code(),
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        )
        .then(|| err.to_string()),
    }
}

/// Renames a damaged database to `<name>.damaged`, replacing an earlier one.
pub(crate) fn set_aside(db_path: &Path) -> std::io::Result<()> {
    let with_suffix = |suffix: &str| {
        let mut path = db_path.as_os_str().to_owned();
        path.push(suffix);
        PathBuf::from(path)
    };
    // SQLite would apply a log that stays behind to the new database.
    for suffix in ["-wal", "-shm"] {
        match std::fs::remove_file(with_suffix(suffix)) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    std::fs::rename(db_path, with_suffix(".damaged"))
}

/// Creates the `clips` table and supporting indexes if they do not already exist.
pub(crate) fn init_schema(conn: &Connection) -> Result<(), RetraceError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS clips (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            file_path TEXT NOT NULL UNIQUE,
            file_name TEXT NOT NULL,
            app_name TEXT NOT NULL,
            created_at_unix INTEGER NOT NULL,
            mtime_secs INTEGER NOT NULL,
            mtime_nanos INTEGER NOT NULL,
            duration_ms INTEGER NOT NULL,
            size_bytes INTEGER NOT NULL,
            width INTEGER NOT NULL,
            height INTEGER NOT NULL,
            fps REAL NOT NULL,
            codec TEXT NOT NULL,
            audio_track_names TEXT NOT NULL,
            thumbnail_path TEXT,
            recorded INTEGER NOT NULL DEFAULT 0,
            kept INTEGER NOT NULL DEFAULT 0,
            named INTEGER NOT NULL DEFAULT 0,
            auto_kills INTEGER NOT NULL DEFAULT 0,
            full_match INTEGER NOT NULL DEFAULT 0,
            kill_marks TEXT NOT NULL DEFAULT '[]',
            user_marks TEXT NOT NULL DEFAULT '[]'
        );

        CREATE TABLE IF NOT EXISTS unfinished_matches (
            file_path TEXT PRIMARY KEY,
            app_name TEXT NOT NULL,
            kill_marks TEXT NOT NULL DEFAULT '[]',
            user_marks TEXT NOT NULL DEFAULT '[]'
        );

        CREATE INDEX IF NOT EXISTS idx_clips_created_at
            ON clips (created_at_unix DESC, id DESC);

        CREATE INDEX IF NOT EXISTS idx_clips_app_name
            ON clips (app_name COLLATE NOCASE);",
    )
    .map_err(|err| sqlite_err("failed to initialize gallery schema", err))?;

    // Databases from older versions lack these.
    let number = "INTEGER NOT NULL DEFAULT 0";
    let list = "TEXT NOT NULL DEFAULT '[]'";
    for (table, column, kind) in [
        ("clips", "recorded", number),
        ("clips", "kept", number),
        ("clips", "named", number),
        ("clips", "auto_kills", number),
        ("clips", "full_match", number),
        ("clips", "kill_marks", list),
        ("clips", "user_marks", list),
        ("unfinished_matches", "kill_marks", list),
        ("unfinished_matches", "user_marks", list),
    ] {
        if has_column(conn, table, column)? {
            continue;
        }
        let added = conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"));
        // The engine and the window can both get here at once. Only one of them adds it.
        if let Err(err) = added
            && !has_column(conn, table, column)?
        {
            return Err(sqlite_err("failed to upgrade gallery schema", err));
        }
    }
    Ok(())
}

fn has_column(conn: &Connection, table: &str, column: &str) -> Result<bool, RetraceError> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)",
        params![table, column],
        |row| row.get(0),
    )
    .map_err(|err| sqlite_err("failed to read gallery schema", err))
}

/// Marks a clip as written by the recorder, which allows [`oldest_recorded`] to offer it.
/// `auto_kills` is there if it was saved without a key press.
pub(crate) fn mark_recorded(
    conn: &Connection,
    id: i64,
    auto_kills: Option<u32>,
) -> Result<(), RetraceError> {
    conn.execute(
        "UPDATE clips SET recorded = 1, auto_kills = ?1 WHERE id = ?2",
        params![auto_kills.unwrap_or(0), id],
    )
    .map_err(|err| sqlite_err("failed to mark clip as recorded", err))?;
    Ok(())
}

/// Marks a clip as the recording of a whole game that the recorder wrote, and takes over the marks
/// that were noted meanwhile.
pub(crate) fn mark_match(conn: &Connection, id: i64) -> Result<(), RetraceError> {
    conn.execute(
        "UPDATE clips SET recorded = 1, full_match = 1, kill_marks = COALESCE(
            (SELECT kill_marks FROM unfinished_matches AS m WHERE m.file_path = clips.file_path),
            kill_marks), user_marks = COALESCE(
            (SELECT user_marks FROM unfinished_matches AS m WHERE m.file_path = clips.file_path),
            user_marks)
         WHERE id = ?1",
        params![id],
    )
    .map_err(|err| sqlite_err("failed to mark clip as a match", err))?;
    Ok(())
}

/// Counts everything whose path starts with `folder` as a match, whoever wrote it.
pub(crate) fn mark_folder_as_matches(conn: &Connection, folder: &str) -> Result<(), RetraceError> {
    conn.execute(
        "UPDATE clips SET full_match = 1
         WHERE full_match = 0 AND substr(file_path, 1, length(?1)) = ?1",
        params![folder],
    )
    .map_err(|err| sqlite_err("failed to mark matches", err))?;
    Ok(())
}

/// Remembers a match that is being written.
pub(crate) fn add_unfinished_match(
    conn: &Connection,
    file_path: &str,
    app_name: &str,
) -> Result<(), RetraceError> {
    conn.execute(
        "INSERT OR REPLACE INTO unfinished_matches (file_path, app_name) VALUES (?1, ?2)",
        params![file_path, app_name],
    )
    .map_err(|err| sqlite_err("failed to remember a match", err))?;
    Ok(())
}

/// Notes where the kills and the user's own marks are in a match that is being written, in
/// milliseconds.
pub(crate) fn set_match_marks(
    conn: &Connection,
    file_path: &str,
    kills: &[u64],
    marks: &[u64],
) -> Result<(), RetraceError> {
    let list = |places: &[u64]| {
        serde_json::to_string(places)
            .map_err(|err| RetraceError::Gallery(format!("failed to serialize marks: {err}")))
    };
    conn.execute(
        "UPDATE unfinished_matches SET kill_marks = ?1, user_marks = ?2 WHERE file_path = ?3",
        params![list(kills)?, list(marks)?, file_path],
    )
    .map_err(|err| sqlite_err("failed to note the marks of a match", err))?;
    Ok(())
}

/// Forgets a match that is complete or gone.
pub(crate) fn remove_unfinished_match(
    conn: &Connection,
    file_path: &str,
) -> Result<(), RetraceError> {
    conn.execute(
        "DELETE FROM unfinished_matches WHERE file_path = ?1",
        params![file_path],
    )
    .map_err(|err| sqlite_err("failed to forget a match", err))?;
    Ok(())
}

/// Returns the path and app of every match whose end was not written.
pub(crate) fn unfinished_matches(conn: &Connection) -> Result<Vec<(String, String)>, RetraceError> {
    let context = "failed to list unfinished matches";
    let mut stmt = conn
        .prepare("SELECT file_path, app_name FROM unfinished_matches ORDER BY file_path")
        .map_err(|err| sqlite_err(context, err))?;
    let rows = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|err| sqlite_err(context, err))?;
    rows.collect::<Result<_, _>>()
        .map_err(|err| sqlite_err(context, err))
}

/// Protects a clip from automatic deletion, or stops protecting it.
pub(crate) fn set_kept(conn: &Connection, id: i64, kept: bool) -> Result<(), RetraceError> {
    conn.execute(
        "UPDATE clips SET kept = ?1 WHERE id = ?2",
        params![kept, id],
    )
    .map_err(|err| sqlite_err("failed to update kept clip", err))?;
    Ok(())
}

/// Marks a clip as named by the user.
pub(crate) fn mark_named(conn: &Connection, id: i64) -> Result<(), RetraceError> {
    conn.execute("UPDATE clips SET named = 1 WHERE id = ?1", params![id])
        .map_err(|err| sqlite_err("failed to mark clip as named", err))?;
    Ok(())
}

/// Gives a clip another path and file name if `rename_file` succeeds.
pub(crate) fn rename_clip(
    conn: &mut Connection,
    id: i64,
    (file_path, file_name): (&str, &str),
    created_at_unix: i64,
    rename_file: impl FnOnce() -> Result<(), RetraceError>,
) -> Result<(), RetraceError> {
    let failed = |err| sqlite_err("failed to rename clip", err);
    // It is locked from here on, so that a sync elsewhere cannot add the new file as another clip.
    let change = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(failed)?;
    // A clip that had this name before and is gone.
    change
        .execute(
            "DELETE FROM clips WHERE file_path = ?1 AND id <> ?2",
            params![file_path, id],
        )
        .map_err(failed)?;
    change
        .execute(
            "UPDATE clips SET file_path = ?1, file_name = ?2, created_at_unix = ?3, named = 1
             WHERE id = ?4",
            params![file_path, file_name, created_at_unix, id],
        )
        .map_err(failed)?;
    rename_file()?;
    change.commit().map_err(failed)
}

/// Recordings that share a limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LimitedKind {
    /// Clips that the user saved.
    Saved,
    /// Clips that were saved without a key press and that the user has not named.
    Automatic,
    /// Recordings of whole games.
    Match,
}

/// Returns `(id, file_path, size_bytes)` of recordings of one kind that are not kept, oldest first.
pub(crate) fn oldest_recorded(
    conn: &Connection,
    kind: LimitedKind,
) -> Result<Vec<(i64, PathBuf, u64)>, RetraceError> {
    let context = "failed to list recorded clips";
    let of_kind = match kind {
        LimitedKind::Saved => "full_match = 0 AND auto_kills = 0",
        LimitedKind::Automatic => "full_match = 0 AND auto_kills > 0 AND named = 0",
        LimitedKind::Match => "full_match = 1",
    };
    let mut stmt = conn
        .prepare(&format!(
            "SELECT id, file_path, size_bytes FROM clips
             WHERE recorded = 1 AND kept = 0 AND {of_kind}
             ORDER BY created_at_unix ASC, id ASC"
        ))
        .map_err(|err| sqlite_err(context, err))?;
    let rows = stmt
        .query_map([], |row| {
            let path: String = row.get(1)?;
            let size: i64 = row.get(2)?;
            Ok((row.get(0)?, PathBuf::from(path), size.max(0) as u64))
        })
        .map_err(|err| sqlite_err(context, err))?;
    rows.collect::<Result<_, _>>()
        .map_err(|err| sqlite_err(context, err))
}

/// Queries the currently active SQLite `journal_mode`.
pub(crate) fn journal_mode(conn: &Connection) -> Result<String, RetraceError> {
    conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(|err| sqlite_err("failed to read SQLite journal_mode", err))
}

/// Inserts a new clip row or updates the existing row with the same `file_path`,
/// returning the persistent row `id`.
pub(crate) fn upsert_clip(conn: &Connection, p: &UpsertClipParams) -> Result<i64, RetraceError> {
    let audio_json = serde_json::to_string(&p.audio_track_names).map_err(|err| {
        RetraceError::Gallery(format!("failed to serialize audio_track_names: {err}"))
    })?;

    let duration_ms = i64::try_from(p.duration_ms).unwrap_or(i64::MAX);
    let size_bytes = i64::try_from(p.size_bytes).unwrap_or(i64::MAX);

    conn.query_row(
        "INSERT INTO clips (
            file_path, file_name, app_name, created_at_unix,
            mtime_secs, mtime_nanos, duration_ms, size_bytes,
            width, height, fps, codec, audio_track_names, thumbnail_path
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
        ON CONFLICT(file_path) DO UPDATE SET
            file_name = excluded.file_name,
            app_name = excluded.app_name,
            created_at_unix = excluded.created_at_unix,
            mtime_secs = excluded.mtime_secs,
            mtime_nanos = excluded.mtime_nanos,
            duration_ms = excluded.duration_ms,
            size_bytes = excluded.size_bytes,
            width = excluded.width,
            height = excluded.height,
            fps = excluded.fps,
            codec = excluded.codec,
            audio_track_names = excluded.audio_track_names,
            thumbnail_path = excluded.thumbnail_path,
            -- A file that changed since it was recorded is now the user's own.
            recorded = recorded AND size_bytes = excluded.size_bytes
                AND mtime_secs = excluded.mtime_secs AND mtime_nanos = excluded.mtime_nanos,
            auto_kills = auto_kills * (size_bytes = excluded.size_bytes
                AND mtime_secs = excluded.mtime_secs AND mtime_nanos = excluded.mtime_nanos)
        RETURNING id",
        params![
            p.file_path,
            p.file_name,
            p.app_name,
            p.created_at_unix,
            p.mtime_secs,
            i64::from(p.mtime_nanos),
            duration_ms,
            size_bytes,
            i64::from(p.width),
            i64::from(p.height),
            f64::from(p.fps),
            p.codec,
            audio_json,
            p.thumbnail_path,
        ],
        |row| row.get(0),
    )
    .map_err(|err| sqlite_err("failed to upsert clip record", err))
}

/// Whether the clip is in the index already and has not changed since.
pub(crate) fn is_current(conn: &Connection, p: &UpsertClipParams) -> Result<bool, RetraceError> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM clips WHERE file_path = ?1 AND size_bytes = ?2
            AND mtime_secs = ?3 AND mtime_nanos = ?4)",
        params![
            p.file_path,
            i64::try_from(p.size_bytes).unwrap_or(i64::MAX),
            p.mtime_secs,
            i64::from(p.mtime_nanos),
        ],
        |row| row.get(0),
    )
    .map_err(|err| sqlite_err("failed to look for a clip record", err))
}

/// Updates only the `thumbnail_path` column for an existing clip row.
pub(crate) fn update_thumbnail_path(
    conn: &Connection,
    id: i64,
    thumbnail_path: Option<&str>,
) -> Result<(), RetraceError> {
    conn.execute(
        "UPDATE clips SET thumbnail_path = ?1 WHERE id = ?2",
        params![thumbnail_path, id],
    )
    .map_err(|err| sqlite_err("failed to update clip thumbnail_path", err))?;
    Ok(())
}

/// Loads lightweight metadata for all indexed clips to power fast incremental syncs.
pub(crate) fn load_indexed_metas(conn: &Connection) -> Result<Vec<IndexedClipMeta>, RetraceError> {
    let mut stmt = conn
        .prepare(
            "SELECT id, file_path, size_bytes, mtime_secs, mtime_nanos, thumbnail_path
             FROM clips",
        )
        .map_err(|err| sqlite_err("failed to prepare indexed clip metadata query", err))?;

    let rows = stmt
        .query_map([], |row| {
            let id: i64 = row.get(0)?;
            let file_path: String = row.get(1)?;
            let size_bytes_raw: i64 = row.get(2)?;
            let mtime_secs: i64 = row.get(3)?;
            let mtime_nanos_raw: i64 = row.get(4)?;
            let thumbnail_path: Option<String> = row.get(5)?;

            let size_bytes = u64::try_from(size_bytes_raw).map_err(|err| {
                rusqlite::Error::FromSqlConversionFailure(
                    2,
                    rusqlite::types::Type::Integer,
                    Box::new(err),
                )
            })?;
            let mtime_nanos = u32::try_from(mtime_nanos_raw).map_err(|err| {
                rusqlite::Error::FromSqlConversionFailure(
                    4,
                    rusqlite::types::Type::Integer,
                    Box::new(err),
                )
            })?;

            Ok(IndexedClipMeta {
                id,
                file_path: PathBuf::from(file_path),
                size_bytes,
                mtime_secs,
                mtime_nanos,
                thumbnail_path: thumbnail_path.map(PathBuf::from),
            })
        })
        .map_err(|err| sqlite_err("failed to query indexed clip metadata", err))?;

    let mut metas = Vec::new();
    for item in rows {
        metas.push(item.map_err(|err| sqlite_err("failed to decode indexed clip row", err))?);
    }
    Ok(metas)
}

/// Fetches a single clip record by database `id`.
pub(crate) fn get_clip_by_id(
    conn: &Connection,
    id: i64,
) -> Result<Option<ClipRecord>, RetraceError> {
    let sql = format!("SELECT {CLIP_SELECT_COLUMNS} FROM clips WHERE id = ?1");
    conn.query_row(&sql, params![id], row_to_clip_record)
        .optional()
        .map_err(|err| sqlite_err("failed to fetch clip by id", err))
}

/// Fetches a single clip record by its canonical UTF-8 `file_path`.
pub(crate) fn get_clip_by_path(
    conn: &Connection,
    file_path: &str,
) -> Result<Option<ClipRecord>, RetraceError> {
    let sql = format!("SELECT {CLIP_SELECT_COLUMNS} FROM clips WHERE file_path = ?1");
    conn.query_row(&sql, params![file_path], row_to_clip_record)
        .optional()
        .map_err(|err| sqlite_err("failed to fetch clip by path", err))
}

/// Fetches `(file_path, thumbnail_path)` for a clip by `id`, used during deletion.
pub(crate) fn get_paths_by_id(
    conn: &Connection,
    id: i64,
) -> Result<Option<(PathBuf, Option<PathBuf>)>, RetraceError> {
    conn.query_row(
        "SELECT file_path, thumbnail_path FROM clips WHERE id = ?1",
        params![id],
        |row| {
            let file_path: String = row.get(0)?;
            let thumb_path: Option<String> = row.get(1)?;
            Ok((PathBuf::from(file_path), thumb_path.map(PathBuf::from)))
        },
    )
    .optional()
    .map_err(|err| sqlite_err("failed to look up clip paths by id", err))
}

/// Deletes a clip row by `id`, returning `true` if a row was removed.
pub(crate) fn delete_clip_row(conn: &Connection, id: i64) -> Result<bool, RetraceError> {
    let affected = conn
        .execute("DELETE FROM clips WHERE id = ?1", params![id])
        .map_err(|err| sqlite_err("failed to delete clip row", err))?;
    Ok(affected > 0)
}

/// Returns the number of clips, without matches.
pub(crate) fn count_clips(conn: &Connection) -> Result<usize, RetraceError> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM clips WHERE full_match = 0",
            [],
            |row| row.get(0),
        )
        .map_err(|err| sqlite_err("failed to count indexed clips", err))?;
    usize::try_from(count).map_err(|err| {
        RetraceError::Gallery(format!("clip count '{count}' out of usize range: {err}"))
    })
}

/// Returns how many clips were saved without a key press.
pub(crate) fn count_automatic(conn: &Connection) -> Result<u64, RetraceError> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM clips WHERE full_match = 0 AND auto_kills > 0",
            [],
            |row| row.get(0),
        )
        .map_err(|err| sqlite_err("failed to count automatic clips", err))?;
    Ok(count.max(0) as u64)
}

/// Returns the number of matches.
pub(crate) fn count_matches(conn: &Connection) -> Result<u64, RetraceError> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM clips WHERE full_match = 1",
            [],
            |row| row.get(0),
        )
        .map_err(|err| sqlite_err("failed to count matches", err))?;
    Ok(count.max(0) as u64)
}

/// Returns every non-empty app name with its number of clips or of matches, sorted by name. Names that differ
/// only in case count as one, as they do in the app filter.
pub(crate) fn list_apps(
    conn: &Connection,
    matches: bool,
) -> Result<Vec<(String, u64)>, RetraceError> {
    let context = "failed to list apps";
    let mut stmt = conn
        .prepare(
            "SELECT MIN(app_name), COUNT(*)
             FROM clips
             WHERE TRIM(app_name) != '' AND full_match = ?1
             GROUP BY app_name COLLATE NOCASE
             ORDER BY app_name COLLATE NOCASE",
        )
        .map_err(|err| sqlite_err(context, err))?;
    let rows = stmt
        .query_map([matches], |row| {
            let clips: i64 = row.get(1)?;
            Ok((row.get(0)?, clips.max(0) as u64))
        })
        .map_err(|err| sqlite_err(context, err))?;
    rows.collect::<Result<_, _>>()
        .map_err(|err| sqlite_err(context, err))
}

/// Decodes a SQLite row selected with [`CLIP_SELECT_COLUMNS`] into a [`ClipRecord`].
pub(crate) fn row_to_clip_record(row: &Row<'_>) -> rusqlite::Result<ClipRecord> {
    let id: i64 = row.get(0)?;
    let file_path: String = row.get(1)?;
    let file_name: String = row.get(2)?;
    let app_name: String = row.get(3)?;
    let created_at_unix: i64 = row.get(4)?;
    let duration_ms_raw: i64 = row.get(5)?;
    let size_bytes_raw: i64 = row.get(6)?;
    let width_raw: i64 = row.get(7)?;
    let height_raw: i64 = row.get(8)?;
    let fps_raw: f64 = row.get(9)?;
    let codec: String = row.get(10)?;
    let audio_json: String = row.get(11)?;
    let thumbnail_path: Option<String> = row.get(12)?;

    let duration_ms = u64::try_from(duration_ms_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Integer, Box::new(err))
    })?;
    let size_bytes = u64::try_from(size_bytes_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Integer, Box::new(err))
    })?;
    let width = u32::try_from(width_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Integer, Box::new(err))
    })?;
    let height = u32::try_from(height_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(8, rusqlite::types::Type::Integer, Box::new(err))
    })?;
    let audio_track_names: Vec<String> = serde_json::from_str(&audio_json).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(11, rusqlite::types::Type::Text, Box::new(err))
    })?;

    let fps_f32 = fps_raw as f32;
    let fps = if fps_f32.is_finite() && fps_f32 >= 0.0 {
        fps_f32
    } else {
        0.0
    };

    Ok(ClipRecord {
        id,
        file_path: PathBuf::from(file_path),
        file_name,
        app_name,
        created_at_unix,
        duration_ms,
        size_bytes,
        width,
        height,
        fps,
        codec,
        audio_track_names,
        thumbnail_path: thumbnail_path.map(PathBuf::from),
        recorded: row.get(13)?,
        kept: row.get(14)?,
        named: row.get(15)?,
        auto_kills: Some(row.get(16)?).filter(|&kills| kills > 0),
        full_match: row.get(17)?,
        // Not worth losing the whole list for.
        kill_marks: serde_json::from_str(&row.get::<_, String>(18)?).unwrap_or_default(),
        user_marks: serde_json::from_str(&row.get::<_, String>(19)?).unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_is_current_until_its_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open_and_init(&dir.path().join("gallery.db")).unwrap();
        let mut clip = UpsertClipParams {
            file_path: "a.mp4".into(),
            file_name: "a.mp4".into(),
            app_name: "A: B".into(),
            created_at_unix: 0,
            mtime_secs: 5,
            mtime_nanos: 6,
            duration_ms: 1,
            size_bytes: 7,
            width: 1,
            height: 1,
            fps: 1.0,
            codec: "h264".into(),
            audio_track_names: vec![],
            thumbnail_path: None,
        };
        assert!(!is_current(&conn, &clip).unwrap());
        upsert_clip(&conn, &clip).unwrap();
        assert!(is_current(&conn, &clip).unwrap());
        clip.mtime_nanos += 1;
        assert!(!is_current(&conn, &clip).unwrap());
    }
}
