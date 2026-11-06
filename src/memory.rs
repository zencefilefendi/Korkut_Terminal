use crate::config::KorkutConfig;
use crate::types::{ChatMessage, MemoryEntry};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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
"#;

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
        let proj = normalize_project_path(project_path);
        let json = serde_json::to_string(messages).context("Failed to serialize session messages")?;
        let now = chrono::Utc::now().to_rfc3339();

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
    }
}
