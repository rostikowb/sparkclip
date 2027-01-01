use crate::storage::classifier::{classify_text, ClipKind};
use crate::storage::image_lifecycle::normalize_image_key;
use crate::transform::is_valid_json;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CUSTOM_TITLE_MAX_CHARS: usize = 64;
/// Maximum byte length indexed by `clips.is_json` for the `is:json` search filter.
pub const DB_JSON_INDEX_MAX_BYTES: usize = 512 * 1024;

/// Counts Unicode scalar values (`char`s) consistently across the Rename dialog
/// counter, live draft clamping, and SQLite normalization.
pub fn count_custom_title_chars(text: &str) -> usize {
    text.chars().count()
}

fn sanitize_custom_title_single_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(' ');
            }
            '\n' | '\t' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Clamps an interactive Rename dialog draft to `CUSTOM_TITLE_MAX_CHARS` Unicode
/// scalar values while keeping spaces typed by the user intact.
pub fn clamp_custom_title_draft(raw: &str) -> String {
    let single = sanitize_custom_title_single_line(raw);
    if count_custom_title_chars(&single) <= CUSTOM_TITLE_MAX_CHARS {
        return single;
    }
    single.chars().take(CUSTOM_TITLE_MAX_CHARS).collect()
}

/// Normalizes a submitted custom title for SQLite storage using the exact same
/// Unicode character limit as the Rename dialog counter and draft clamping.
/// Returns `None` when empty or whitespace-only (clearing the title).
pub fn normalize_custom_title(raw: &str) -> Option<String> {
    let single = sanitize_custom_title_single_line(raw);
    let trimmed = single.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clamped: String = trimmed.chars().take(CUSTOM_TITLE_MAX_CHARS).collect();
    let final_trimmed = clamped.trim_end();
    if final_trimmed.is_empty() {
        None
    } else {
        Some(final_trimmed.to_string())
    }
}

#[derive(Debug, Clone)]
pub struct ClipSummary {
    pub id: i64,
    pub kind: ClipKind,
    pub preview_text: String,
    pub text_chars: usize,
    pub line_count: usize,
    pub source_app: String,
    pub language: Option<String>,
    pub thumb_path: Option<String>,
    pub image_width: u32,
    pub image_height: u32,
    pub byte_size: u64,
    pub file_dir: Option<String>,
    pub files: Vec<String>,
    pub pinned: bool,
    pub is_json: bool,
    pub custom_title: Option<String>,
    pub updated_at: i64,
}

impl ClipSummary {
    pub fn visible_custom_title(&self) -> Option<&str> {
        if self.pinned {
            self.custom_title.as_deref().filter(|s| !s.is_empty())
        } else {
            None
        }
    }

    pub fn plain_preview(&self) -> String {
        if self.kind == ClipKind::File {
            let dir = self.file_dir.as_deref().unwrap_or("");
            if !self.files.is_empty() && !dir.is_empty() {
                return self
                    .files
                    .iter()
                    .map(|f| format!("{dir}\\{f}"))
                    .collect::<Vec<_>>()
                    .join("\n");
            }
        }
        self.preview_text.clone()
    }
}

#[derive(Debug, Clone)]
pub struct ClipRecord {
    pub id: i64,
    pub content_hash: String,
    pub kind: ClipKind,
    pub text_content: String,
    pub source_app: String,
    pub language: Option<String>,
    pub image_path: Option<String>,
    pub thumb_path: Option<String>,
    pub image_width: u32,
    pub image_height: u32,
    pub byte_size: u64,
    pub file_dir: Option<String>,
    pub files: Vec<String>,
    pub pinned: bool,
    pub custom_title: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl ClipRecord {
    pub fn visible_custom_title(&self) -> Option<&str> {
        if self.pinned {
            self.custom_title.as_deref().filter(|s| !s.is_empty())
        } else {
            None
        }
    }

    /// Returns the original full file paths stored in `text_content`, preserving files copied
    /// from multiple different directories (e.g., Windows Explorer Search results) without
    /// stripping trailing spaces or Unicode whitespace (e.g., U+00A0).
    pub fn full_file_paths(&self) -> Vec<String> {
        let from_content: Vec<String> = self
            .text_content
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect();
        if !from_content.is_empty() {
            return from_content;
        }
        let dir = self.file_dir.as_deref().unwrap_or("");
        self.files
            .iter()
            .map(|f| {
                if dir.is_empty() {
                    f.clone()
                } else {
                    format!("{dir}\\{f}")
                }
            })
            .collect()
    }

    pub fn plain_text(&self) -> String {
        if self.kind == ClipKind::File {
            let paths = self.full_file_paths();
            if !paths.is_empty() {
                return paths.join("\n");
            }
        }
        self.text_content.clone()
    }
}

pub struct Database {
    conn: Connection,
    db_path: PathBuf,
    images_dir: PathBuf,
}

impl Database {
    pub fn open(db_path: &Path, images_dir: &Path) -> rusqlite::Result<Self> {
        if let Some(parent) = db_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::create_dir_all(images_dir);

        let conn = Connection::open(db_path)?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA temp_store = MEMORY;
            PRAGMA foreign_keys = ON;
            CREATE TABLE IF NOT EXISTS clips (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                content_hash TEXT NOT NULL UNIQUE,
                kind TEXT NOT NULL,
                text_content TEXT NOT NULL DEFAULT '',
                source_app TEXT NOT NULL DEFAULT '',
                language TEXT,
                image_path TEXT,
                thumb_path TEXT,
                image_width INTEGER NOT NULL DEFAULT 0,
                image_height INTEGER NOT NULL DEFAULT 0,
                byte_size INTEGER NOT NULL DEFAULT 0,
                file_dir TEXT,
                files_list TEXT,
                pinned INTEGER NOT NULL DEFAULT 0,
                is_json INTEGER NOT NULL DEFAULT 0,
                search_norm TEXT NOT NULL DEFAULT '',
                custom_title TEXT,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_clips_updated ON clips(updated_at DESC);
            CREATE INDEX IF NOT EXISTS idx_clips_pinned ON clips(pinned, updated_at DESC);
            ",
        )?;
        const CURRENT_SCHEMA_VERSION: i32 = 4;
        let prev_version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if prev_version < CURRENT_SCHEMA_VERSION {
            let tx = conn.unchecked_transaction()?;
            if prev_version < 3 {
                if !Self::table_has_column(&tx, "is_json")? {
                    tx.execute(
                        "ALTER TABLE clips ADD COLUMN is_json INTEGER NOT NULL DEFAULT 0",
                        [],
                    )?;
                }
                if !Self::table_has_column(&tx, "search_norm")? {
                    tx.execute(
                        "ALTER TABLE clips ADD COLUMN search_norm TEXT NOT NULL DEFAULT ''",
                        [],
                    )?;
                }
                // v0.2.0 updated fuzzy::normalize() to fold Turkish/Azerbaijani İ (U+0307) and ı -> i.
                // Reset stale pre-v0.2.0 search_norm values atomically so read-only search works
                // immediately and the background migration worker re-populates them in batches.
                tx.execute(
                    "UPDATE clips SET search_norm = '' WHERE search_norm != ''",
                    [],
                )?;
            }
            if prev_version < 4 && !Self::table_has_column(&tx, "custom_title")? {
                tx.execute("ALTER TABLE clips ADD COLUMN custom_title TEXT", [])?;
            }
            if prev_version < 4 {
                Self::recompute_is_json(&tx)?;
            }
            tx.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)?;
            tx.commit()?;
        }

        Ok(Self {
            conn,
            db_path: db_path.to_path_buf(),
            images_dir: images_dir.to_path_buf(),
        })
    }

    fn compute_is_json(kind: ClipKind, text: &str) -> i64 {
        if matches!(kind, ClipKind::Text | ClipKind::Code)
            && text.len() <= DB_JSON_INDEX_MAX_BYTES
            && is_valid_json(text)
        {
            1
        } else {
            0
        }
    }

