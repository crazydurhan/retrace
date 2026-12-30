//! Filtering, SQL `LIKE` wildcard escaping, ordering, and pagination for `retrace-gallery`.

use retrace_core::RetraceError;
use rusqlite::{Connection, params_from_iter, types::Value};
use serde::{Deserialize, Serialize};

use crate::ClipRecord;
use crate::db::{CLIP_SELECT_COLUMNS, row_to_clip_record, sqlite_err};

/// Default maximum number of clips returned by [`crate::GalleryStore::query`].
pub const DEFAULT_QUERY_LIMIT: usize = 200;

/// Filter and pagination parameters for [`crate::GalleryStore::query`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GalleryFilter {
    /// Optional case-insensitive substring matched against `file_name` or `app_name`.
    pub search: Option<String>,
    /// Optional exact application name filter (matched case-insensitively).
    pub app_name: Option<String>,
    /// Whether to return only clips that were saved without a key press.
    pub automatic: bool,
    /// Whether to return recordings of whole games instead of clips.
    pub matches: bool,
    /// Maximum number of records to return (default: [`DEFAULT_QUERY_LIMIT`]).
    pub limit: usize,
    /// Number of matching records to skip for pagination (default: `0`).
    pub offset: usize,
}

impl Default for GalleryFilter {
    fn default() -> Self {
        Self {
            search: None,
            app_name: None,
            automatic: false,
            matches: false,
            limit: DEFAULT_QUERY_LIMIT,
            offset: 0,
        }
    }
}

/// Escapes SQL `LIKE` wildcard characters (`\`, `%`, `_`) using `\` as the escape character.
pub(crate) fn escape_like_pattern(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

/// Executes a filtered, paginated query ordered newest-first (`created_at_unix DESC, id DESC`).
pub(crate) fn query_clips(
    conn: &Connection,
    filter: &GalleryFilter,
) -> Result<Vec<ClipRecord>, RetraceError> {
    let mut clauses = vec![if filter.matches {
        "full_match = 1"
    } else {
        "full_match = 0"
    }];
    let mut bind_values: Vec<Value> = Vec::new();

    if let Some(raw_search) = filter.search.as_deref() {
        let trimmed = raw_search.trim();
        if !trimmed.is_empty() {
            let pattern = format!("%{}%", escape_like_pattern(&trimmed.to_ascii_lowercase()));
            clauses.push(
                "(LOWER(file_name) LIKE ? ESCAPE '\\' OR LOWER(app_name) LIKE ? ESCAPE '\\')",
            );
            bind_values.push(Value::Text(pattern.clone()));
            bind_values.push(Value::Text(pattern));
        }
    }

    if let Some(raw_app) = filter.app_name.as_deref() {
        let trimmed = raw_app.trim();
        if !trimmed.is_empty() {
            clauses.push("app_name = ? COLLATE NOCASE");
            bind_values.push(Value::Text(trimmed.to_string()));
        }
    }

    if filter.automatic {
        clauses.push("auto_kills > 0");
    }

    let mut sql = format!("SELECT {CLIP_SELECT_COLUMNS} FROM clips WHERE ");
    sql.push_str(&clauses.join(" AND "));
    sql.push_str(" ORDER BY created_at_unix DESC, id DESC LIMIT ? OFFSET ?");

    let limit_i64 = i64::try_from(filter.limit).unwrap_or(i64::MAX);
    let offset_i64 = i64::try_from(filter.offset).unwrap_or(i64::MAX);
    bind_values.push(Value::Integer(limit_i64));
    bind_values.push(Value::Integer(offset_i64));

    let mut stmt = conn
        .prepare(&sql)
        .map_err(|err| sqlite_err("failed to prepare gallery query", err))?;

    let rows = stmt
        .query_map(params_from_iter(bind_values.iter()), row_to_clip_record)
        .map_err(|err| sqlite_err("failed to execute gallery query", err))?;

    let mut results = Vec::new();
    for row in rows {
        results.push(row.map_err(|err| sqlite_err("failed to decode queried clip row", err))?);
    }
    Ok(results)
}
