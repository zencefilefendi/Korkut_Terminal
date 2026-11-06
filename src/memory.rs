use crate::config::KorkutConfig;
use crate::types::{ChatMessage, MemoryEntry, MessageRole};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_TRANSCRIPT_INDEX_BYTES: usize = 64 * 1024;

const DEFAULT_SESSION_IDENTITIES: &[(&str, &str)] = &[
    ("Bozkurt", "🐺"),
    ("Tuğrul", "🦅"),
    ("Alparslan", "🦁"),
    ("Gökbörü", "⚡"),
    ("Umur", "🐎"),
    ("Pars", "🐆"),
    ("Sungur", "🪶"),
    ("Kagan", "🛡"),
];

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS memories (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_path TEXT NOT NULL,
    category TEXT NOT NULL,
    title TEXT NOT NULL,
    content TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_memories_project_id
    ON memories(project_path, id DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
    title,
    content,
    category,
    project_path,
    content='memories',
    content_rowid='id',
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
    INSERT INTO memories_fts(rowid, title, content, category, project_path)
    VALUES (new.id, new.title, new.content, new.category, new.project_path);
END;

CREATE TRIGGER IF NOT EXISTS memories_ad AFTER DELETE ON memories BEGIN
    INSERT INTO memories_fts(memories_fts, rowid, title, content, category, project_path)
    VALUES ('delete', old.id, old.title, old.content, old.category, old.project_path);
END;

CREATE TRIGGER IF NOT EXISTS memories_au AFTER UPDATE ON memories BEGIN
    INSERT INTO memories_fts(memories_fts, rowid, title, content, category, project_path)
    VALUES ('delete', old.id, old.title, old.content, old.category, old.project_path);
    INSERT INTO memories_fts(rowid, title, content, category, project_path)
    VALUES (new.id, new.title, new.content, new.category, new.project_path);
END;

CREATE TABLE IF NOT EXISTS sessions (
    session_id TEXT PRIMARY KEY,
    project_path TEXT NOT NULL,
    messages_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sessions_project_updated
    ON sessions(project_path, updated_at DESC);

CREATE TABLE IF NOT EXISTS session_catalog (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL UNIQUE,
    codename TEXT NOT NULL,
    emoji TEXT NOT NULL,
    project_path TEXT NOT NULL,
    title TEXT NOT NULL,
    first_prompt TEXT NOT NULL,
    transcript_text TEXT NOT NULL,
    user_turns INTEGER NOT NULL DEFAULT 0,
    assistant_turns INTEGER NOT NULL DEFAULT 0,
    approx_tokens INTEGER NOT NULL DEFAULT 0,
    clean_exit INTEGER NOT NULL DEFAULT 1,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_session_catalog_project_updated
    ON session_catalog(project_path, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_session_catalog_updated
    ON session_catalog(updated_at DESC);

CREATE VIRTUAL TABLE IF NOT EXISTS session_catalog_fts USING fts5(
    session_id,
    codename,
    title,
    first_prompt,
    transcript_text,
    project_path,
    content='session_catalog',
    content_rowid='id',
    tokenize='unicode61'
);

CREATE TRIGGER IF NOT EXISTS session_catalog_ai AFTER INSERT ON session_catalog BEGIN
    INSERT INTO session_catalog_fts(
        rowid, session_id, codename, title, first_prompt, transcript_text, project_path
    )
    VALUES (
        new.id, new.session_id, new.codename, new.title, new.first_prompt, new.transcript_text, new.project_path
    );
END;

CREATE TRIGGER IF NOT EXISTS session_catalog_ad AFTER DELETE ON session_catalog BEGIN
    INSERT INTO session_catalog_fts(
        session_catalog_fts, rowid, session_id, codename, title, first_prompt, transcript_text, project_path
    )
    VALUES (
        'delete', old.id, old.session_id, old.codename, old.title, old.first_prompt, old.transcript_text, old.project_path
    );
END;

CREATE TRIGGER IF NOT EXISTS session_catalog_au AFTER UPDATE ON session_catalog BEGIN
    INSERT INTO session_catalog_fts(
        session_catalog_fts, rowid, session_id, codename, title, first_prompt, transcript_text, project_path
    )
    VALUES (
        'delete', old.id, old.session_id, old.codename, old.title, old.first_prompt, old.transcript_text, old.project_path
    );
    INSERT INTO session_catalog_fts(
        rowid, session_id, codename, title, first_prompt, transcript_text, project_path
    )
    VALUES (
        new.id, new.session_id, new.codename, new.title, new.first_prompt, new.transcript_text, new.project_path
    );
END;
"#;

/// Rich metadata summary for cross-session FTS5 search, `/resume` picker, and crash recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session_id: String,
    pub codename: String,
    pub emoji: String,
    pub project_path: String,
    pub title: String,
    pub first_prompt: String,
    pub user_turns: usize,
    pub assistant_turns: usize,
    pub approx_tokens: u64,
    pub clean_exit: bool,
    pub updated_at: String,
}

#[derive(Clone)]
pub struct MemoryStore {
    db_path: PathBuf,
    conn: Arc<Mutex<Connection>>,
}

impl MemoryStore {
    pub fn open(db_path: PathBuf) -> Result<Self> {
        if db_path != Path::new(":memory:")
            && let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
            && !parent.exists()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create directory {}", parent.display()))?;
        }

        let conn = Connection::open(&db_path)
            .with_context(|| format!("Failed to open SQLite memory DB at {}", db_path.display()))?;
        conn.busy_timeout(Duration::from_millis(5000))
            .context("Failed to configure SQLite busy_timeout")?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")
            .context("Failed to enable SQLite WAL mode")?;
        conn.execute_batch(SCHEMA_SQL)
            .context("Failed to initialize SQLite memory + FTS5 schema")?;

        Ok(Self {
            db_path,
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn open_default() -> Result<Self> {
        let _ = KorkutConfig::ensure_home_dir();
        Self::open(KorkutConfig::memory_db_path())
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn remember(
        &self,
        project_path: &Path,
        category: &str,
        title: &str,
        content: &str,
    ) -> Result<i64> {
        let proj = normalize_project_path(project_path);
        let cat = if category.trim().is_empty() {
            "general"
        } else {
            category.trim()
        };
        let now = chrono::Utc::now().to_rfc3339();

        let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .execute(
                "INSERT INTO memories (project_path, category, title, content, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![proj, cat, title.trim(), content.trim(), now],
            )
            .context("Failed to insert memory entry")?;

        Ok(guard.last_insert_rowid())
    }

    pub fn search(
        &self,
        project_path: Option<&Path>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<MemoryEntry>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self.recent(project_path, limit);
        }

        let proj_opt = project_path.map(normalize_project_path);
        let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());

        // 1. Primary path: FTS5 BM25 ranked search with sanitized prefix tokens
        if let Some(fts_expr) = sanitize_fts5_query(trimmed) {
            let fts_res = Self::query_fts(&guard, proj_opt.as_deref(), &fts_expr, limit);
            if let Ok(entries) = fts_res
                && !entries.is_empty()
            {
                return Ok(entries);
            }
        }

        // 2. Fallback path: parameterized LIKE search (handles substrings & exotic punctuation)
        Self::query_like_fallback(&guard, proj_opt.as_deref(), trimmed, limit)
    }

    pub fn recent(
        &self,
        project_path: Option<&Path>,
        limit: usize,
    ) -> Result<Vec<MemoryEntry>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let lim = limit as i64;

        if let Some(proj_path) = project_path {
            let proj = normalize_project_path(proj_path);
            let mut stmt = guard.prepare(
                "SELECT id, project_path, category, title, content, created_at
                 FROM memories
                 WHERE project_path = ?1
                 ORDER BY id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![proj, lim], map_memory_row)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .context("Failed to read recent project memories")
        } else {
            let mut stmt = guard.prepare(
                "SELECT id, project_path, category, title, content, created_at
                 FROM memories
                 ORDER BY id DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![lim], map_memory_row)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .context("Failed to read recent memories")
        }
    }

    pub fn save_session(
        &self,
        session_id: &str,
        project_path: &Path,
        messages: &[ChatMessage],
    ) -> Result<()> {
        let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let existing_identity: Option<(String, String)> = guard
            .query_row(
                "SELECT codename, emoji FROM session_catalog WHERE session_id = ?1",
                params![session_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .unwrap_or(None);
        drop(guard);

        let (codename, emoji) = existing_identity.unwrap_or_else(|| {
            let (c, e) = default_identity_for_session(session_id);
            (c.to_string(), e.to_string())
        });
        let approx_tokens = estimate_messages_tokens(messages);

        self.save_session_with_meta(
            session_id,
            &codename,
            &emoji,
            project_path,
            messages,
            approx_tokens,
            true,
        )
    }

    pub fn save_session_with_meta(
        &self,
        session_id: &str,
        codename: &str,
        emoji: &str,
        project_path: &Path,
        messages: &[ChatMessage],
        approx_tokens: u64,
        clean_exit: bool,
    ) -> Result<()> {
        let proj = normalize_project_path(project_path);
        let json =
            serde_json::to_string(messages).context("Failed to serialize session messages")?;
        let now = chrono::Utc::now().to_rfc3339();

        let (default_code, default_emoji) = default_identity_for_session(session_id);
        let final_codename = if codename.trim().is_empty() {
            default_code
        } else {
            codename.trim()
        };
        let final_emoji = if emoji.trim().is_empty() {
            default_emoji
        } else {
            emoji.trim()
        };

        let (title, first_prompt, transcript_text, user_turns, assistant_turns) =
            extract_session_digest(messages);
        let final_tokens = if approx_tokens > 0 {
            approx_tokens
        } else {
            estimate_messages_tokens(messages)
        };
        let clean_flag: i64 = if clean_exit { 1 } else { 0 };

        let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .execute(
                "INSERT INTO sessions (session_id, project_path, messages_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(session_id) DO UPDATE SET
                     project_path = excluded.project_path,
                     messages_json = excluded.messages_json,
                     updated_at = excluded.updated_at",
                params![session_id, proj, json, now],
            )
            .context("Failed to persist session to SQLite")?;

        guard
            .execute(
                "INSERT INTO session_catalog (
                     session_id, codename, emoji, project_path, title, first_prompt,
                     transcript_text, user_turns, assistant_turns, approx_tokens, clean_exit, updated_at
                 )
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(session_id) DO UPDATE SET
                     codename = excluded.codename,
                     emoji = excluded.emoji,
                     project_path = excluded.project_path,
                     title = excluded.title,
                     first_prompt = excluded.first_prompt,
                     transcript_text = excluded.transcript_text,
                     user_turns = excluded.user_turns,
                     assistant_turns = excluded.assistant_turns,
                     approx_tokens = excluded.approx_tokens,
                     clean_exit = excluded.clean_exit,
                     updated_at = excluded.updated_at",
                params![
                    session_id,
                    final_codename,
                    final_emoji,
                    proj,
                    title,
                    first_prompt,
                    transcript_text,
                    user_turns as i64,
                    assistant_turns as i64,
                    final_tokens as i64,
                    clean_flag,
                    now
                ],
            )
            .context("Failed to upsert session_catalog metadata")?;

        Ok(())
    }

    pub fn load_latest_session(
        &self,
        project_path: &Path,
    ) -> Result<Option<(String, Vec<ChatMessage>)>> {
        let proj = normalize_project_path(project_path);
        let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());

        let row: Option<(String, String)> = guard
            .query_row(
                "SELECT session_id, messages_json
                 FROM sessions
                 WHERE project_path = ?1
                 ORDER BY updated_at DESC, rowid DESC
                 LIMIT 1",
                params![proj],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .context("Failed to query latest session")?;

        match row {
            Some((session_id, messages_json)) => {
                let messages: Vec<ChatMessage> = serde_json::from_str(&messages_json)
                    .context("Failed to deserialize session messages JSON")?;
                Ok(Some((session_id, messages)))
            }
            None => Ok(None),
        }
    }

    pub fn list_sessions(
        &self,
        project_path: Option<&Path>,
        limit: usize,
    ) -> Result<Vec<SessionSummary>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let lim = limit as i64;

        if let Some(proj_path) = project_path {
            let proj = normalize_project_path(proj_path);
            let mut stmt = guard.prepare(
                "SELECT session_id, codename, emoji, project_path, title, first_prompt,
                        user_turns, assistant_turns, approx_tokens, clean_exit, updated_at
                 FROM session_catalog
                 WHERE project_path = ?1
                 ORDER BY updated_at DESC, id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![proj, lim], map_session_summary_row)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .context("Failed to list project sessions")
        } else {
            let mut stmt = guard.prepare(
                "SELECT session_id, codename, emoji, project_path, title, first_prompt,
                        user_turns, assistant_turns, approx_tokens, clean_exit, updated_at
                 FROM session_catalog
                 ORDER BY updated_at DESC, id DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![lim], map_session_summary_row)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()
                .context("Failed to list sessions")
        }
    }

    pub fn load_session_by_id(
        &self,
        session_id: &str,
    ) -> Result<Option<(SessionSummary, Vec<ChatMessage>)>> {
        let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());

        let joined: Option<(SessionSummary, String)> = guard
            .query_row(
                "SELECT c.session_id, c.codename, c.emoji, c.project_path, c.title, c.first_prompt,
                        c.user_turns, c.assistant_turns, c.approx_tokens, c.clean_exit, c.updated_at,
                        s.messages_json
                 FROM sessions s
                 LEFT JOIN session_catalog c ON c.session_id = s.session_id
                 WHERE s.session_id = ?1",
                params![session_id],
                |row| {
                    let messages_json: String = row.get(11)?;
                    let cat_sid: Option<String> = row.get(0)?;
                    if cat_sid.is_some() {
                        let summary = map_session_summary_row(row)?;
                        Ok((summary, messages_json))
                    } else {
                        // Graceful compatibility if a pre-v2 row existed in `sessions` without catalog metadata
                        let (def_code, def_emoji) = default_identity_for_session(session_id);
                        let summary = SessionSummary {
                            session_id: session_id.to_string(),
                            codename: def_code.to_string(),
                            emoji: def_emoji.to_string(),
                            project_path: String::new(),
                            title: "Kayıtlı Oturum".to_string(),
                            first_prompt: String::new(),
                            user_turns: 0,
                            assistant_turns: 0,
                            approx_tokens: 0,
                            clean_exit: true,
                            updated_at: String::new(),
                        };
                        Ok((summary, messages_json))
                    }
                },
            )
            .optional()
            .context("Failed to query session by id")?;

        match joined {
            Some((summary, messages_json)) => {
                let messages: Vec<ChatMessage> = serde_json::from_str(&messages_json)
                    .context("Failed to deserialize session messages JSON")?;
                Ok(Some((summary, messages)))
            }
            None => Ok(None),
        }
    }

    /// Searches across all stored sessions using FTS5 BM25 ranking over transcript, title,
    /// first prompt, codename, and session ID, with parameterized LIKE fallback.
    pub fn search_sessions(&self, query: &str, limit: usize) -> Result<Vec<SessionSummary>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self.list_sessions(None, limit);
        }

        let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());

        // 1. Primary path: FTS5 BM25 ranked cross-session search
        if let Some(fts_expr) = sanitize_fts5_query(trimmed)
            && let Ok(hits) = Self::query_sessions_fts(&guard, &fts_expr, limit)
            && !hits.is_empty()
        {
            return Ok(hits);
        }

        // 2. Fallback path: parameterized LIKE substring search
        Self::query_sessions_like_fallback(&guard, trimmed, limit)
    }

    fn query_fts(
        conn: &Connection,
        project_path: Option<&str>,
        fts_expr: &str,
        limit: usize,
    ) -> Result<Vec<MemoryEntry>> {
        let lim = limit as i64;
        if let Some(proj) = project_path {
            let mut stmt = conn.prepare(
                "SELECT m.id, m.project_path, m.category, m.title, m.content, m.created_at
                 FROM memories_fts
                 JOIN memories m ON m.id = memories_fts.rowid
                 WHERE memories_fts MATCH ?1 AND m.project_path = ?2
                 ORDER BY bm25(memories_fts, 5.0, 2.0, 1.5, 0.5) ASC, m.id DESC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![fts_expr, proj, lim], map_memory_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        } else {
            let mut stmt = conn.prepare(
                "SELECT m.id, m.project_path, m.category, m.title, m.content, m.created_at
                 FROM memories_fts
                 JOIN memories m ON m.id = memories_fts.rowid
                 WHERE memories_fts MATCH ?1
                 ORDER BY bm25(memories_fts, 5.0, 2.0, 1.5, 0.5) ASC, m.id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![fts_expr, lim], map_memory_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        }
    }

    fn query_like_fallback(
        conn: &Connection,
        project_path: Option<&str>,
        raw_query: &str,
        limit: usize,
    ) -> Result<Vec<MemoryEntry>> {
        let tokens = extract_clean_tokens(raw_query);
        let needle = tokens
            .first()
            .cloned()
            .unwrap_or_else(|| raw_query.replace('%', "").replace('_', ""));
        let pattern = format!("%{needle}%");
        let lim = limit as i64;

        if let Some(proj) = project_path {
            let mut stmt = conn.prepare(
                "SELECT id, project_path, category, title, content, created_at
                 FROM memories
                 WHERE project_path = ?1
                   AND (title LIKE ?2 OR content LIKE ?2 OR category LIKE ?2)
                 ORDER BY id DESC
                 LIMIT ?3",
            )?;
            let rows = stmt.query_map(params![proj, pattern, lim], map_memory_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, project_path, category, title, content, created_at
                 FROM memories
                 WHERE (title LIKE ?1 OR content LIKE ?1 OR category LIKE ?1)
                 ORDER BY id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![pattern, lim], map_memory_row)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        }
    }

    fn query_sessions_fts(
        conn: &Connection,
        fts_expr: &str,
        limit: usize,
    ) -> Result<Vec<SessionSummary>> {
        let mut stmt = conn.prepare(
            "SELECT c.session_id, c.codename, c.emoji, c.project_path, c.title, c.first_prompt,
                    c.user_turns, c.assistant_turns, c.approx_tokens, c.clean_exit, c.updated_at
             FROM session_catalog_fts
             JOIN session_catalog c ON c.id = session_catalog_fts.rowid
             WHERE session_catalog_fts MATCH ?1
             ORDER BY bm25(session_catalog_fts, 2.0, 4.0, 5.0, 3.5, 1.5, 0.5) ASC,
                      c.updated_at DESC,
                      c.id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![fts_expr, limit as i64], map_session_summary_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }

    fn query_sessions_like_fallback(
        conn: &Connection,
        raw_query: &str,
        limit: usize,
    ) -> Result<Vec<SessionSummary>> {
        let tokens = extract_clean_tokens(raw_query);
        let needle = tokens
            .first()
            .cloned()
            .unwrap_or_else(|| raw_query.replace('%', "").replace('_', ""));
        let pattern = format!("%{needle}%");

        let mut stmt = conn.prepare(
            "SELECT session_id, codename, emoji, project_path, title, first_prompt,
                    user_turns, assistant_turns, approx_tokens, clean_exit, updated_at
             FROM session_catalog
             WHERE title LIKE ?1
                OR first_prompt LIKE ?1
                OR transcript_text LIKE ?1
                OR codename LIKE ?1
                OR session_id LIKE ?1
             ORDER BY updated_at DESC, id DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![pattern, limit as i64], map_session_summary_row)?;
        Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
    }
}

/// Converts arbitrary user/code strings (e.g. `sandbox-exec`, `foo::bar`, `"unclosed`, `NOT AND`)
/// into a safe FTS5 query expression without syntax errors.
pub fn sanitize_fts5_query(raw: &str) -> Option<String> {
    let tokens = extract_clean_tokens(raw);
    if tokens.is_empty() {
        return None;
    }

    // Cap to 14 unique tokens so long natural-language prompts remain fast & crisp
    let mut unique = Vec::new();
    for tok in tokens {
        let lower = tok.to_lowercase();
        if !unique.contains(&lower) {
            unique.push(lower);
            if unique.len() >= 14 {
                break;
            }
        }
    }

    let parts: Vec<String> = unique.into_iter().map(|t| format!("\"{t}\"*")).collect();
    Some(parts.join(" OR "))
}

fn extract_clean_tokens(raw: &str) -> Vec<String> {
    raw.split(|c: char| !c.is_alphanumeric() && c != '_')
        .map(str::trim)
        .filter(|tok| !tok.is_empty() && tok.chars().any(char::is_alphanumeric))
        .map(ToString::to_string)
        .collect()
}

fn normalize_project_path(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

fn default_identity_for_session(session_id: &str) -> (&'static str, &'static str) {
    let mut hash: usize = 5381;
    for b in session_id.bytes() {
        hash = hash.wrapping_mul(33).wrapping_add(usize::from(b));
    }
    DEFAULT_SESSION_IDENTITIES[hash % DEFAULT_SESSION_IDENTITIES.len()]
}

fn estimate_messages_tokens(messages: &[ChatMessage]) -> u64 {
    let total_bytes: usize = messages
        .iter()
        .map(|m| m.content.len() + m.tool_calls.len() * 48)
        .sum();
    (total_bytes / 4) as u64
}

fn extract_session_digest(messages: &[ChatMessage]) -> (String, String, String, usize, usize) {
    let mut user_turns = 0usize;
    let mut assistant_turns = 0usize;
    let mut first_user_opt: Option<&str> = None;
    let mut transcript = String::new();

    for msg in messages {
        match msg.role {
            MessageRole::User => {
                user_turns += 1;
                if first_user_opt.is_none() && !msg.content.trim().is_empty() {
                    first_user_opt = Some(msg.content.trim());
                }
                append_bounded(&mut transcript, &msg.content);
            }
            MessageRole::Assistant => {
                assistant_turns += 1;
                append_bounded(&mut transcript, &msg.content);
            }
            MessageRole::Tool => {
                append_bounded(&mut transcript, &msg.content);
            }
            MessageRole::System => {}
        }
    }

    let first_prompt: String = first_user_opt
        .unwrap_or("")
        .chars()
        .take(240)
        .collect();

    let raw_title_line = first_user_opt
        .and_then(|s| s.lines().find(|l| !l.trim().is_empty()))
        .map(str::trim)
        .unwrap_or("Yeni Oturum");

    let title: String = if raw_title_line.chars().count() > 76 {
        let mut s: String = raw_title_line.chars().take(73).collect();
        s.push_str("...");
        s
    } else {
        raw_title_line.to_string()
    };

    (title, first_prompt, transcript, user_turns, assistant_turns)
}

fn append_bounded(buf: &mut String, segment: &str) {
    let trimmed = segment.trim();
    if trimmed.is_empty() || buf.len() >= MAX_TRANSCRIPT_INDEX_BYTES {
        return;
    }
    if !buf.is_empty() {
        buf.push('\n');
    }
    let remaining = MAX_TRANSCRIPT_INDEX_BYTES.saturating_sub(buf.len());
    if trimmed.len() <= remaining {
        buf.push_str(trimmed);
    } else {
        let mut cut = remaining;
        while cut > 0 && !trimmed.is_char_boundary(cut) {
            cut -= 1;
        }
        buf.push_str(&trimmed[..cut]);
    }
}

fn map_memory_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryEntry> {
    Ok(MemoryEntry {
        id: row.get(0)?,
        project_path: row.get(1)?,
        category: row.get(2)?,
        title: row.get(3)?,
        content: row.get(4)?,
        created_at: row.get(5)?,
    })
}

fn map_session_summary_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionSummary> {
    let user_turns_i64: i64 = row.get(6)?;
    let assistant_turns_i64: i64 = row.get(7)?;
    let approx_tokens_i64: i64 = row.get(8)?;
    let clean_exit_i64: i64 = row.get(9)?;

    Ok(SessionSummary {
        session_id: row.get(0)?,
        codename: row.get(1)?,
        emoji: row.get(2)?,
        project_path: row.get(3)?,
        title: row.get(4)?,
        first_prompt: row.get(5)?,
        user_turns: user_turns_i64.max(0) as usize,
        assistant_turns: assistant_turns_i64.max(0) as usize,
        approx_tokens: approx_tokens_i64.max(0) as u64,
        clean_exit: clean_exit_i64 != 0,
        updated_at: row.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn assert_send_sync<T: Send + Sync + Clone>() {}

    #[test]
    fn memory_store_is_send_sync_and_clone() {
        assert_send_sync::<MemoryStore>();
    }

    #[test]
    fn fts5_bm25_punctuation_safety_and_like_fallback() {
        let db_file = std::env::temp_dir().join(format!("korkut_mem_{}.db", Uuid::new_v4()));
        let store = MemoryStore::open(db_file.clone()).unwrap();
        let proj = Path::new("/workspace/korkut");

        let id1 = store
            .remember(
                proj,
                "security",
                "macOS sandbox-exec Seatbelt profili",
                "Child süreçler StrictSeatbelt ile ~/.ssh ve ~/.aws erişiminden izole edilir.",
            )
            .unwrap();
        let id2 = store
            .remember(
                proj,
                "architecture",
                "crate::providers::ProviderClient",
                "OpenRouter, Anthropic, OpenAI, Gemini ve Ollama SSE akışı sıfır telemetri ile çalışır.",
            )
            .unwrap();
        assert!(id2 > id1);

        // Punctuation torture queries that crash naive FTS5 MATCH:
        for tricky_query in [
            "sandbox-exec",
            "crate::providers::ProviderClient",
            "\"unclosed quote AND OR NOT (crate::providers)",
            "sandbox-exec --profile=strict",
        ] {
            let hits = store.search(Some(proj), tricky_query, 5).unwrap();
            assert!(!hits.is_empty(), "Expected hit for query: {tricky_query}");
        }

        // Pure syntax-operator/punctuation soup with zero matching words must return Ok([]), never Err!
        let syntax_soup = store
            .search(Some(proj), "\"unclosed quote AND OR NOT (foo::bar) --- ***", 5)
            .unwrap();
        assert!(syntax_soup.is_empty());

        // Verify BM25 ranks exact title/topic higher
        let ranked = store
            .search(Some(proj), "sandbox-exec Seatbelt izolasyon", 5)
            .unwrap();
        assert_eq!(ranked[0].id, id1);

        // Verify LIKE fallback catches mid-word substring ("eatbelt" inside "Seatbelt")
        let sub_hits = store.search(Some(proj), "eatbelt", 5).unwrap();
        assert_eq!(sub_hits.len(), 1);
        assert_eq!(sub_hits[0].id, id1);

        // Project isolation check
        let other_proj = Path::new("/workspace/other");
        let empty = store.search(Some(other_proj), "sandbox-exec", 5).unwrap();
        assert!(empty.is_empty());

        // Global search (None project_path) finds across projects
        let global = store.search(None, "ProviderClient", 5).unwrap();
        assert_eq!(global.len(), 1);
        assert_eq!(global[0].id, id2);

        let _ = fs::remove_file(&db_file);
        let _ = fs::remove_file(db_file.with_extension("db-wal"));
        let _ = fs::remove_file(db_file.with_extension("db-shm"));
    }

    #[test]
    fn session_save_update_and_load_latest() {
        let store = MemoryStore::open(PathBuf::from(":memory:")).unwrap();
        let proj = Path::new("/workspace/korkut");

        assert!(store.load_latest_session(proj).unwrap().is_none());

        let msgs_v1 = vec![
            ChatMessage::user("Merhaba Korkut"),
            ChatMessage::assistant("Selam! Nasıl yardımcı olabilirim?", Vec::new()),
        ];
        store.save_session("sess-1", proj, &msgs_v1).unwrap();

        let mut msgs_v2 = msgs_v1.clone();
        msgs_v2.push(ChatMessage::user("Swarm modunu anlat"));
        store.save_session("sess-1", proj, &msgs_v2).unwrap();

        let (loaded_id, loaded_msgs) = store.load_latest_session(proj).unwrap().unwrap();
        assert_eq!(loaded_id, "sess-1");
        assert_eq!(loaded_msgs.len(), 3);
        assert_eq!(loaded_msgs[2].content, "Swarm modunu anlat");

        // Also verify `save_session` automatically populated `session_catalog`
        let listed = store.list_sessions(Some(proj), 10).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].session_id, "sess-1");
        assert_eq!(listed[0].user_turns, 2);
        assert_eq!(listed[0].assistant_turns, 1);
        assert!(listed[0].clean_exit);
    }

    #[test]
    fn rich_session_catalog_crash_detection_and_cross_session_fts5_search() {
        let store = MemoryStore::open(PathBuf::from(":memory:")).unwrap();
        let proj_a = Path::new("/workspace/korkut");
        let proj_b = Path::new("/workspace/analytics");

        // Session 1: Turkish architectural discussion (clean exit)
        let msgs_1 = vec![
            ChatMessage::user("macOS Seatbelt kum havuzu ve önbellek süre aşımı mimarisini tasarla"),
            ChatMessage::assistant(
                "PromptCacheTracker 300 saniye TTL ve ~69B tok uyarı şeridiyle yapılandırıldı.",
                Vec::new(),
            ),
        ];
        store
            .save_session_with_meta(
                "sess-seatbelt",
                "Tuğrul",
                "🦅",
                proj_a,
                &msgs_1,
                18_400,
                true,
            )
            .unwrap();

        // Session 2: English concurrency debugging session that crashed mid-turn (`clean_exit == false`)
        let msgs_2 = vec![
            ChatMessage::user("Investigate tokio RwLock deadlock in WebSocket telemetry pipeline"),
            ChatMessage::assistant(
                "Found lock contention across spawn_blocking frames; switching to parking_lot::RwLock.",
                Vec::new(),
            ),
            ChatMessage::user("Run stress benchmark now"),
        ];
        store
            .save_session_with_meta(
                "sess-crash-42",
                "Bozkurt",
                "🐺",
                proj_b,
                &msgs_2,
                45_900,
                false,
            )
            .unwrap();

        // 1. Project-scoped vs global `list_sessions`
        let proj_a_list = store.list_sessions(Some(proj_a), 10).unwrap();
        assert_eq!(proj_a_list.len(), 1);
        assert_eq!(proj_a_list[0].codename, "Tuğrul");

        let all_sessions = store.list_sessions(None, 10).unwrap();
        assert_eq!(all_sessions.len(), 2);

        // 2. `load_session_by_id` preserves crash flag (`clean_exit == false`) and turn counts
        let (crashed_meta, crashed_msgs) = store
            .load_session_by_id("sess-crash-42")
            .unwrap()
            .unwrap();
        assert_eq!(crashed_meta.codename, "Bozkurt");
        assert_eq!(crashed_meta.emoji, "🐺");
        assert_eq!(crashed_meta.user_turns, 2);
        assert_eq!(crashed_meta.assistant_turns, 1);
        assert_eq!(crashed_meta.approx_tokens, 45_900);
        assert!(!crashed_meta.clean_exit);
        assert_eq!(crashed_msgs.len(), 3);
        assert!(store.load_session_by_id("nonexistent-id").unwrap().is_none());

        // 3. Cross-session FTS5 search with Turkish query
        let tr_hits = store
            .search_sessions("önbellek süre aşımı Seatbelt", 5)
            .unwrap();
        assert_eq!(tr_hits.len(), 1);
        assert_eq!(tr_hits[0].session_id, "sess-seatbelt");

        // 4. Cross-session FTS5 search with English + Rust path punctuation query
        let en_hits = store
            .search_sessions("parking_lot::RwLock WebSocket deadlock", 5)
            .unwrap();
        assert_eq!(en_hits.len(), 1);
        assert_eq!(en_hits[0].session_id, "sess-crash-42");

        // 5. Search by Turkic agent codename
        let codename_hits = store.search_sessions("Tuğrul", 5).unwrap();
        assert_eq!(codename_hits.len(), 1);
        assert_eq!(codename_hits[0].session_id, "sess-seatbelt");
    }
}