    /// Recomputes `is_json` for legacy rows during migration so pre-v0.2.0 JSON clips
    /// (e.g. upgraded from schemas before `is_json` existed) are found by `is:json`.
    fn recompute_is_json(conn: &Connection) -> rusqlite::Result<()> {
        conn.execute(
            "UPDATE clips SET is_json = 0 WHERE kind NOT IN ('text', 'code') AND is_json != 0",
            [],
        )?;

        let updates: Vec<(i64, i64)> = {
            let mut stmt = conn.prepare(
                "SELECT id, text_content, is_json
                 FROM clips
                 WHERE kind IN ('text', 'code')
                   AND (
                       is_json != 0
                       OR (
                           length(CAST(text_content AS BLOB)) <= ?1
                           AND substr(ltrim(text_content, ' ' || char(9) || char(10) || char(13)), 1, 1) IN ('{', '[')
                       )
                   )",
            )?;
            let rows = stmt.query_map(params![DB_JSON_INDEX_MAX_BYTES as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (id, text, old_flag) = row?;
                let new_flag = i64::from(
                    text.len() <= DB_JSON_INDEX_MAX_BYTES && is_valid_json(&text),
                );
                if new_flag != old_flag {
                    out.push((id, new_flag));
                }
            }
            out
        };

        if !updates.is_empty() {
            let mut upd = conn.prepare("UPDATE clips SET is_json = ?1 WHERE id = ?2")?;
            for (id, flag) in updates {
                upd.execute(params![flag, id])?;
            }
        }
        Ok(())
    }

    fn table_has_column(conn: &Connection, col_name: &str) -> rusqlite::Result<bool> {
        let mut stmt = conn.prepare("PRAGMA table_info(clips)")?;
        let cols = stmt.query_map([], |r| r.get::<_, String>(1))?;
        for col in cols {
            if col?.eq_ignore_ascii_case(col_name) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn now_secs() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    pub fn hash_bytes(prefix: &str, data: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(prefix.as_bytes());
        hasher.update(b":");
        hasher.update(data);
        format!("{:x}", hasher.finalize())
    }

    pub fn insert_text(&self, text: &str, source_app: &str) -> rusqlite::Result<i64> {
        let cls = classify_text(text);
        let hash = Self::hash_bytes(cls.kind.as_str(), text.as_bytes());
        let now = Self::now_secs();
        let byte_size = text.len() as i64;
        let json_flag = Self::compute_is_json(cls.kind, text);

        let search_norm = if text.chars().nth(512).is_some() {
            crate::search::fuzzy::normalize(text)
        } else {
            String::new()
        };

        self.conn.execute(
            "INSERT INTO clips (content_hash, kind, text_content, source_app, language, byte_size, is_json, search_norm, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)
             ON CONFLICT(content_hash) DO UPDATE SET
                updated_at = excluded.updated_at,
                is_json = excluded.is_json,
                search_norm = excluded.search_norm,
                source_app = CASE WHEN excluded.source_app != '' THEN excluded.source_app ELSE clips.source_app END",
            params![
                hash,
                cls.kind.as_str(),
                text,
                source_app,
                cls.language,
                byte_size,
                json_flag,
                search_norm,
                now
            ],
        )?;

        self.conn.query_row(
            "SELECT id FROM clips WHERE content_hash = ?1",
            params![hash],
            |r| r.get(0),
        )
    }

    pub fn insert_files(&self, paths: &[String], source_app: &str) -> rusqlite::Result<i64> {
        if paths.is_empty() {
            return Ok(0);
        }
        let joined = paths.join("\n");
        let hash = Self::hash_bytes("file", joined.as_bytes());
        let now = Self::now_secs();

        let first_path = Path::new(&paths[0]);
        let dir = first_path
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let names: Vec<String> = paths
            .iter()
            .map(|p| {
                Path::new(p)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| p.clone())
            })
            .collect();
        let files_list = names.join("\n");
        let search_norm = if joined.chars().nth(512).is_some() {
            crate::search::fuzzy::normalize(&joined)
        } else {
            String::new()
        };

        self.conn.execute(
            "INSERT INTO clips (content_hash, kind, text_content, source_app, byte_size, file_dir, files_list, search_norm, created_at, updated_at)
             VALUES (?1, 'file', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
             ON CONFLICT(content_hash) DO UPDATE SET
                updated_at = excluded.updated_at,
                search_norm = excluded.search_norm,
                source_app = CASE WHEN excluded.source_app != '' THEN excluded.source_app ELSE clips.source_app END",
            params![
                hash,
                joined,
                source_app,
                joined.len() as i64,
                dir,
                files_list,
                search_norm,
                now
            ],
        )?;

        self.conn.query_row(
            "SELECT id FROM clips WHERE content_hash = ?1",
            params![hash],
            |r| r.get(0),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn insert_image(
        &self,
        content_hash: &str,
        full_path: &Path,
        thumb_path: &Path,
        width: u32,
        height: u32,
        byte_size: u64,
        source_app: &str,
    ) -> rusqlite::Result<i64> {
        let now = Self::now_secs();
        let full_s = full_path.to_string_lossy().to_string();
        let thumb_s = thumb_path.to_string_lossy().to_string();

        self.conn.execute(
            "INSERT INTO clips (content_hash, kind, text_content, source_app, image_path, thumb_path, image_width, image_height, byte_size, created_at, updated_at)
             VALUES (?1, 'image', '', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
             ON CONFLICT(content_hash) DO UPDATE SET
                updated_at = excluded.updated_at,
                source_app = CASE WHEN excluded.source_app != '' THEN excluded.source_app ELSE clips.source_app END",
            params![
                content_hash,
                source_app,
                full_s,
                thumb_s,
                width as i64,
                height as i64,
                byte_size as i64,
                now
            ],
        )?;

        self.conn.query_row(
            "SELECT id FROM clips WHERE content_hash = ?1",
            params![content_hash],
            |r| r.get(0),
        )
    }

    #[cfg(test)]
    pub fn set_query_only(&self, on: bool) -> rusqlite::Result<()> {
        self.conn
            .execute_batch(if on { "PRAGMA query_only = ON;" } else { "PRAGMA query_only = OFF;" })
    }

    #[cfg(test)]
    pub fn list_all(&self) -> rusqlite::Result<Vec<ClipRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, content_hash, kind, text_content, source_app, language,
                    image_path, thumb_path, image_width, image_height, byte_size,
                    file_dir, files_list, pinned, custom_title, created_at, updated_at
             FROM clips
             ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = stmt.query_map([], Self::map_row)?;
        rows.collect()
    }

    pub fn list_summaries(&self) -> rusqlite::Result<Vec<ClipSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, substr(text_content, 1, 512), length(text_content),
                    CASE WHEN text_content = '' THEN 0
                         ELSE (length(text_content) - length(replace(text_content, char(10), '')) + 1)
                    END,
                    source_app, language, thumb_path, image_width, image_height,
                    byte_size, file_dir, files_list, pinned, is_json, custom_title, updated_at
             FROM clips
             ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = stmt.query_map([], Self::map_summary_row)?;
        rows.collect()
    }

    pub fn has_pending_search_norm_backfill(&self) -> rusqlite::Result<bool> {
        let pending: i64 = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM clips WHERE length(text_content) > 512 AND search_norm = '')",
            [],
            |r| r.get(0),
        )?;
        Ok(pending != 0)
    }

    /// Backfills up to `batch_size` legacy rows (>512 chars with empty `search_norm`)
    /// strictly after `after_id` using an ID cursor so callers can release the DB lock
    /// between batches without re-scanning from the start.
    pub fn backfill_search_norm_batch(
        &self,
        after_id: i64,
        batch_size: usize,
    ) -> rusqlite::Result<Option<i64>> {
        let batch: Vec<(i64, String)> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, text_content FROM clips
                 WHERE id > ?1 AND length(text_content) > 512 AND search_norm = ''
                 ORDER BY id ASC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![after_id, batch_size as i64], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            out
        };
        let Some(&(last_id, _)) = batch.last() else {
            return Ok(None);
        };
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut upd = tx.prepare("UPDATE clips SET search_norm = ?1 WHERE id = ?2")?;
            for (id, txt) in batch {
                let norm = crate::search::fuzzy::normalize(&txt);
                upd.execute(params![norm, id])?;
            }
        }
        tx.commit()?;
        Ok(Some(last_id))
    }

    /// Pure read-only deep search across long (>512 char) records.
    /// - Scans pre-normalized `search_norm` rows directly in SQLite (~5 ms).
    /// - Falls back in-memory for any still-unmigrated legacy rows (`search_norm = ''`)
    ///   without writing to SQLite, so deep search never stalls on write locks and
    ///   continues working even on a read-only database or full disk.
    pub fn search_deep_ids(&self, query_lower: &str) -> rusqlite::Result<HashSet<i64>> {
        let norm_query = crate::search::fuzzy::normalize(query_lower.trim());
        if norm_query.is_empty() {
            return Ok(HashSet::new());
        }
        let terms: Vec<&str> = norm_query.split_whitespace().collect();
        if terms.is_empty() {
            return Ok(HashSet::new());
        }

        // 1. Fast indexed SQLite scan over pre-normalized Unicode text
        let mut sql =
            String::from("SELECT id FROM clips WHERE length(text_content) > 512 AND search_norm != ''");
        for idx in 1..=terms.len() {
            sql.push_str(&format!(" AND instr(search_norm, ?{idx}) > 0"));
        }
        let mut stmt = self.conn.prepare(&sql)?;
        let mut hits: HashSet<i64> = stmt
            .query_map(rusqlite::params_from_iter(terms.iter()), |r| {
                r.get::<_, i64>(0)
            })?
            .filter_map(Result::ok)
            .collect();

        // 2. Read-only fallback for any legacy rows not yet backfilled by the background worker
        let mut legacy_stmt = self.conn.prepare(
            "SELECT id, text_content FROM clips WHERE length(text_content) > 512 AND search_norm = ''",
        )?;
        let legacy_rows =
            legacy_stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
        for row in legacy_rows.flatten() {
            let norm = crate::search::fuzzy::normalize(&row.1);
            if terms.iter().all(|t| norm.contains(t)) {
                hits.insert(row.0);
            }
        }

        // 3. Cross-field deep match for pinned named long clips (>512 chars):
        // allows queries combining terms from `custom_title` and tail text past char 512,
        // while strictly excluding unpinned rows so hidden titles can never match.
        // Queries only lightweight metadata first so multi-MB `search_norm`/`text_content`
        // columns are never copied into Rust memory on every keystroke.
        let pinned_named: Vec<(i64, String, bool)> = {
            let mut stmt = self.conn.prepare(
                "SELECT id, custom_title, (search_norm != '')
                 FROM clips
                 WHERE pinned != 0
                   AND custom_title IS NOT NULL
                   AND custom_title != ''
                   AND length(text_content) > 512",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? != 0,
                ))
            })?;
            rows.filter_map(Result::ok).collect()
        };

        for (id, title, has_search_norm) in pinned_named {
            if hits.contains(&id) {
                continue;
            }
            let title_norm = crate::search::fuzzy::normalize(&title);
            let missing_terms: Vec<&str> = terms
                .iter()
                .copied()
                .filter(|t| !title_norm.contains(t))
                .collect();
            if missing_terms.is_empty() {
                hits.insert(id);
                continue;
            }
            // If `custom_title` matched zero terms, Steps 1 & 2 already tested all `terms`
            // against the full body (`search_norm` / `text_content`).
            if missing_terms.len() == terms.len() {
                continue;
            }

            if has_search_norm {
                let mut check_sql = String::from("SELECT 1 FROM clips WHERE id = ?1");
                for idx in 0..missing_terms.len() {
                    check_sql.push_str(&format!(" AND instr(search_norm, ?{}) > 0", idx + 2));
                }
                let mut check_stmt = self.conn.prepare(&check_sql)?;
                let mut bind_vals: Vec<rusqlite::types::Value> =
                    Vec::with_capacity(missing_terms.len() + 1);
                bind_vals.push(rusqlite::types::Value::Integer(id));
                for t in &missing_terms {
                    bind_vals.push(rusqlite::types::Value::Text((*t).to_string()));
                }
                let matched = check_stmt
                    .query_row(rusqlite::params_from_iter(bind_vals), |_| Ok(()))
                    .optional()?
                    .is_some();
                if matched {
                    hits.insert(id);
                }
            } else if let Some(text_content) = self
                .conn
                .query_row(
                    "SELECT text_content FROM clips WHERE id = ?1",
                    params![id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
            {
                let body_norm = crate::search::fuzzy::normalize(&text_content);
                if missing_terms.iter().all(|t| body_norm.contains(t)) {
                    hits.insert(id);
                }
            }
        }

        Ok(hits)
    }

    pub fn get_by_id(&self, id: i64) -> rusqlite::Result<Option<ClipRecord>> {
        self.conn
            .query_row(
                "SELECT id, content_hash, kind, text_content, source_app, language,
                        image_path, thumb_path, image_width, image_height, byte_size,
                        file_dir, files_list, pinned, custom_title, created_at, updated_at
                 FROM clips WHERE id = ?1",
                params![id],
                Self::map_row,
            )
            .optional()
    }

    /// Sets or clears `custom_title` on a pinned clip.
    /// Returns `Ok(Some(normalized))` when a pinned row was updated, or `Ok(None)` if
    /// the clip does not exist or is not pinned.
    pub fn set_custom_title(
        &self,
        id: i64,
        raw_title: Option<&str>,
    ) -> rusqlite::Result<Option<Option<String>>> {
        let normalized = raw_title.and_then(normalize_custom_title);
        let changed = self.conn.execute(
            "UPDATE clips SET custom_title = ?1 WHERE id = ?2 AND pinned != 0",
            params![normalized, id],
        )?;
        if changed > 0 {
            Ok(Some(normalized))
        } else {
            Ok(None)
        }
    }

    /// Toggles pin WITHOUT changing updated_at so history order and shortcuts 1-9 stay stable.
    pub fn toggle_pin(&self, id: i64) -> rusqlite::Result<bool> {
        let cur: bool = self.conn.query_row(
            "SELECT pinned != 0 FROM clips WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        let next = !cur;
        self.conn.execute(
            "UPDATE clips SET pinned = ?1 WHERE id = ?2",
            params![if next { 1 } else { 0 }, id],
        )?;
        Ok(next)
    }

    /// Updates ONLY `updated_at` to the current Unix timestamp in seconds without modifying
    /// `created_at`, `source_app`, `pinned`, or any content fields.
    pub fn touch_updated_at(&self, id: i64) -> rusqlite::Result<i64> {
        let now = Self::now_secs();
        self.conn.execute(
            "UPDATE clips SET updated_at = ?1 WHERE id = ?2",
            params![now, id],
        )?;
        Ok(now)
    }

    pub fn delete_by_id(&self, id: i64) -> rusqlite::Result<Option<ClipRecord>> {
        let existing = self.get_by_id(id)?;
        if existing.is_some() {
            self.conn.execute("DELETE FROM clips WHERE id = ?1", params![id])?;
        }
        Ok(existing)
    }

    pub fn restore_record(&self, rec: &ClipRecord) -> rusqlite::Result<i64> {
        let files_list = if rec.files.is_empty() {
            None
        } else {
            Some(rec.files.join("\n"))
        };
        let is_json = Self::compute_is_json(rec.kind, &rec.text_content);
        let search_norm = if rec.text_content.chars().nth(512).is_some() {
            crate::search::fuzzy::normalize(&rec.text_content)
        } else {
            String::new()
        };
        let custom_title = rec
            .custom_title
            .as_deref()
            .and_then(normalize_custom_title);
        // Avoid `INSERT OR REPLACE`, which would silently overwrite an unrelated ID or
        // discard fresher `updated_at`/`source_app` if the user re-copied the same content
        // during the 5-second Undo window (R4-06).
        self.conn.execute(
            "INSERT INTO clips
             (id, content_hash, kind, text_content, source_app, language,
              image_path, thumb_path, image_width, image_height, byte_size,
              file_dir, files_list, pinned, is_json, search_norm, custom_title, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
             ON CONFLICT(content_hash) DO UPDATE SET
                pinned = CASE WHEN clips.pinned != 0 OR excluded.pinned != 0 THEN 1 ELSE 0 END,
                custom_title = COALESCE(NULLIF(clips.custom_title, ''), NULLIF(excluded.custom_title, '')),
                created_at = MIN(clips.created_at, excluded.created_at),
                updated_at = MAX(clips.updated_at, excluded.updated_at),
                source_app = CASE WHEN clips.source_app != '' THEN clips.source_app ELSE excluded.source_app END,
                is_json = excluded.is_json,
                search_norm = excluded.search_norm",
            params![
                rec.id,
                rec.content_hash,
                rec.kind.as_str(),
                rec.text_content,
                rec.source_app,
                rec.language,
                rec.image_path,
                rec.thumb_path,
                rec.image_width as i64,
                rec.image_height as i64,
                rec.byte_size as i64,
                rec.file_dir,
                files_list,
                if rec.pinned { 1 } else { 0 },
                is_json,
                search_norm,
                custom_title,
                rec.created_at,
                rec.updated_at,
            ],
        )?;
        self.conn.query_row(
            "SELECT id FROM clips WHERE content_hash = ?1",
            params![rec.content_hash],
            |r| r.get(0),
        )
    }

    #[cfg(test)]
    pub fn clear_unpinned(&self) -> rusqlite::Result<usize> {
        self.clear_unpinned_with_protected(&HashSet::new())
    }

    pub fn clear_unpinned_with_protected(
        &self,
        protected: &HashSet<String>,
    ) -> rusqlite::Result<usize> {
        let mut stmt = self.conn.prepare(
            "SELECT image_path, thumb_path FROM clips WHERE pinned = 0 AND (image_path IS NOT NULL OR thumb_path IS NOT NULL)",
        )?;
        let paths: Vec<(Option<String>, Option<String>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .filter_map(Result::ok)
            .collect();

        let removed = self.conn.execute("DELETE FROM clips WHERE pinned = 0", [])?;
        for (full, thumb) in paths {
            self.delete_image_pair_if_unreferenced(full.as_deref(), thumb.as_deref(), protected);
        }
        Ok(removed)
    }

    #[cfg(test)]
    pub fn prune(&self, limit: usize, retention_days: u32) -> rusqlite::Result<usize> {
        self.prune_with_protected(limit, retention_days, &HashSet::new())
    }

    pub fn prune_with_protected(
        &self,
        limit: usize,
        retention_days: u32,
        protected: &HashSet<String>,
    ) -> rusqlite::Result<usize> {
        let mut removed = 0usize;

        if retention_days > 0 {
            let cutoff = Self::now_secs() - (retention_days as i64 * 86_400);
            let mut stmt = self.conn.prepare(
                "SELECT id, image_path, thumb_path FROM clips WHERE pinned = 0 AND updated_at < ?1",
            )?;
            let expired: Vec<(i64, Option<String>, Option<String>)> = stmt
                .query_map(params![cutoff], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .filter_map(Result::ok)
                .collect();

            for (id, full, thumb) in expired {
                self.conn.execute("DELETE FROM clips WHERE id = ?1", params![id])?;
                self.delete_image_pair_if_unreferenced(full.as_deref(), thumb.as_deref(), protected);
                removed += 1;
            }
        }

        if limit > 0 {
            let mut stmt = self.conn.prepare(
                "SELECT id, image_path, thumb_path FROM clips
                 WHERE pinned = 0
                 ORDER BY updated_at DESC, id DESC
                 LIMIT -1 OFFSET ?1",
            )?;
            let excess: Vec<(i64, Option<String>, Option<String>)> = stmt
                .query_map(params![limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .filter_map(Result::ok)
                .collect();

            for (id, full, thumb) in excess {
                self.conn.execute("DELETE FROM clips WHERE id = ?1", params![id])?;
                self.delete_image_pair_if_unreferenced(full.as_deref(), thumb.as_deref(), protected);
                removed += 1;
            }
        }

        Ok(removed)
    }

    pub fn storage_bytes(&self) -> u64 {
        let mut total = fs::metadata(&self.db_path).map(|m| m.len()).unwrap_or(0);
        if let Ok(entries) = fs::read_dir(&self.images_dir) {
            for e in entries.flatten() {
                if let Ok(m) = e.metadata() {
                    total += m.len();
                }
            }
        }
        total
    }

    pub fn delete_image_pair_if_unreferenced(
        &self,
        image_path: Option<&str>,
        thumb_path: Option<&str>,
        protected: &HashSet<String>,
    ) {
        if let Some(p) = image_path {
            let is_protected = normalize_image_key(p).is_some_and(|k| protected.contains(&k));
            if !is_protected {
                let count: i64 = self
                    .conn
                    .query_row(
                        "SELECT COUNT(*) FROM clips WHERE image_path = ?1",
                        params![p],
                        |r| r.get(0),
                    )
                    .unwrap_or(1);
                if count == 0 {
                    let _ = fs::remove_file(p);
                }
            }
        }
        if let Some(p) = thumb_path {
            let is_protected = normalize_image_key(p).is_some_and(|k| protected.contains(&k));
            if !is_protected {
                let count: i64 = self
                    .conn
                    .query_row(
                        "SELECT COUNT(*) FROM clips WHERE thumb_path = ?1",
                        params![p],
                        |r| r.get(0),
                    )
                    .unwrap_or(1);
                if count == 0 {
                    let _ = fs::remove_file(p);
                }
            }
        }
    }

    #[cfg(test)]
    pub fn cleanup_image_files_if_unreferenced(&self, rec: &ClipRecord) {
        self.cleanup_image_files_if_unreferenced_with_protected(rec, &HashSet::new());
    }

    pub fn cleanup_image_files_if_unreferenced_with_protected(
        &self,
        rec: &ClipRecord,
        protected: &HashSet<String>,
    ) {
        self.delete_image_pair_if_unreferenced(
            rec.image_path.as_deref(),
            rec.thumb_path.as_deref(),
            protected,
        );
    }

    #[cfg(test)]
    pub fn cleanup_orphaned_images(&self) -> rusqlite::Result<usize> {
        self.cleanup_orphaned_images_with_protected(&HashSet::new())
    }

    /// Fail-closed orphan PNG cleanup:
    /// - Aborts with `Err` and deletes NOTHING if reading live rows from SQLite fails.
    /// - Skips deletion if the DB is completely empty (guards against unexpected DB recreation).
    /// - Respects `protected` filenames (active workers & Undo buffer).
    /// - Only touches SparkClip-owned `img_*.png` files, never foreign user PNGs.
    pub fn cleanup_orphaned_images_with_protected(
        &self,
        protected: &HashSet<String>,
    ) -> rusqlite::Result<usize> {
        let total_rows: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM clips", [], |r| r.get(0))?;
        if total_rows == 0 {
            return Ok(0);
        }

        let mut live: HashSet<String> = protected.clone();
        let mut stmt = self.conn.prepare(
            "SELECT image_path, thumb_path FROM clips WHERE image_path IS NOT NULL OR thumb_path IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?))
        })?;
        for row in rows {
            let (full, thumb) = row?;
            if let Some(p) = full
                && let Some(name) = Path::new(&p).file_name()
            {
                live.insert(name.to_string_lossy().to_ascii_lowercase());
            }
            if let Some(p) = thumb
                && let Some(name) = Path::new(&p).file_name()
            {
                live.insert(name.to_string_lossy().to_ascii_lowercase());
            }
        }

        let mut removed = 0usize;
        if let Ok(entries) = fs::read_dir(&self.images_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Some(name) = path.file_name() {
                    let lower = name.to_string_lossy().to_ascii_lowercase();
                    if lower.starts_with("img_")
                        && lower.ends_with(".png")
                        && !live.contains(&lower)
                        && fs::remove_file(&path).is_ok()
                    {
                        removed += 1;
                    }
                }
            }
        }
        removed += crate::storage::images::cleanup_stale_image_tmp_files(&self.images_dir, protected);
        Ok(removed)
    }

    fn map_summary_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClipSummary> {
        let kind_s: String = row.get(1)?;
        let files_raw: Option<String> = row.get(12)?;
        let files = files_raw
            .map(|s| s.lines().filter(|l| !l.is_empty()).map(String::from).collect())
            .unwrap_or_default();

        Ok(ClipSummary {
            id: row.get(0)?,
            kind: ClipKind::from_db(&kind_s),
            preview_text: row.get(2)?,
            text_chars: row.get::<_, i64>(3)?.max(0) as usize,
            line_count: row.get::<_, i64>(4)?.max(0) as usize,
            source_app: row.get(5)?,
            language: row.get(6)?,
            thumb_path: row.get(7)?,
            image_width: row.get::<_, i64>(8)?.max(0) as u32,
            image_height: row.get::<_, i64>(9)?.max(0) as u32,
            byte_size: row.get::<_, i64>(10)?.max(0) as u64,
            file_dir: row.get(11)?,
            files,
            pinned: row.get::<_, i64>(13)? != 0,
            is_json: row.get::<_, i64>(14)? != 0,
            custom_title: row.get::<_, Option<String>>(15)?.filter(|s| !s.is_empty()),
            updated_at: row.get(16)?,
        })
    }

    fn map_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClipRecord> {
        let kind_s: String = row.get(2)?;
        let files_raw: Option<String> = row.get(12)?;
        let files = files_raw
            .map(|s| s.lines().filter(|l| !l.is_empty()).map(String::from).collect())
            .unwrap_or_default();

        Ok(ClipRecord {
            id: row.get(0)?,
            content_hash: row.get(1)?,
            kind: ClipKind::from_db(&kind_s),
            text_content: row.get(3)?,
            source_app: row.get(4)?,
            language: row.get(5)?,
            image_path: row.get(6)?,
            thumb_path: row.get(7)?,
            image_width: row.get::<_, i64>(8)?.max(0) as u32,
            image_height: row.get::<_, i64>(9)?.max(0) as u32,
            byte_size: row.get::<_, i64>(10)?.max(0) as u64,
            file_dir: row.get(11)?,
            files,
            pinned: row.get::<_, i64>(13)? != 0,
            custom_title: row.get::<_, Option<String>>(14)?.filter(|s| !s.is_empty()),
            created_at: row.get(15)?,
            updated_at: row.get(16)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedup_pin_undo_and_clear_unpinned() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("test.db"), &dir.path().join("images")).unwrap();

        let id1 = db.insert_text("https://github.com/slint-ui/slint", "Edge").unwrap();
        let id2 = db.insert_text("#A78BFA", "Figma").unwrap();
        let id1_dup = db.insert_text("https://github.com/slint-ui/slint", "Chrome").unwrap();
        assert_eq!(id1, id1_dup);

        assert!(db.toggle_pin(id1).unwrap());
        let all = db.list_all().unwrap();
        assert_eq!(all.len(), 2);

        let deleted = db.delete_by_id(id2).unwrap().unwrap();
        assert_eq!(db.list_all().unwrap().len(), 1);

        db.restore_record(&deleted).unwrap();
        assert_eq!(db.list_all().unwrap().len(), 2);

        let removed = db.clear_unpinned().unwrap();
        assert_eq!(removed, 1);
        let remaining = db.list_all().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, id1);
        assert!(remaining[0].pinned);
    }

    #[test]
    fn summaries_avoid_loading_large_blobs_and_deep_search_finds_tail_text() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("test.db"), &dir.path().join("images")).unwrap();

        let big_body = format!("{}\nTAIL_NEEDLE_XYZ", "a".repeat(100 * 1024));
        let id_big = db.insert_text(&big_body, "Code").unwrap();
        let id_json = db.insert_text(r#"{"spark": true, "count": 42}"#, "Terminal").unwrap();

        let summaries = db.list_summaries().unwrap();
        assert_eq!(summaries.len(), 2);

        let big_s = summaries.iter().find(|s| s.id == id_big).unwrap();
        assert!(big_s.preview_text.chars().count() <= 512);
        assert_eq!(big_s.text_chars, big_body.chars().count());
        assert_eq!(big_s.line_count, 2);
        assert!(!big_s.is_json);

        let json_s = summaries.iter().find(|s| s.id == id_json).unwrap();
        assert!(json_s.is_json);

        let deep_hits = db.search_deep_ids("tail_needle_xyz").unwrap();
        assert!(deep_hits.contains(&id_big));
        assert!(!deep_hits.contains(&id_json));
    }

    #[test]
    fn stress_1000_items_regression() {
        use crate::storage::images::save_rgba_image;
        use image::{Rgba, RgbaImage};
        use std::time::Instant;

        let seed_env = std::env::var_os("SPARKCLIP_BENCH_SEED_DIR").filter(|v| !v.is_empty());
        let temp_holder = if seed_env.is_none() {
            Some(tempfile::tempdir().unwrap())
        } else {
            None
        };
        let root_dir = seed_env
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| temp_holder.as_ref().unwrap().path().to_path_buf());
        let images_dir = root_dir.join("images");
        let db = Database::open(&root_dir.join("history.db"), &images_dir).unwrap();

        let big_pad = "Lorem ipsum dolor sit amet, consectetur adipiscing elit. ".repeat(1850);
        db.conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
        for i in 0..1000usize {
            if i % 5 == 0 {
                let seed_v = (i / 5) as u8;
                let mut rgba = RgbaImage::new(320, 180);
                for (x, y, px) in rgba.enumerate_pixels_mut() {
                    *px = Rgba([
                        (x as u8).wrapping_add(seed_v),
                        (y as u8).wrapping_mul(2).wrapping_add(seed_v),
                        seed_v.wrapping_mul(3),
                        255,
                    ]);
                }
                let saved = save_rgba_image(&rgba, &images_dir).unwrap();
                db.insert_image(
                    &saved.content_hash,
                    &saved.full_path,
                    &saved.thumb_path,
                    1920,
                    1080,
                    saved.byte_size.max(64 * 1024),
                    "SnippingTool.exe",
                )
                .unwrap();
            } else if i % 20 == 8 {
                // 50 large ~100KB blobs (indices 8, 28, ..., 248, ..., 988)
                if (i / 20) % 2 == 0 {
                    let json = format!(r#"{{"id":{i},"payload":"{big_pad}","tail":"TAIL_NEEDLE_{i}"}}"#);
                    db.insert_text(&json, "Code.exe").unwrap();
                } else {
                    let big = format!("[Log #{i}] {big_pad}\nTAIL_NEEDLE_{i}");
                    db.insert_text(&big, "WindowsTerminal.exe").unwrap();
                }
            } else if i % 5 == 2 {
                db.insert_text(
                    &format!("https://github.com/rostikowb/sparkclip/issues/{i}?ref=stress_{i}"),
                    "chrome.exe",
                )
                .unwrap();
            } else if i % 5 == 3 {
                db.insert_text(
                    &format!("fn clip_{i}(y: f32) -> f32 {{ (y * 0.95).clamp(-68000.0, 0.0) }}"),
                    "Code.exe",
                )
                .unwrap();
            } else {
                db.insert_text(
                    &format!("[#{i}] Стрес-тест 1000 записів: віртуалізація списку та стабільний буфер"),
                    "Telegram.exe",
                )
                .unwrap();
            }
        }
        db.conn.execute_batch("COMMIT;").unwrap();

        let t_load = Instant::now();
        let summaries = db.list_summaries().unwrap();
        let db_load_ms = t_load.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(summaries.len(), 1000);
        println!("STRESS_1000_DB_LOAD_MS={db_load_ms:.2}");
        if cfg!(debug_assertions) {
            assert!(db_load_ms < 800.0, "Debug list_summaries took {db_load_ms:.2} ms");
        } else {
            assert!(db_load_ms < 250.0, "Release list_summaries took {db_load_ms:.2} ms");
        }

        let summary_bytes: usize = summaries
            .iter()
            .map(|s| {
                s.preview_text.len()
                    + s.source_app.len()
                    + s.language.as_deref().map_or(0, str::len)
                    + s.thumb_path.as_deref().map_or(0, str::len)
                    + s.file_dir.as_deref().map_or(0, str::len)
                    + s.custom_title.as_deref().map_or(0, str::len)
                    + s.files.iter().map(String::len).sum::<usize>()
            })
            .sum();
        let summary_kb = summary_bytes as f64 / 1024.0;
        println!("STRESS_1000_SUMMARIES_RAM_KB={summary_kb:.1}");
        assert!(summary_kb < 1024.0, "Summaries string footprint too big: {summary_kb:.1} KB");

        let t_search = Instant::now();
        let hits = db.search_deep_ids("tail_needle_248").unwrap();
        let search_ms = t_search.elapsed().as_secs_f64() * 1000.0;
        println!("STRESS_1000_DEEP_SEARCH_MS={search_ms:.2}");
        assert!(!hits.is_empty(), "Deep search should find tail_needle_248");
        if cfg!(debug_assertions) {
            assert!(search_ms < 250.0, "Debug deep search took {search_ms:.2} ms");
        } else {
            assert!(search_ms < 100.0, "Release deep search took {search_ms:.2} ms");
        }

        // Measure real Cyrillic deep search with apostrophe normalization on a >= 100 KiB blob
        let cyr_pad = "український текст для тестування швидкого пошуку в буфері обміну. ".repeat(900);
        let cyr_blob = format!("{cyr_pad}\nПОЛУМ’Я_МАРКЕР_999");
        assert!(
            cyr_blob.len() >= 100 * 1024,
            "Cyrillic benchmark blob must be >= 100 KiB, got {} bytes",
            cyr_blob.len()
        );
        let cyr_id = db.insert_text(&cyr_blob, "Notepad").unwrap();
        let t_cyr = Instant::now();
        let cyr_hits = db.search_deep_ids("полум'я_маркер_999").unwrap();
        let cyr_ms = t_cyr.elapsed().as_secs_f64() * 1000.0;
        println!("STRESS_1000_CYRILLIC_SEARCH_MS={cyr_ms:.2}");
        assert!(cyr_hits.contains(&cyr_id));
        if cfg!(debug_assertions) {
            assert!(
                cyr_ms < 250.0,
                "Debug Cyrillic deep search took {cyr_ms:.2} ms"
            );
        } else {
            assert!(
                cyr_ms < 100.0,
                "Release Cyrillic deep search took {cyr_ms:.2} ms"
            );
        }
        let _ = db.delete_by_id(cyr_id);

        // Measure real 4K (3840x2160) PNG -> DIB decode latency used on async screenshot paste
        let tmp_4k = tempfile::tempdir().unwrap();
        let mut img_4k = image::RgbaImage::new(3840, 2160);
        for (x, y, px) in img_4k.enumerate_pixels_mut() {
            *px = image::Rgba([(x & 0xFF) as u8, (y & 0xFF) as u8, 96, 255]);
        }
        let saved_4k = crate::storage::images::save_rgba_image(&img_4k, tmp_4k.path()).unwrap();
        let t_4k = Instant::now();
        let dib_4k = crate::storage::images::load_png_as_dib(&saved_4k.full_path).expect("4K DIB");
        let decode_4k_ms = t_4k.elapsed().as_secs_f64() * 1000.0;
        println!("STRESS_4K_PNG_DECODE_MS={decode_4k_ms:.2}");
        assert!(dib_4k.len() > 3840 * 2160 * 4);

        // Virtualized viewport math check over 1000 items (top, middle, bottom)
        let mut offsets = Vec::with_capacity(summaries.len());
        let mut y = 8.0f32;
        for s in &summaries {
            offsets.push(y);
            y += match s.kind {
                ClipKind::Text => 84.0,
                ClipKind::Image => 80.0,
                _ => 64.0,
            };
        }
        let total_h = y + 8.0;
        let max_scroll = (total_h - 480.0).max(0.0);
        let mut max_mounted = 0usize;
        for raw_y in [0.0f32, -35_000.0f32, -max_scroll] {
            let top_y = (-raw_y).clamp(0.0, max_scroll);
            let win_top = (top_y - 420.0).max(0.0);
            let win_bot = top_y + 480.0 + 420.0;
            let start = offsets.partition_point(|&oy| oy < win_top).saturating_sub(1);
            let end = offsets.partition_point(|&oy| oy <= win_bot).max(start + 1).min(summaries.len());
            max_mounted = max_mounted.max(end - start);
        }
        println!("STRESS_1000_MAX_MOUNTED_ROWS={max_mounted}");
        assert!(max_mounted <= 25, "Too many mounted rows: {max_mounted}");

        if seed_env.is_none() {
            let removed = db.prune(500, 30).unwrap();
            assert_eq!(removed, 500);
            assert_eq!(db.list_summaries().unwrap().len(), 500);
        }
    }

    #[test]
    fn multi_folder_files_preserve_original_paths() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("h.db"), &dir.path().join("img")).unwrap();
        let orig = vec![
            r"C:\FolderA\report.pdf".to_string(),
            r"D:\FolderB\photo.png".to_string(),
            "E:\\Deep\\Path\\notes\u{00A0}".to_string(),
        ];
        let id = db.insert_files(&orig, "Explorer").unwrap();
        let rec = db.get_by_id(id).unwrap().expect("record");
        assert_eq!(rec.full_file_paths(), orig);
        assert_eq!(rec.plain_text(), orig.join("\n"));

        // Long multi-file list (>512 chars) populates search_norm immediately (no pending backfill)
        let mut many: Vec<String> = (0..30)
            .map(|i| format!(r"C:\Users\Developer\Documents\Project_{i}\sub_folder\file_{i}.txt"))
            .collect();
        many.push(r"D:\Archive\ПОЛУМ’Я_TAIL_FILE.pdf".to_string());
        let id_many = db.insert_files(&many, "Explorer").unwrap();
        assert!(!db.has_pending_search_norm_backfill().unwrap());
        let hits = db.search_deep_ids("полум'я_tail_file").unwrap();
        assert!(hits.contains(&id_many));
    }

    #[test]
    fn deep_search_matches_uppercase_cyrillic_and_apostrophes_past_512() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("h.db"), &dir.path().join("img")).unwrap();
        let long = format!("{} ПОЛУМ’Я і ЗІРКА", "абвг ".repeat(140));
        let id = db.insert_text(&long, "Notepad").unwrap();

        let hits = db.search_deep_ids("полум'я зірка").unwrap();
        assert!(hits.contains(&id), "Expected deep search to match uppercase Cyrillic + apostrophe");
    }

    #[test]
    fn undo_cleanup_keeps_re_copied_image_and_orphan_cleanup_is_fail_closed() {
        let dir = tempfile::tempdir().unwrap();
        let img_dir = dir.path().join("img");
        let db = Database::open(&dir.path().join("h.db"), &img_dir).unwrap();

        let full = img_dir.join("img_abc123.png");
        let thumb = img_dir.join("img_abc123_thumb.png");
        let orphan = img_dir.join("img_stale_orphan.png");
        let foreign = img_dir.join("user_photo.png");
        fs::write(&full, b"png-data").unwrap();
        fs::write(&thumb, b"thumb-data").unwrap();
        fs::write(&orphan, b"orphan-data").unwrap();
        fs::write(&foreign, b"user-data").unwrap();

        // On empty DB, orphan cleanup deletes NOTHING (guards against fresh DB recreation)
        assert_eq!(db.cleanup_orphaned_images().unwrap(), 0);
        assert!(orphan.exists());
        assert!(foreign.exists());

        let id1 = db.insert_image("img_abc123", &full, &thumb, 100, 100, 8, "App").unwrap();
        let deleted = db.delete_by_id(id1).unwrap().expect("deleted");

        // User re-copies the exact same screenshot before the 5s undo timer expires
        let _id2 = db.insert_image("img_abc123", &full, &thumb, 100, 100, 8, "App").unwrap();
        db.cleanup_image_files_if_unreferenced(&deleted);

        assert!(full.exists(), "Live re-copied PNG must NOT be deleted by stale undo timer");
        assert!(thumb.exists(), "Live re-copied thumb must NOT be deleted by stale undo timer");

        // Orphan cleanup removes ONLY unreferenced SparkClip `img_*.png`, never foreign PNGs
        let removed = db.cleanup_orphaned_images().unwrap();
        assert_eq!(removed, 1);
        assert!(!orphan.exists());
        assert!(full.exists());
        assert!(foreign.exists(), "Foreign PNG must never be deleted");
    }

    #[test]
    fn orphan_cleanup_removes_unprotected_stale_png_tmp_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let img_dir = dir.path().join("img");
        let db = Database::open(&dir.path().join("h.db"), &img_dir).unwrap();

        let full = img_dir.join("img_live1.png");
        let thumb = img_dir.join("img_live1_thumb.png");
        fs::write(&full, b"live-png").unwrap();
        fs::write(&thumb, b"live-thumb").unwrap();
        db.insert_image("img_live1", &full, &thumb, 10, 10, 8, "App")
            .unwrap();

        let stale_tmp = img_dir.join("img_live1.png.tmp.9999.0");
        let protected_tmp = img_dir.join("img_busy2.png.tmp.8888.1");
        let foreign_tmp = img_dir.join("other.png.tmp.1");
        fs::write(&stale_tmp, b"partial").unwrap();
        fs::write(&protected_tmp, b"in-flight").unwrap();
        fs::write(&foreign_tmp, b"foreign").unwrap();

        let mut protected = HashSet::new();
        protected.insert("img_busy2.png".to_string());

        let removed = db
            .cleanup_orphaned_images_with_protected(&protected)
            .unwrap();
        assert_eq!(removed, 1);
        assert!(!stale_tmp.exists());
        assert!(protected_tmp.exists());
        assert!(foreign_tmp.exists());
        assert!(full.exists());
        assert!(thumb.exists());
    }

    #[test]
    fn migrates_v013_schema_backfills_cyrillic_and_restores_json_on_undo() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy_v013.db");
        let img_dir = dir.path().join("img");

        // Build an authentic v0.1.3 schema WITHOUT `search_norm`
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE clips (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    content_hash TEXT NOT NULL UNIQUE,
                    kind TEXT NOT NULL,
                    text_content TEXT NOT NULL DEFAULT '',
                    source_app TEXT NOT NULL DEFAULT '',
                    language TEXT,
                    image_path TEXT,
                    thumb_path TEXT,
                    image_width INTEGER NOT NULL DEFAULT 0,
                    image_height INTEGER NOT NULL DEFAULT 0,
                    byte_size INTEGER NOT NULL DEFAULT 0,
                    file_dir TEXT,
                    files_list TEXT,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    is_json INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );",
            )
            .unwrap();
            let long_cyr = format!("{} ПОЛУМ’Я ВІД v013", "слово ".repeat(140));
            conn.execute(
                "INSERT INTO clips (content_hash, kind, text_content, source_app, byte_size, pinned, is_json, created_at, updated_at)
                 VALUES ('h_cyr', 'text', ?1, 'Notepad', ?2, 1, 0, 100, 100)",
                params![long_cyr, long_cyr.len() as i64],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO clips (content_hash, kind, text_content, source_app, language, byte_size, pinned, is_json, created_at, updated_at)
                 VALUES ('h_json', 'code', '{\"ok\":true}', 'VS Code', 'JSON', 11, 0, 1, 200, 200)",
                [],
            )
            .unwrap();
        }

        // Open with v0.1.4 Database::open -> migrates cleanly & preserves all items
        let db = Database::open(&db_path, &img_dir).unwrap();
        let summaries = db.list_summaries().unwrap();
        assert_eq!(summaries.len(), 2);
        assert!(db.has_pending_search_norm_backfill().unwrap());

        // Deep search works IMMEDIATELY even when DB is read-only (PRAGMA query_only = ON)
        db.conn.execute_batch("PRAGMA query_only = ON;").unwrap();
        let ro_hits = db.search_deep_ids("полум'я від v013").unwrap();
        assert_eq!(ro_hits.len(), 1, "Deep search must succeed on read-only DB");
        db.conn.execute_batch("PRAGMA query_only = OFF;").unwrap();

        // Cursor-based background backfill migrates legacy rows cleanly and finishes
        let mut cursor = 0i64;
        let mut batches = 0usize;
        while let Some(next_id) = db.backfill_search_norm_batch(cursor, 1).unwrap() {
            assert!(next_id > cursor, "Cursor must strictly advance");
            cursor = next_id;
            batches += 1;
        }
        assert_eq!(batches, 1);
        assert!(!db.has_pending_search_norm_backfill().unwrap());

        // Post-migration indexed scan still finds the legacy Cyrillic record
        let hits = db.search_deep_ids("полум'я від v013").unwrap();
        assert_eq!(hits.len(), 1);

        // Delete JSON item -> Undo via restore_record -> `is_json` MUST still be true!
        let json_id = summaries.iter().find(|s| s.is_json).expect("json item").id;
        let deleted = db.delete_by_id(json_id).unwrap().expect("deleted json");
        let restored_id = db.restore_record(&deleted).unwrap();
        assert_eq!(restored_id, json_id);
        let after = db.list_summaries().unwrap();
        let restored = after.iter().find(|s| s.id == json_id).expect("restored json");
        assert!(restored.is_json, "Undo must preserve is_json flag");
    }

    #[test]
    fn restore_record_merges_cleanly_when_same_content_recopied_before_undo() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("h.db"), &dir.path().join("img")).unwrap();

        let id_orig = db.insert_text("shared snippet", "Notepad").unwrap();
        assert!(db.toggle_pin(id_orig).unwrap());
        // Force an older timestamp on the original record
        db.conn
            .execute(
                "UPDATE clips SET created_at = 1000, updated_at = 1000 WHERE id = ?1",
                params![id_orig],
            )
            .unwrap();
        let deleted = db.delete_by_id(id_orig).unwrap().expect("deleted");

        // User re-copies the exact same text from Chrome before clicking Undo
        let id_new = db.insert_text("shared snippet", "Chrome").unwrap();
        assert_ne!(id_new, id_orig);
        let recopied_before_undo = db.get_by_id(id_new).unwrap().unwrap();
        assert!(!recopied_before_undo.pinned);
        assert!(recopied_before_undo.updated_at > deleted.updated_at);

        // Undo merges instead of replacing: keeps the live row ID, fresher updated_at/source_app,
        // AND restores the pinned flag + original created_at.
        let restored_id = db.restore_record(&deleted).unwrap();
        assert_eq!(restored_id, id_new);
        assert_eq!(db.list_all().unwrap().len(), 1);
        let merged = db.get_by_id(restored_id).unwrap().unwrap();
        assert!(merged.pinned, "Undo merge must preserve pinned status");
        assert_eq!(merged.created_at, 1000);
        assert_eq!(merged.updated_at, recopied_before_undo.updated_at);
        assert_eq!(merged.source_app, "Chrome");
    }

    #[test]
    fn touch_updated_at_promotes_item_to_top_and_preserves_other_fields() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("h.db"), &dir.path().join("img")).unwrap();

        let id_old = db.insert_text("fn alpha() {}", "VS Code").unwrap();
        let id_new = db.insert_text("second item", "Notepad").unwrap();
        assert!(db.toggle_pin(id_old).unwrap());

        db.conn
            .execute(
                "UPDATE clips SET created_at = 1000, updated_at = 1000 WHERE id = ?1",
                params![id_old],
            )
            .unwrap();
        db.conn
            .execute(
                "UPDATE clips SET created_at = 2000, updated_at = 2000 WHERE id = ?1",
                params![id_new],
            )
            .unwrap();

        let before = db.get_by_id(id_old).unwrap().expect("old record");
        let summaries_before = db.list_summaries().unwrap();
        assert_eq!(summaries_before[0].id, id_new);
        assert_eq!(summaries_before[1].id, id_old);

        let touched_ts = db.touch_updated_at(id_old).unwrap();
        assert!(touched_ts > 2000);

        let summaries_after = db.list_summaries().unwrap();
        assert_eq!(summaries_after[0].id, id_old);
        assert_eq!(summaries_after[0].updated_at, touched_ts);
        assert_eq!(summaries_after[1].id, id_new);

        let after = db.get_by_id(id_old).unwrap().expect("touched record");
        assert_eq!(after.updated_at, touched_ts);
        assert_eq!(after.created_at, before.created_at);
        assert_eq!(after.source_app, before.source_app);
        assert_eq!(after.pinned, before.pinned);
        assert_eq!(after.content_hash, before.content_hash);
        assert_eq!(after.kind, before.kind);
        assert_eq!(after.text_content, before.text_content);
        assert_eq!(after.language, before.language);
        assert_eq!(after.byte_size, before.byte_size);
    }

    #[test]
    fn reindexes_legacy_v014_search_norm_for_turkish_and_azerbaijani() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy_v014.db");
        let img_dir = dir.path().join("img");

        // Build a v0.1.4 schema (user_version = 2) with stale search_norm containing
        // pre-v0.2.0 lowercase outputs ("i\u{0307}nek" and "işık") past 512 chars.
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE clips (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    content_hash TEXT NOT NULL UNIQUE,
                    kind TEXT NOT NULL,
                    text_content TEXT NOT NULL DEFAULT '',
                    source_app TEXT NOT NULL DEFAULT '',
                    language TEXT,
                    image_path TEXT,
                    thumb_path TEXT,
                    image_width INTEGER NOT NULL DEFAULT 0,
                    image_height INTEGER NOT NULL DEFAULT 0,
                    byte_size INTEGER NOT NULL DEFAULT 0,
                    file_dir TEXT,
                    files_list TEXT,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    is_json INTEGER NOT NULL DEFAULT 0,
                    search_norm TEXT NOT NULL DEFAULT '',
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                PRAGMA user_version = 2;",
            )
            .unwrap();
            let long_tr = format!("{} İnek ve Işık", "kelime ".repeat(100));
            // Simulate old v0.1.4 normalize() output (raw to_lowercase keeping U+0307 and ı)
            let stale_norm = long_tr.to_lowercase();
            assert!(stale_norm.contains('\u{0307}'));
            conn.execute(
                "INSERT INTO clips (content_hash, kind, text_content, source_app, byte_size, search_norm, created_at, updated_at)
                 VALUES ('h_tr', 'text', ?1, 'Notepad', ?2, ?3, 100, 100)",
                params![long_tr, long_tr.len() as i64, stale_norm],
            )
            .unwrap();
        }

        // Opening with v0.2.0 invalidates stale v0.1.4 search_norm & bumps user_version to 4
        let db = Database::open(&db_path, &img_dir).unwrap();
        let ver: i32 = db
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 4);
        assert!(Database::table_has_column(&db.conn, "custom_title").unwrap());
        assert!(db.has_pending_search_norm_backfill().unwrap());

        // Immediate deep search works before backfill finishes
        assert_eq!(db.search_deep_ids("inek").unwrap().len(), 1);
        assert_eq!(db.search_deep_ids("ışık").unwrap().len(), 1);

        // Background cursor backfill re-populates normalized text and search still matches
        assert!(db.backfill_search_norm_batch(0, 25).unwrap().is_some());
        assert!(!db.has_pending_search_norm_backfill().unwrap());
        assert_eq!(db.search_deep_ids("inek").unwrap().len(), 1);
        assert_eq!(db.search_deep_ids("ışık").unwrap().len(), 1);
    }

    #[test]
    fn migrates_v1_v2_v3_to_v4_and_reopens_v4_without_remigrating() {
        let dir = tempfile::tempdir().unwrap();
        let img_dir = dir.path().join("img");

        // 1. v1 -> v4 (no is_json, no search_norm, no custom_title, user_version = 1)
        {
            let db_path = dir.path().join("v1.db");
            {
                let conn = Connection::open(&db_path).unwrap();
                conn.execute_batch(
                    "CREATE TABLE clips (
                        id INTEGER PRIMARY KEY AUTOINCREMENT,
                        content_hash TEXT NOT NULL UNIQUE,
                        kind TEXT NOT NULL,
                        text_content TEXT NOT NULL DEFAULT '',
                        source_app TEXT NOT NULL DEFAULT '',
                        language TEXT,
                        image_path TEXT,
                        thumb_path TEXT,
                        image_width INTEGER NOT NULL DEFAULT 0,
                        image_height INTEGER NOT NULL DEFAULT 0,
                        byte_size INTEGER NOT NULL DEFAULT 0,
                        file_dir TEXT,
                        files_list TEXT,
                        pinned INTEGER NOT NULL DEFAULT 0,
                        created_at INTEGER NOT NULL,
                        updated_at INTEGER NOT NULL
                    );
                    PRAGMA user_version = 1;",
                )
                .unwrap();
                let long_txt = format!("{} İnek_V1", "word ".repeat(140));
                conn.execute(
                    "INSERT INTO clips (content_hash, kind, text_content, source_app, byte_size, pinned, created_at, updated_at)
                     VALUES ('h_v1', 'text', ?1, 'Notepad', ?2, 1, 100, 100)",
                    params![long_txt, long_txt.len() as i64],
                )
                .unwrap();
            }
            let db = Database::open(&db_path, &img_dir).unwrap();
            let ver: i32 = db.conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
            assert_eq!(ver, 4);
            assert!(Database::table_has_column(&db.conn, "is_json").unwrap());
            assert!(Database::table_has_column(&db.conn, "search_norm").unwrap());
            assert!(Database::table_has_column(&db.conn, "custom_title").unwrap());
            assert!(db.has_pending_search_norm_backfill().unwrap());
            let rows = db.list_summaries().unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].custom_title, None);
            assert!(db.set_custom_title(rows[0].id, Some("V1 Renamed")).unwrap().is_some());
            assert_eq!(
                db.get_by_id(rows[0].id).unwrap().unwrap().custom_title.as_deref(),
                Some("V1 Renamed")
            );
        }

        // 2. Public v0.1.4 (v2) -> v4 (resets stale search_norm AND adds custom_title)
        {
            let db_path = dir.path().join("v2.db");
            {
                let conn = Connection::open(&db_path).unwrap();
                conn.execute_batch(
                    "CREATE TABLE clips (
                        id INTEGER PRIMARY KEY AUTOINCREMENT,
                        content_hash TEXT NOT NULL UNIQUE,
                        kind TEXT NOT NULL,
                        text_content TEXT NOT NULL DEFAULT '',
                        source_app TEXT NOT NULL DEFAULT '',
                        language TEXT,
                        image_path TEXT,
                        thumb_path TEXT,
                        image_width INTEGER NOT NULL DEFAULT 0,
                        image_height INTEGER NOT NULL DEFAULT 0,
                        byte_size INTEGER NOT NULL DEFAULT 0,
                        file_dir TEXT,
                        files_list TEXT,
                        pinned INTEGER NOT NULL DEFAULT 0,
                        is_json INTEGER NOT NULL DEFAULT 0,
                        search_norm TEXT NOT NULL DEFAULT '',
                        created_at INTEGER NOT NULL,
                        updated_at INTEGER NOT NULL
                    );
                    PRAGMA user_version = 2;",
                )
                .unwrap();
                let long_txt = format!("{} İnek_V2", "word ".repeat(140));
                conn.execute(
                    "INSERT INTO clips (content_hash, kind, text_content, source_app, byte_size, pinned, search_norm, created_at, updated_at)
                     VALUES ('h_v2', 'text', ?1, 'Notepad', ?2, 1, 'stale_v2_norm', 100, 100)",
                    params![long_txt, long_txt.len() as i64],
                )
                .unwrap();
            }
            let db = Database::open(&db_path, &img_dir).unwrap();
            let ver: i32 = db.conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
            assert_eq!(ver, 4);
            assert!(Database::table_has_column(&db.conn, "custom_title").unwrap());
            let norm: String = db
                .conn
                .query_row("SELECT search_norm FROM clips WHERE content_hash = 'h_v2'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(norm, "", "v2 -> v4 must reset stale pre-v3 search_norm");
            assert!(db.has_pending_search_norm_backfill().unwrap());
        }

        // 3. Dev v3 -> v4 (adds custom_title WITHOUT resetting already-v3 search_norm!)
        let v4_path = dir.path().join("v3_to_v4.db");
        {
            let conn = Connection::open(&v4_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE clips (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    content_hash TEXT NOT NULL UNIQUE,
                    kind TEXT NOT NULL,
                    text_content TEXT NOT NULL DEFAULT '',
                    source_app TEXT NOT NULL DEFAULT '',
                    language TEXT,
                    image_path TEXT,
                    thumb_path TEXT,
                    image_width INTEGER NOT NULL DEFAULT 0,
                    image_height INTEGER NOT NULL DEFAULT 0,
                    byte_size INTEGER NOT NULL DEFAULT 0,
                    file_dir TEXT,
                    files_list TEXT,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    is_json INTEGER NOT NULL DEFAULT 0,
                    search_norm TEXT NOT NULL DEFAULT '',
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                PRAGMA user_version = 3;",
            )
            .unwrap();
            let long_txt = format!("{} v3_body", "word ".repeat(140));
            conn.execute(
                "INSERT INTO clips (content_hash, kind, text_content, source_app, byte_size, pinned, search_norm, created_at, updated_at)
                 VALUES ('h_v3', 'text', ?1, 'Notepad', ?2, 1, 'preserved_v3_search_norm', 100, 100)",
                params![long_txt, long_txt.len() as i64],
            )
            .unwrap();
        }
        let schema_ver_after_v4: i32;
        {
            let db = Database::open(&v4_path, &img_dir).unwrap();
            let ver: i32 = db.conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
            assert_eq!(ver, 4);
            assert!(Database::table_has_column(&db.conn, "custom_title").unwrap());
            let norm: String = db
                .conn
                .query_row("SELECT search_norm FROM clips WHERE content_hash = 'h_v3'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(
                norm, "preserved_v3_search_norm",
                "v3 -> v4 must NOT re-run the pre-v3 search_norm reset"
            );
            assert!(!db.has_pending_search_norm_backfill().unwrap());
            let row_id = db.list_summaries().unwrap()[0].id;
            db.set_custom_title(row_id, Some("Kept across reopen")).unwrap();
            schema_ver_after_v4 = db
                .conn
                .pragma_query_value(None, "schema_version", |r| r.get(0))
                .unwrap();
        }

        // 4. Re-opening an already-v4 database performs NO repeated migration
        {
            let db = Database::open(&v4_path, &img_dir).unwrap();
            let ver: i32 = db.conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
            let schema_ver_reopen: i32 = db
                .conn
                .pragma_query_value(None, "schema_version", |r| r.get(0))
                .unwrap();
            assert_eq!(ver, 4);
            assert_eq!(
                schema_ver_reopen, schema_ver_after_v4,
                "Reopening a v4 database must not alter schema or re-run migrations"
            );
            let norm: String = db
                .conn
                .query_row("SELECT search_norm FROM clips WHERE content_hash = 'h_v3'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(norm, "preserved_v3_search_norm");
            let summary = &db.list_summaries().unwrap()[0];
            assert_eq!(summary.custom_title.as_deref(), Some("Kept across reopen"));
        }
    }

    #[test]
    fn custom_title_unicode_counting_clamping_and_normalization_are_consistent() {
        assert_eq!(count_custom_title_chars(""), 0);
        assert_eq!(count_custom_title_chars("🔥"), 1);
        assert_eq!(count_custom_title_chars("Привіт 🚀"), 8);

        // Exactly 64 emojis: preserved in both draft clamp and storage normalization
        let emoji_64 = "🔥".repeat(CUSTOM_TITLE_MAX_CHARS);
        assert_eq!(count_custom_title_chars(&emoji_64), CUSTOM_TITLE_MAX_CHARS);
        assert_eq!(clamp_custom_title_draft(&emoji_64), emoji_64);
        assert_eq!(normalize_custom_title(&emoji_64), Some(emoji_64.clone()));

        // 65 emojis: clamped identically to 64 Unicode scalar values
        let emoji_65 = format!("{emoji_64}🚀");
        assert_eq!(count_custom_title_chars(&emoji_65), CUSTOM_TITLE_MAX_CHARS + 1);
        let draft_clamped = clamp_custom_title_draft(&emoji_65);
        assert_eq!(count_custom_title_chars(&draft_clamped), CUSTOM_TITLE_MAX_CHARS);
        assert_eq!(draft_clamped, emoji_64);
        let norm_clamped = normalize_custom_title(&emoji_65).unwrap();
        assert_eq!(count_custom_title_chars(&norm_clamped), CUSTOM_TITLE_MAX_CHARS);
        assert_eq!(norm_clamped, draft_clamped);

        // Empty / whitespace-only clears the title
        assert_eq!(normalize_custom_title(""), None);
        assert_eq!(normalize_custom_title("   \t\r\n  "), None);

        // Newlines and tabs normalize to single spaces; draft preserves trailing space while typing
        assert_eq!(clamp_custom_title_draft("Prod\r\nDeploy "), "Prod Deploy ");
        assert_eq!(
            normalize_custom_title("  Prod\r\nDeploy\t🚀  "),
            Some("Prod Deploy 🚀".to_string())
        );
    }

    #[test]
    fn custom_title_lifecycle_covers_all_kinds_unpin_recopy_undo_merge_and_move_to_top() {
        let dir = tempfile::tempdir().unwrap();
        let img_dir = dir.path().join("img");
        let db = Database::open(&dir.path().join("h.db"), &img_dir).unwrap();

        let id_text = db.insert_text("Hello world body", "Notepad").unwrap();
        let id_code = db.insert_text("fn deploy() { println!(\"ok\"); }", "VS Code").unwrap();
        let id_url = db.insert_text("https://sparkclip.dev/docs", "Chrome").unwrap();
        let id_color = db.insert_text("#87C6FF", "Figma").unwrap();
        let full = img_dir.join("img_pin.png");
        let thumb = img_dir.join("img_pin_thumb.png");
        fs::write(&full, b"png").unwrap();
        fs::write(&thumb, b"thumb").unwrap();
        let id_img = db
            .insert_image("img_pin_hash", &full, &thumb, 800, 600, 1024, "SnippingTool")
            .unwrap();
        let id_file = db
            .insert_files(&[r"C:\Work\spec.pdf".to_string()], "Explorer")
            .unwrap();

        // Unpinned clip cannot be renamed
        assert_eq!(db.set_custom_title(id_text, Some("Blocked")).unwrap(), None);
        assert_eq!(db.get_by_id(id_text).unwrap().unwrap().custom_title, None);

        // Pin and name all 6 clip kinds
        for (id, label) in [
            (id_text, "Greeting Note"),
            (id_code, "Deploy Rust Fn"),
            (id_url, "SparkClip Docs"),
            (id_color, "Brand Accent"),
            (id_img, "Architecture Diagram"),
            (id_file, "Release Spec PDF"),
        ] {
            assert!(db.toggle_pin(id).unwrap());
            assert_eq!(
                db.set_custom_title(id, Some(label)).unwrap(),
                Some(Some(label.to_string()))
            );
            let rec = db.get_by_id(id).unwrap().unwrap();
            assert_eq!(rec.visible_custom_title(), Some(label));
            // Original content is NEVER replaced by custom title
            assert_ne!(rec.plain_text(), label);
        }

        // Unpin keeps custom_title in SQLite, hides it from visible_custom_title, re-pin restores it
        assert!(!db.toggle_pin(id_text).unwrap());
        let unpinned_rec = db.get_by_id(id_text).unwrap().unwrap();
        assert_eq!(unpinned_rec.custom_title.as_deref(), Some("Greeting Note"));
        assert_eq!(unpinned_rec.visible_custom_title(), None);
        assert!(db.toggle_pin(id_text).unwrap());
        assert_eq!(
            db.get_by_id(id_text).unwrap().unwrap().visible_custom_title(),
            Some("Greeting Note")
        );

        // Re-copying identical content deduplicates by content_hash and preserves custom_title
        let dup_text = db.insert_text("Hello world body", "Chrome").unwrap();
        assert_eq!(dup_text, id_text);
        assert_eq!(
            db.get_by_id(id_text).unwrap().unwrap().custom_title.as_deref(),
            Some("Greeting Note")
        );
        let dup_img = db
            .insert_image("img_pin_hash", &full, &thumb, 800, 600, 1024, "Edge")
            .unwrap();
        assert_eq!(dup_img, id_img);
        assert_eq!(
            db.get_by_id(id_img).unwrap().unwrap().custom_title.as_deref(),
            Some("Architecture Diagram")
        );
        let dup_file = db
            .insert_files(&[r"C:\Work\spec.pdf".to_string()], "Explorer")
            .unwrap();
        assert_eq!(dup_file, id_file);
        assert_eq!(
            db.get_by_id(id_file).unwrap().unwrap().custom_title.as_deref(),
            Some("Release Spec PDF")
        );

        // Move to top after use (touch_updated_at) preserves custom_title
        db.touch_updated_at(id_code).unwrap();
        assert_eq!(
            db.get_by_id(id_code).unwrap().unwrap().custom_title.as_deref(),
            Some("Deploy Rust Fn")
        );

        // Delete + direct Undo preserves custom_title
        let deleted_url = db.delete_by_id(id_url).unwrap().unwrap();
        assert_eq!(deleted_url.custom_title.as_deref(), Some("SparkClip Docs"));
        let restored_url_id = db.restore_record(&deleted_url).unwrap();
        assert_eq!(restored_url_id, id_url);
        let restored_url = db.get_by_id(restored_url_id).unwrap().unwrap();
        assert!(restored_url.pinned);
        assert_eq!(restored_url.custom_title.as_deref(), Some("SparkClip Docs"));

        // Delete + re-copy identical content + Undo merge preserves custom_title via COALESCE
        let deleted_color = db.delete_by_id(id_color).unwrap().unwrap();
        let recopied_color_id = db.insert_text("#87C6FF", "Edge").unwrap();
        assert_ne!(recopied_color_id, id_color);
        assert_eq!(db.get_by_id(recopied_color_id).unwrap().unwrap().custom_title, None);
        let merged_id = db.restore_record(&deleted_color).unwrap();
        assert_eq!(merged_id, recopied_color_id);
        let merged = db.get_by_id(merged_id).unwrap().unwrap();
        assert!(merged.pinned);
        assert_eq!(merged.custom_title.as_deref(), Some("Brand Accent"));

        // Clearing custom title with whitespace removes it
        assert_eq!(db.set_custom_title(id_text, Some("   ")).unwrap(), Some(None));
        assert_eq!(db.get_by_id(id_text).unwrap().unwrap().custom_title, None);
    }

    #[test]
    fn migration_recomputes_stale_is_json_for_legacy_v1_and_v2_records() {
        let dir = tempfile::tempdir().unwrap();
        let img_dir = dir.path().join("img");

        // 1. Legacy v1 DB (before `is_json` column existed) with JSON object, JSON array,
        //    oversized JSON (>512 KiB), and non-JSON text.
        let v1_path = dir.path().join("legacy_json_v1.db");
        {
            let conn = Connection::open(&v1_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE clips (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    content_hash TEXT NOT NULL UNIQUE,
                    kind TEXT NOT NULL,
                    text_content TEXT NOT NULL DEFAULT '',
                    source_app TEXT NOT NULL DEFAULT '',
                    language TEXT,
                    image_path TEXT,
                    thumb_path TEXT,
                    image_width INTEGER NOT NULL DEFAULT 0,
                    image_height INTEGER NOT NULL DEFAULT 0,
                    byte_size INTEGER NOT NULL DEFAULT 0,
                    file_dir TEXT,
                    files_list TEXT,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                PRAGMA user_version = 1;",
            )
            .unwrap();
            let obj = "  {\"service\": \"sparkclip\", \"v\": 2}\n";
            let arr = "[1, 2, 3]";
            let big = format!(r#"{{"blob":"{}"}}"#, "a".repeat(520 * 1024));
            let plain = "{not valid json}";
            conn.execute(
                "INSERT INTO clips (content_hash, kind, text_content, source_app, byte_size, created_at, updated_at)
                 VALUES ('j1', 'code', ?1, 'VS Code', ?2, 100, 100),
                        ('j2', 'text', ?3, 'Notepad', ?4, 101, 101),
                        ('j3', 'code', ?5, 'VS Code', ?6, 102, 102),
                        ('j4', 'text', ?7, 'Notepad', ?8, 103, 103)",
                params![
                    obj,
                    obj.len() as i64,
                    arr,
                    arr.len() as i64,
                    big,
                    big.len() as i64,
                    plain,
                    plain.len() as i64,
                ],
            )
            .unwrap();
        }

        let db1 = Database::open(&v1_path, &img_dir).unwrap();
        let summaries1 = db1.list_summaries().unwrap();
        let json_texts: Vec<&str> = summaries1
            .iter()
            .filter(|s| s.is_json)
            .map(|s| s.preview_text.trim())
            .collect();
        assert_eq!(json_texts.len(), 2);
        assert!(json_texts.contains(&"{\"service\": \"sparkclip\", \"v\": 2}"));
        assert!(json_texts.contains(&"[1, 2, 3]"));

        // 2. Legacy v2 DB where a valid JSON row had stale `is_json = 0` AND a non-JSON row
        //    had stale `is_json = 1`.
        let v2_path = dir.path().join("legacy_json_v2.db");
        {
            let conn = Connection::open(&v2_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE clips (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    content_hash TEXT NOT NULL UNIQUE,
                    kind TEXT NOT NULL,
                    text_content TEXT NOT NULL DEFAULT '',
                    source_app TEXT NOT NULL DEFAULT '',
                    language TEXT,
                    image_path TEXT,
                    thumb_path TEXT,
                    image_width INTEGER NOT NULL DEFAULT 0,
                    image_height INTEGER NOT NULL DEFAULT 0,
                    byte_size INTEGER NOT NULL DEFAULT 0,
                    file_dir TEXT,
                    files_list TEXT,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    is_json INTEGER NOT NULL DEFAULT 0,
                    search_norm TEXT NOT NULL DEFAULT '',
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                PRAGMA user_version = 2;",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO clips (content_hash, kind, text_content, source_app, byte_size, is_json, created_at, updated_at)
                 VALUES ('stale0', 'text', '{\"ok\":true}', 'Notepad', 11, 0, 100, 100),
                        ('stale1', 'text', 'hello world', 'Notepad', 11, 1, 101, 101),
                        ('stale_url', 'url', '{\"url\":1}', 'Chrome', 9, 1, 102, 102)",
                [],
            )
            .unwrap();
        }

        let db2 = Database::open(&v2_path, &img_dir).unwrap();
        let summaries2 = db2.list_summaries().unwrap();
        let json_rows2: Vec<&str> = summaries2
            .iter()
            .filter(|s| s.is_json)
            .map(|s| s.preview_text.as_str())
            .collect();
        assert_eq!(json_rows2, vec!["{\"ok\":true}"]);
    }

    #[test]
    fn cross_field_deep_search_matches_both_backfilled_and_unbackfilled_pinned_named_clips() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(&dir.path().join("h.db"), &dir.path().join("img")).unwrap();

        let body_a = format!("{} tail_alpha_99", "filler ".repeat(120));
        let body_b = format!("{} tail_beta_77", "filler ".repeat(120));
        let id_a = db.insert_text(&body_a, "VS Code").unwrap();
        let id_b = db.insert_text(&body_b, "VS Code").unwrap();
        db.toggle_pin(id_a).unwrap();
        db.toggle_pin(id_b).unwrap();
        db.set_custom_title(id_a, Some("Runbook Alpha")).unwrap();
        db.set_custom_title(id_b, Some("Runbook Beta")).unwrap();

        // Clear search_norm on id_b to simulate unbackfilled legacy row
        db.conn
            .execute("UPDATE clips SET search_norm = '' WHERE id = ?1", params![id_b])
            .unwrap();

        // Backfilled cross-field match (title + tail)
        let hits_a = db.search_deep_ids("runbook tail_alpha_99").unwrap();
        assert_eq!(hits_a, HashSet::from([id_a]));

        // Unbackfilled cross-field match (title + tail)
        let hits_b = db.search_deep_ids("runbook tail_beta_77").unwrap();
        assert_eq!(hits_b, HashSet::from([id_b]));

        // Title-only match on long pinned clip
        let hits_title = db.search_deep_ids("runbook alpha").unwrap();
        assert_eq!(hits_title, HashSet::from([id_a]));

        // Non-matching cross-field query returns empty
        assert!(db.search_deep_ids("runbook nonexistent_zzz").unwrap().is_empty());
    }
}
