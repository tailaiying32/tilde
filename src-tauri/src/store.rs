//! The app's saved state: projects, chats, each chat's events, and settings.
//! One SQLite file. A chat's history comes only from here, never from the
//! agent's own transcript files.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::events::{AgentEvent, Block};
use crate::worktree::{PrInfo, Worktree};

/// A chat's saved events after the one with ID `after`, oldest first: each
/// one's ID and the event as saved.
fn events_after(conn: &Connection, session_id: &str, after: i64) -> Result<Vec<(i64, String)>, String> {
    conn.prepare("SELECT id, payload FROM events WHERE session_id = ?1 AND id > ?2 ORDER BY id")
        .map_err(err)?
        .query_map(params![session_id, after], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(err)?
        .collect::<Result<_, _>>()
        .map_err(err)
}

/// A chat's title is its first message, cut to this many characters.
const TITLE_CHARS: usize = 60;

pub struct Store {
    conn: Mutex<Connection>,
    /// The events this process added, by chat: their IDs, oldest first.
    /// Anything else in a chat's history came from another process, the
    /// terminal mode when this is the app (see `added_elsewhere`).
    own: Mutex<HashMap<String, Vec<i64>>>,
}

/// A chat, as the sidebar and the chat view need it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionRow {
    pub id: String,
    pub project_path: String,
    pub title: String,
    /// Permission mode last used ("default", "acceptEdits", "plan").
    pub mode: String,
    /// Model last chosen: an alias, a full name, or "default".
    pub model: String,
    /// Effort level picked for this chat, or "default" for the agent's own default.
    pub effort: String,
    /// The agent's own ID for the chat, once it has started. Needed to resume.
    pub agent_session_id: Option<String>,
    /// Milliseconds since 1970.
    pub last_used_at: i64,
    /// Where the chat's agent works when it has a worktree (live or put away).
    pub work_path: Option<String>,
    /// The worktree's branch.
    pub branch: Option<String>,
    /// "live" or "put_away"; None without a worktree.
    pub wt_status: Option<String>,
    /// The chat's pull requests as last seen, oldest first.
    pub prs: Vec<PrInfo>,
    /// When the chat was moved to the trash (ms); None when it isn't there.
    pub trashed_at: Option<i64>,
    /// The agent the chat runs on (one of `agent::ALL`). Set when the
    /// chat is made and never changed.
    pub agent: String,
    /// Where the project's folder used to be, oldest first, when it was moved
    /// or renamed: paths in the chat's history may still name these.
    pub former_paths: Vec<String>,
    /// When the chat was pinned to the sidebar's pinned section (ms); None when it isn't.
    pub pinned_at: Option<i64>,
}

/// Everything about a chat's git state, for the session manager and the sweep.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatGit {
    pub id: String,
    pub project_path: String,
    pub title: String,
    pub last_used_at: i64,
    /// None = not asked yet; "worktree" or "here".
    pub choice: Option<String>,
    /// "live" or "put_away".
    pub status: Option<String>,
    pub worktree: Option<Worktree>,
    pub put_away_at: Option<i64>,
    /// When the worktree's work was first seen to have landed.
    pub merged_at: Option<i64>,
    /// The chat's pull requests as last seen, oldest first.
    pub prs: Vec<PrInfo>,
    /// The main folder's branch and commit when the chat began.
    pub start_branch: Option<String>,
    pub start_commit: Option<String>,
    pub trashed_at: Option<i64>,
}

/// A terminal tab as saved at quit, to come back closed with its output.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedTerminal {
    pub id: String,
    /// The project's main folder, as the window names it.
    pub project: String,
    /// Where its shell started.
    pub folder: String,
    /// The chat worktree folder it was opened in, if any.
    pub worktree: Option<String>,
    /// Its name when nothing runs in it.
    pub label: String,
    /// Its place among the project's tabs.
    pub position: i64,
    /// The last of its output, raw.
    pub output: Vec<u8>,
    /// The chat whose agent opened it, while the user hasn't typed in it.
    pub chat: Option<String>,
    pub saved_at: i64,
}

/// A project folder and its chats, newest first.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProjectRow {
    pub id: String,
    pub path: String,
    pub sessions: Vec<SessionRow>,
    /// The folder is gone: moved, renamed or on a drive that isn't there.
    /// The store doesn't look; the command that lists projects fills it in.
    pub missing: bool,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn err(e: rusqlite::Error) -> String {
    format!("Saved data error: {e}")
}

/// A line with each dropped file, `[name](<path>)`, written as just `[name]`.
fn without_file_paths(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(at) = rest.find("](<") {
        let Some(end) = rest[at..].find(">)") else { break };
        out.push_str(&rest[..=at]);
        rest = &rest[at + end + 2..];
    }
    out + rest
}

/// The first line of a message, cut to a title's length.
fn title_from(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let line = without_file_paths(line);
    let line = line.as_str();
    let mut title: String = line.chars().take(TITLE_CHARS).collect();
    if line.chars().count() > TITLE_CHARS {
        title.push('…');
    }
    title
}

const SESSION_COLUMNS: &str = "s.id, p.path, s.title, s.mode, s.model, s.agent_session_id, \
     s.last_used_at, s.wt, s.wt_status, s.prs, s.trashed_at, s.effort, s.agent, p.former_paths, s.pinned_at";

/// A JSON column read leniently: unreadable means absent.
fn json_col<T: serde::de::DeserializeOwned>(row: &rusqlite::Row, i: usize) -> rusqlite::Result<Option<T>> {
    let text: Option<String> = row.get(i)?;
    Ok(text.and_then(|t| serde_json::from_str(&t).ok()))
}

fn session_from(row: &rusqlite::Row) -> rusqlite::Result<SessionRow> {
    let worktree: Option<Worktree> = json_col(row, 7)?;
    let wt_status: Option<String> = row.get(8)?;
    let worktree = worktree.filter(|_| wt_status.is_some());
    Ok(SessionRow {
        id: row.get(0)?,
        project_path: row.get(1)?,
        title: row.get(2)?,
        mode: row.get(3)?,
        model: row.get(4)?,
        agent_session_id: row.get(5)?,
        last_used_at: row.get(6)?,
        work_path: worktree.as_ref().map(|w| w.work_path().to_string_lossy().into_owned()),
        branch: worktree.map(|w| w.branch),
        wt_status,
        prs: json_col(row, 9)?.unwrap_or_default(),
        trashed_at: row.get(10)?,
        effort: row.get(11)?,
        agent: row.get(12)?,
        former_paths: json_col(row, 13)?.unwrap_or_default(),
        pinned_at: row.get(14)?,
    })
}

const GIT_COLUMNS: &str = "s.id, p.path, s.title, s.last_used_at, s.worktree_choice, s.wt_status, \
     s.wt, s.wt_put_away_at, s.prs, s.start_branch, s.start_commit, s.trashed_at, \
     s.wt_merged_at";

fn git_from(row: &rusqlite::Row) -> rusqlite::Result<ChatGit> {
    Ok(ChatGit {
        id: row.get(0)?,
        project_path: row.get(1)?,
        title: row.get(2)?,
        last_used_at: row.get(3)?,
        choice: row.get(4)?,
        status: row.get(5)?,
        worktree: json_col(row, 6)?,
        put_away_at: row.get(7)?,
        prs: json_col(row, 8)?.unwrap_or_default(),
        start_branch: row.get(9)?,
        start_commit: row.get(10)?,
        trashed_at: row.get(11)?,
        merged_at: row.get(12)?,
    })
}

/// Columns added after the first release, as (name, definition). Missing ones
/// are added on open, so an older store upgrades in place.
const ADDED_SESSION_COLUMNS: &[(&str, &str)] = &[
    // "auto" (cut from the first message), "generated" or "user".
    ("title_source", "TEXT NOT NULL DEFAULT 'auto'"),
    // The main folder's branch (None when detached) and commit when the chat began.
    ("start_branch", "TEXT"),
    ("start_commit", "TEXT"),
    // None = not asked yet; "worktree" or "here".
    ("worktree_choice", "TEXT"),
    // The chat's worktree as JSON (`worktree::Worktree`), kept while put away.
    ("wt", "TEXT"),
    // "live" or "put_away"; None = no worktree.
    ("wt_status", "TEXT"),
    ("wt_put_away_at", "INTEGER"),
    ("wt_merged_at", "INTEGER"),
    // One pull request as JSON. No longer used: `prs` replaced it.
    ("pr", "TEXT"),
    ("trashed_at", "INTEGER"),
    // Effort level picked for this chat; "default" = the agent's own default.
    ("effort", "TEXT NOT NULL DEFAULT 'default'"),
    // The chat's pull requests: a JSON list of `worktree::PrInfo`, oldest first.
    ("prs", "TEXT"),
    // Something the app has to tell the chat's agent with its next message
    // (its folder moved, say). Cleared once told.
    ("pending_note", "TEXT"),
    // When the chat was pinned to the top of the sidebar (ms); None = not pinned.
    ("pinned_at", "INTEGER"),
    // 1 for a side chat that became a chat, until its agent first starts as
    // one: it is then told a main chat's instructions (`SpawnOptions::retell`).
    ("retell", "INTEGER"),
];

fn migrate(conn: &Connection) -> Result<(), String> {
    let existing: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('sessions')")
        .map_err(err)?
        .query_map([], |row| row.get(0))
        .map_err(err)?
        .collect::<Result<_, _>>()
        .map_err(err)?;
    for (name, definition) in ADDED_SESSION_COLUMNS {
        if !existing.iter().any(|c| c == name) {
            conn.execute_batch(&format!("ALTER TABLE sessions ADD COLUMN {name} {definition}"))
                .map_err(err)?;
            // A chat used to keep one pull request; it becomes the list's first.
            if *name == "prs" {
                conn.execute_batch("UPDATE sessions SET prs = json_array(json(pr)) WHERE pr IS NOT NULL")
                    .map_err(err)?;
            }
        }
    }
    // Where a project's folder used to be: a JSON list of paths, oldest first.
    let has_former: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('projects') WHERE name = 'former_paths'")
        .map_err(err)?
        .exists([])
        .map_err(err)?;
    if !has_former {
        conn.execute_batch("ALTER TABLE projects ADD COLUMN former_paths TEXT")
            .map_err(err)?;
    }
    // Persistent OS bookmark for following renamed/moved project folders.
    let has_bookmark: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('projects') WHERE name = 'bookmark'")
        .map_err(err)?
        .exists([])
        .map_err(err)?;
    if !has_bookmark {
        conn.execute_batch("ALTER TABLE projects ADD COLUMN bookmark BLOB")
            .map_err(err)?;
    }
    // The chat whose agent opened a terminal tab.
    let has_chat: bool = conn
        .prepare("SELECT 1 FROM pragma_table_info('terminals') WHERE name = 'chat'")
        .map_err(err)?
        .exists([])
        .map_err(err)?;
    if !has_chat {
        conn.execute_batch("ALTER TABLE terminals ADD COLUMN chat TEXT").map_err(err)?;
    }
    Ok(())
}

/// `path` with the folder `from` at its start swapped for `to`: the same file
/// after its folder moved. None when it isn't in that folder.
pub fn swap_root(path: &str, from: &str, to: &str) -> Option<String> {
    let from = from.trim_end_matches(['/', '\\']);
    let rest = path.strip_prefix(from)?;
    (rest.is_empty() || rest.starts_with(['/', '\\'])).then(|| format!("{}{rest}", to.trim_end_matches(['/', '\\'])))
}

/// The search index over what was said in every chat (`chat_text`): one row
/// per user message, per piece of the agent's own text (a subagent's is left
/// out) and per chat title (`role` "user", "agent" or "title"; a title's
/// `event_id` is 0). Tool calls and their output are not in it.
///
/// Filled once from the saved history, the first time a build with the index
/// opens the store; `append_event` and the title writes keep it current.
fn build_chat_index(conn: &Connection) -> Result<(), String> {
    let built: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key = 'chat_index'", [], |r| r.get(0))
        .optional()
        .map_err(err)?;
    if built.is_some() {
        return Ok(());
    }
    conn.execute_batch(
        "BEGIN;
         DELETE FROM chat_text;
         INSERT INTO chat_text (body, session_id, event_id, role)
             SELECT json_extract(payload, '$.text'), session_id, id, 'user' FROM events
             WHERE json_extract(payload, '$.kind') = 'user_message';
         INSERT INTO chat_text (body, session_id, event_id, role)
             SELECT json_extract(payload, '$.block.text'), session_id, id, 'agent' FROM events
             WHERE json_extract(payload, '$.kind') = 'assistant_block'
               AND json_extract(payload, '$.block.type') = 'text'
               AND json_extract(payload, '$.parent_tool_id') IS NULL;
         DELETE FROM chat_text WHERE role = 'user' AND event_id IN (
             SELECT e.id FROM events w JOIN events e ON e.session_id = w.session_id
             WHERE json_extract(w.payload, '$.kind') = 'message_withdrawn'
               AND json_extract(e.payload, '$.kind') = 'user_message'
               AND json_extract(e.payload, '$.id') = json_extract(w.payload, '$.id'));
         INSERT INTO chat_text (body, session_id, event_id, role)
             SELECT title, id, 0, 'title' FROM sessions;
         INSERT INTO settings (key, value) VALUES ('chat_index', '1');
         COMMIT;",
    )
    .map_err(err)
}

/// Puts a chat's title in the search index, in place of the one there.
fn index_title(conn: &Connection, session_id: &str, title: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM chat_text WHERE session_id = ?1 AND role = 'title'",
        [session_id],
    )?;
    conn.execute(
        "INSERT INTO chat_text (body, session_id, event_id, role) VALUES (?1, ?2, 0, 'title')",
        params![title, session_id],
    )?;
    Ok(())
}

/// The words of a search, as the index matches them: lowercase, letters and
/// digits only, no one-letter words, no repeats, twelve at most.
pub fn search_words(query: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for word in query.to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        if word.chars().count() >= 2 && !words.iter().any(|w| w == word) {
            words.push(word.to_string());
        }
    }
    words.truncate(12);
    words
}

/// A search for rows holding every word (`AND`) or any of them (`OR`).
fn match_text(words: &[String], joiner: &str) -> String {
    let quoted: Vec<String> = words.iter().map(|w| format!("\"{w}\"")).collect();
    quoted.join(joiner)
}

/// A chat a search found.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatHit {
    pub session: SessionRow,
    /// How many messages the user sent in it.
    pub turns: usize,
    /// A few words around the best match in what was said; empty when only
    /// the title matched.
    pub snippet: String,
    /// The turn that match is in, counted from 1.
    pub snippet_turn: usize,
}

/// One match inside a chat.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnHit {
    /// Counted from 1.
    pub turn: usize,
    /// "user" or "agent".
    pub role: String,
    pub snippet: String,
}

/// How many chats a search hands back; the rest are only counted.
const SEARCH_CHATS: usize = 8;

/// How many of a chat's messages the user sent up to an event (all of them
/// with `upto` None), not counting ones taken back. Counted from the search
/// index, which has one row for each: reading a long chat's saved events for
/// this took 30 times as long, and a search asks it for every chat it lists.
fn turns_upto(conn: &Connection, session_id: &str, upto: Option<i64>) -> rusqlite::Result<usize> {
    conn.query_row(
        "SELECT count(*) FROM chat_text WHERE session_id = ?1 AND role = 'user' AND event_id <= ?2",
        params![session_id, upto.unwrap_or(i64::MAX)],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n as usize)
}

impl Store {
    /// Opens (or creates) the store in `dir`. A database made when the app
    /// was called Harness keeps its file name, so an older build opens the same one.
    pub fn open(dir: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("Can't create {}: {e}", dir.display()))?;
        let old = dir.join("harness.db");
        let file = if old.exists() { old } else { dir.join("tilde.db") };
        Self::with(Connection::open(file).map_err(err)?)
    }

    #[cfg(test)]
    pub(crate) fn in_memory() -> Self {
        Self::with(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn with(conn: Connection) -> Result<Self, String> {
        // WAL keeps writes cheap while events stream in; a lost last write after
        // a power cut is acceptable for chat history.
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS projects (
                 id TEXT PRIMARY KEY,
                 path TEXT NOT NULL UNIQUE,
                 created_at INTEGER NOT NULL,
                 last_used_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS sessions (
                 id TEXT PRIMARY KEY,
                 project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                 agent TEXT NOT NULL DEFAULT 'claude-code',
                 agent_session_id TEXT,
                 title TEXT NOT NULL,
                 mode TEXT NOT NULL DEFAULT 'default',
                 model TEXT NOT NULL DEFAULT 'default',
                 created_at INTEGER NOT NULL,
                 last_used_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS events (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 payload TEXT NOT NULL,
                 created_at INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS events_by_session ON events (session_id, id);
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS terminals (
                 id TEXT PRIMARY KEY,
                 project TEXT NOT NULL,
                 folder TEXT NOT NULL,
                 worktree TEXT,
                 label TEXT NOT NULL,
                 position INTEGER NOT NULL,
                 output BLOB NOT NULL,
                 saved_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS browser_sites (
                 project TEXT NOT NULL,
                 site TEXT NOT NULL,
                 added_at INTEGER NOT NULL,
                 PRIMARY KEY (project, site)
             );
             CREATE TABLE IF NOT EXISTS pinned_docs (
                 project TEXT NOT NULL,
                 name TEXT NOT NULL,
                 pinned_at INTEGER NOT NULL,
                 PRIMARY KEY (project, name)
             );
             CREATE VIRTUAL TABLE IF NOT EXISTS chat_text USING fts5(
                 body, session_id UNINDEXED, event_id UNINDEXED, role UNINDEXED,
                 tokenize = 'porter unicode61'
             );",
        )
        .map_err(err)?;
        migrate(&conn)?;
        build_chat_index(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
            own: Mutex::default(),
        })
    }

    /// Replaces the saved terminal tabs with these.
    pub fn save_terminals(&self, tabs: &[SavedTerminal]) -> Result<(), String> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().map_err(err)?;
        tx.execute("DELETE FROM terminals", []).map_err(err)?;
        for t in tabs {
            tx.execute(
                "INSERT INTO terminals (id, project, folder, worktree, label, position, output, saved_at, chat)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![t.id, t.project, t.folder, t.worktree, t.label, t.position, t.output, t.saved_at, t.chat],
            )
            .map_err(err)?;
        }
        tx.commit().map_err(err)
    }

    /// The saved terminal tabs of projects that still exist, in order.
    pub fn load_terminals(&self) -> Result<Vec<SavedTerminal>, String> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare(
                "SELECT id, project, folder, worktree, label, position, output, saved_at, chat FROM terminals
                 WHERE project IN (SELECT path FROM projects) ORDER BY project, position",
            )
            .map_err(err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SavedTerminal {
                    id: row.get(0)?,
                    project: row.get(1)?,
                    folder: row.get(2)?,
                    worktree: row.get(3)?,
                    label: row.get(4)?,
                    position: row.get(5)?,
                    output: row.get(6)?,
                    saved_at: row.get(7)?,
                    chat: row.get(8)?,
                })
            })
            .map_err(err)?;
        rows.collect::<Result<_, _>>().map_err(err)
    }

    /// Every project that has chats, most recently used first, each with its
    /// chats newest first.
    pub fn sidebar(&self) -> Result<Vec<ProjectRow>, String> {
        let conn = self.conn.lock().unwrap();
        let mut projects: Vec<ProjectRow> = conn
            .prepare("SELECT id, path FROM projects ORDER BY last_used_at DESC")
            .map_err(err)?
            .query_map([], |row| {
                Ok(ProjectRow {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    sessions: Vec::new(),
                    missing: false,
                })
            })
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;

        let mut by_project = conn
            .prepare(&format!(
                "SELECT {SESSION_COLUMNS} FROM sessions s JOIN projects p ON p.id = s.project_id
                 WHERE s.project_id = ?1 AND s.trashed_at IS NULL ORDER BY s.last_used_at DESC"
            ))
            .map_err(err)?;
        for project in &mut projects {
            project.sessions = by_project
                .query_map([&project.id], session_from)
                .map_err(err)?
                .collect::<Result<_, _>>()
                .map_err(err)?;
        }
        projects.retain(|p| !p.sessions.is_empty());
        Ok(projects)
    }

    pub fn session(&self, session_id: &str) -> Result<Option<SessionRow>, String> {
        self.conn
            .lock()
            .unwrap()
            .query_row(
                &format!(
                    "SELECT {SESSION_COLUMNS} FROM sessions s JOIN projects p ON p.id = s.project_id
                     WHERE s.id = ?1"
                ),
                [session_id],
                session_from,
            )
            .optional()
            .map_err(err)
    }

    /// Called for every message sent. Creates the project and the chat the first
    /// time (titled after `first_message`), and marks both as just used.
    /// Returns true when the chat was created by this call.
    pub fn touch_session(
        &self,
        session_id: &str,
        project_path: &str,
        first_message: &str,
        mode: &str,
        model: &str,
    ) -> Result<bool, String> {
        let now = now_ms();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().map_err(err)?;
        tx.execute(
            "INSERT INTO projects (id, path, created_at, last_used_at) VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT(path) DO UPDATE SET last_used_at = ?3",
            params![uuid::Uuid::new_v4().to_string(), project_path, now],
        )
        .map_err(err)?;
        let project_id: String = tx
            .query_row("SELECT id FROM projects WHERE path = ?1", [project_path], |r| r.get(0))
            .map_err(err)?;
        let created = tx
            .query_row("SELECT 1 FROM sessions WHERE id = ?1", [session_id], |_| Ok(()))
            .optional()
            .map_err(err)?
            .is_none();
        // A chat stays in the folder it started in; later sends don't move it.
        let title = title_from(first_message);
        tx.execute(
            "INSERT INTO sessions (id, project_id, title, mode, model, created_at, last_used_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
             ON CONFLICT(id) DO UPDATE SET mode = ?4, model = ?5, last_used_at = ?6",
            params![session_id, project_id, title, mode, model, now],
        )
        .map_err(err)?;
        if created {
            index_title(&tx, session_id, &title).map_err(err)?;
        }
        tx.commit().map_err(err)?;
        Ok(created)
    }

    /// The agent a new chat runs on. Called once, when the chat is made.
    pub fn set_agent(&self, session_id: &str, agent: &str) -> Result<(), String> {
        self.conn
            .lock()
            .unwrap()
            .execute("UPDATE sessions SET agent = ?2 WHERE id = ?1", params![session_id, agent])
            .map_err(err)?;
        Ok(())
    }

    /// Whether the chat still has the cut title from its first message (neither
    /// written by the agent nor renamed by the user).
    pub fn needs_title(&self, session_id: &str) -> Result<bool, String> {
        self.conn
            .lock()
            .unwrap()
            .query_row("SELECT title_source = 'auto' FROM sessions WHERE id = ?1", [session_id], |r| r.get(0))
            .optional()
            .map(|v| v.unwrap_or(false))
            .map_err(err)
    }

    /// Replaces the title cut from the first message with a written one. A chat
    /// the user renamed keeps its name. Returns whether the title changed.
    pub fn set_generated_title(&self, session_id: &str, title: &str) -> Result<bool, String> {
        let title: String = title.trim().chars().take(TITLE_CHARS).collect();
        if title.is_empty() {
            return Ok(false);
        }
        let conn = self.conn.lock().unwrap();
        let changed = conn
            .execute(
                "UPDATE sessions SET title = ?2, title_source = 'generated'
                 WHERE id = ?1 AND title_source = 'auto'",
                params![session_id, title],
            )
            .map_err(err)?
            > 0;
        if changed {
            index_title(&conn, session_id, &title).map_err(err)?;
        }
        Ok(changed)
    }

    /// Chats in the trash, most recently trashed first.
    pub fn trash(&self) -> Result<Vec<SessionRow>, String> {
        let conn = self.conn.lock().unwrap();
        let rows = conn
            .prepare(&format!(
                "SELECT {SESSION_COLUMNS} FROM sessions s JOIN projects p ON p.id = s.project_id
                 WHERE s.trashed_at IS NOT NULL ORDER BY s.trashed_at DESC"
            ))
            .map_err(err)?
            .query_map([], session_from)
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err);
        rows
    }

    /// A chat's git state. None if the chat doesn't exist.
    pub fn chat_git(&self, session_id: &str) -> Result<Option<ChatGit>, String> {
        self.conn
            .lock()
            .unwrap()
            .query_row(
                &format!(
                    "SELECT {GIT_COLUMNS} FROM sessions s JOIN projects p ON p.id = s.project_id
                     WHERE s.id = ?1"
                ),
                [session_id],
                git_from,
            )
            .optional()
            .map_err(err)
    }

    /// Every chat the cleanup sweep may act on: with a worktree, in the trash,
    /// or with a pull request still open (to keep its state fresh).
    pub fn sweep_list(&self) -> Result<Vec<ChatGit>, String> {
        let conn = self.conn.lock().unwrap();
        let rows = conn
            .prepare(&format!(
                "SELECT {GIT_COLUMNS} FROM sessions s JOIN projects p ON p.id = s.project_id
                 WHERE s.wt_status IS NOT NULL OR s.trashed_at IS NOT NULL
                    OR s.prs LIKE '%\"state\":\"open\"%' OR s.prs LIKE '%\"state\":\"draft\"%'"
            ))
            .map_err(err)?
            .query_map([], git_from)
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err);
        rows
    }

    /// The folder names of every chat's worktree, put away or trashed ones
    /// too: what the sweep must not take for a folder no chat uses.
    pub fn worktree_names(&self) -> Result<std::collections::HashSet<std::ffi::OsString>, String> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT wt FROM sessions WHERE wt IS NOT NULL").map_err(err)?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
        let mut names = std::collections::HashSet::new();
        for json in rows {
            let wt: Worktree = serde_json::from_str(&json.map_err(err)?).map_err(|e| e.to_string())?;
            if let Some(name) = wt.path.file_name() {
                names.insert(name.to_owned());
            }
        }
        Ok(names)
    }

    /// Whether a folder is a project already.
    pub fn has_project(&self, path: &str) -> Result<bool, String> {
        self.conn
            .lock()
            .unwrap()
            .prepare("SELECT 1 FROM projects WHERE path = ?1")
            .map_err(err)?
            .exists([path])
            .map_err(err)
    }

    /// Every project's folder path alongside its saved OS bookmark, if any.
    pub fn project_bookmarks(&self) -> Result<Vec<(String, Option<Vec<u8>>)>, String> {
        let conn = self.conn.lock().unwrap();
        let rows = conn
            .prepare("SELECT path, bookmark FROM projects")
            .map_err(err)?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err);
        rows
    }

    pub fn set_project_bookmark(&self, path: &str, bookmark: &[u8]) -> Result<(), String> {
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE projects SET bookmark = ?2 WHERE path = ?1", params![path, bookmark])
            .map_err(err)?;
        Ok(())
    }

    pub fn has_project_bookmark(&self, path: &str) -> Result<bool, String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT bookmark IS NOT NULL FROM projects WHERE path = ?1", [path], |r| r.get(0))
            .optional()
            .map_err(err)
            .map(|b| b.unwrap_or(false))
    }

    /// Every project's folder, with the commit its repo was on when the
    /// newest of its chats that noted one began. A folder holding that commit
    /// is the same repo: how a moved project is recognised.
    pub fn project_commits(&self) -> Result<Vec<(String, Option<String>)>, String> {
        let conn = self.conn.lock().unwrap();
        let rows = conn
            .prepare(
                "SELECT p.path, (SELECT s.start_commit FROM sessions s
                                 WHERE s.project_id = p.id AND s.start_commit IS NOT NULL
                                 ORDER BY s.last_used_at DESC LIMIT 1)
                 FROM projects p",
            )
            .map_err(err)?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err);
        rows
    }

    /// Re-points a project whose folder moved from `from` to `to`, and
    /// everything kept by that path: its chats (by joining the project
    /// already at `to`, if there is one), its saved terminal tabs, and each
    /// chat's worktree record (`repo`: the repo `to` is in and its place in
    /// it, when it is in one). `from` is added to the folders the project
    /// used to be at, and each chat's agent is left a note for its next
    /// message. Returns the moved chats' IDs.
    pub fn relocate_project(&self, from: &str, to: &str, repo: Option<(&Path, &str)>) -> Result<Vec<String>, String> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().map_err(err)?;
        let found = |path: &str| -> Result<Option<(String, Vec<String>)>, String> {
            tx.query_row("SELECT id, former_paths FROM projects WHERE path = ?1", [path], |row| {
                Ok((row.get::<_, String>(0)?, json_col::<Vec<String>>(row, 1)?.unwrap_or_default()))
            })
            .optional()
            .map_err(err)
        };
        let (from_id, mut former) = found(from)?.ok_or("That folder isn't one of the projects.")?;
        former.push(from.to_string());
        let chats: Vec<(String, Option<Worktree>)> = tx
            .prepare("SELECT id, wt FROM sessions WHERE project_id = ?1")
            .map_err(err)?
            .query_map([&from_id], |row| Ok((row.get(0)?, json_col(row, 1)?)))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;

        // The project: renamed, or folded into the one already at the new place.
        let kept = match found(to)? {
            Some((to_id, mut theirs)) => {
                tx.execute("UPDATE sessions SET project_id = ?1 WHERE project_id = ?2", params![to_id, from_id])
                    .map_err(err)?;
                tx.execute("DELETE FROM projects WHERE id = ?1", [&from_id]).map_err(err)?;
                theirs.extend(former);
                former = theirs;
                to_id
            }
            None => {
                tx.execute("UPDATE projects SET path = ?1 WHERE id = ?2", params![to, from_id])
                    .map_err(err)?;
                from_id
            }
        };
        former.retain(|path| path != to);
        former.dedup();
        tx.execute(
            "UPDATE projects SET former_paths = ?1, last_used_at = ?2 WHERE id = ?3",
            params![serde_json::to_string(&former).map_err(|e| e.to_string())?, now_ms(), kept],
        )
        .map_err(err)?;

        // Its terminal tabs, after any the new place already has.
        let next: i64 = tx
            .query_row("SELECT coalesce(max(position) + 1, 0) FROM terminals WHERE project = ?1", [to], |r| r.get(0))
            .map_err(err)?;
        let tabs: Vec<(String, String)> = tx
            .prepare("SELECT id, folder FROM terminals WHERE project = ?1 ORDER BY position")
            .map_err(err)?
            .query_map([from], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        for (at, (id, folder)) in tabs.iter().enumerate() {
            let folder = swap_root(folder, from, to).unwrap_or_else(|| folder.clone());
            tx.execute(
                "UPDATE terminals SET project = ?1, folder = ?2, position = ?3 WHERE id = ?4",
                params![to, folder, next + at as i64, id],
            )
            .map_err(err)?;
        }

        // Its browser's allowed sites, joined with any the new place has.
        tx.execute(
            "INSERT OR IGNORE INTO browser_sites (project, site, added_at)
             SELECT ?2, site, added_at FROM browser_sites WHERE project = ?1",
            params![from, to],
        )
        .map_err(err)?;
        tx.execute("DELETE FROM browser_sites WHERE project = ?1", [from]).map_err(err)?;

        // Its pinned docs, the same way (the docs folder itself moves in `home.rs`).
        tx.execute(
            "INSERT OR IGNORE INTO pinned_docs (project, name, pinned_at)
             SELECT ?2, name, pinned_at FROM pinned_docs WHERE project = ?1",
            params![from, to],
        )
        .map_err(err)?;
        tx.execute("DELETE FROM pinned_docs WHERE project = ?1", [from]).map_err(err)?;

        // Each chat: its worktree's repo, and a word for its agent.
        let note = format!(
            "This project's folder moved from {from} to {to}. Paths under the old folder are now under the new one."
        );
        for (id, worktree) in &chats {
            if let (Some(mut worktree), Some((root, subpath))) = (worktree.clone(), repo) {
                worktree.repo_root = root.to_path_buf();
                worktree.subpath = subpath.to_string();
                let json = serde_json::to_string(&worktree).map_err(|e| e.to_string())?;
                tx.execute("UPDATE sessions SET wt = ?2 WHERE id = ?1", params![id, json])
                    .map_err(err)?;
            }
            tx.execute(
                "UPDATE sessions SET pending_note = CASE
                     WHEN pending_note IS NULL OR pending_note = '' THEN ?2
                     ELSE pending_note || char(10) || char(10) || ?2 END
                 WHERE id = ?1",
                params![id, note],
            )
            .map_err(err)?;
        }
        tx.commit().map_err(err)?;
        Ok(chats.into_iter().map(|(id, _)| id).collect())
    }

    /// `add_pending_note` for every saved chat, the ones in the trash too.
    pub fn add_pending_note_to_all(&self, note: &str) -> Result<(), String> {
        self.exec(
            "UPDATE sessions SET pending_note = CASE
                 WHEN pending_note IS NULL OR pending_note = '' THEN ?1
                 ELSE pending_note || char(10) || char(10) || ?1 END",
            params![note],
        )
    }

    /// Leaves something for the chat's agent to be told with the chat's next
    /// message. Added after anything already waiting.
    pub fn add_pending_note(&self, session_id: &str, note: &str) -> Result<(), String> {
        self.exec(
            "UPDATE sessions SET pending_note = CASE
                 WHEN pending_note IS NULL OR pending_note = '' THEN ?2
                 ELSE pending_note || char(10) || char(10) || ?2 END
             WHERE id = ?1",
            params![session_id, note],
        )
    }

    /// What is waiting to be told to the chat's agent, which is then cleared:
    /// it is told once.
    pub fn take_pending_note(&self, session_id: &str) -> Result<Option<String>, String> {
        let conn = self.conn.lock().unwrap();
        let note: Option<String> = conn
            .query_row("SELECT pending_note FROM sessions WHERE id = ?1", [session_id], |r| r.get(0))
            .optional()
            .map_err(err)?
            .flatten();
        let note = note.filter(|n| !n.trim().is_empty());
        if note.is_some() {
            conn.execute("UPDATE sessions SET pending_note = NULL WHERE id = ?1", [session_id])
                .map_err(err)?;
        }
        Ok(note)
    }

    /// Where the main folder was when the chat began. Set once.
    pub fn set_start(&self, session_id: &str, branch: Option<&str>, commit: &str) -> Result<(), String> {
        self.exec(
            "UPDATE sessions SET start_branch = ?2, start_commit = ?3 WHERE id = ?1",
            params![session_id, branch, commit],
        )
    }

    pub fn set_choice(&self, session_id: &str, choice: Option<&str>) -> Result<(), String> {
        self.exec(
            "UPDATE sessions SET worktree_choice = ?2 WHERE id = ?1",
            params![session_id, choice],
        )
    }

    /// Saves a chat's worktree as live (its folder exists) or put away.
    ///
    /// A chat starting a new worktree (none saved) drops its finished pull
    /// requests: new work, new list. It keeps them while any is open or a
    /// draft, and through being put away and brought back.
    pub fn set_worktree(&self, session_id: &str, worktree: &Worktree, status: &str) -> Result<(), String> {
        let json = serde_json::to_string(worktree).map_err(|e| e.to_string())?;
        let put_away_at = (status == "put_away").then(now_ms);
        self.exec(
            "UPDATE sessions SET wt = ?2, wt_status = ?3, wt_put_away_at = ?4, wt_merged_at = NULL,
                 prs = CASE WHEN wt IS NULL AND prs NOT LIKE '%\"state\":\"open\"%'
                                 AND prs NOT LIKE '%\"state\":\"draft\"%'
                            THEN NULL ELSE prs END
             WHERE id = ?1",
            params![session_id, json, status, put_away_at],
        )
    }

    /// Saves a change to the worktree's record (the branch its folder is on,
    /// its main repo). Its status stays.
    pub fn update_worktree(&self, session_id: &str, worktree: &Worktree) -> Result<(), String> {
        let json = serde_json::to_string(worktree).map_err(|e| e.to_string())?;
        self.exec(
            "UPDATE sessions SET wt = ?2 WHERE id = ?1 AND wt IS NOT NULL",
            params![session_id, json],
        )
    }

    /// When the worktree's work was seen to have landed; None when it has
    /// work that hasn't (again).
    pub fn set_merged_at(&self, session_id: &str, at: Option<i64>) -> Result<(), String> {
        self.exec(
            "UPDATE sessions SET wt_merged_at = ?2 WHERE id = ?1",
            params![session_id, at],
        )
    }

    /// Moves a chat's last message to another time.
    #[cfg(test)]
    pub fn set_last_used(&self, session_id: &str, at: i64) -> Result<(), String> {
        self.exec("UPDATE sessions SET last_used_at = ?2 WHERE id = ?1", params![session_id, at])
    }

    /// The chat no longer has a worktree, and will be asked again at its next edit.
    /// Its pull requests stay, so a finished chat keeps its mark (purple once
    /// merged).
    pub fn clear_worktree(&self, session_id: &str) -> Result<(), String> {
        self.exec(
            "UPDATE sessions SET wt = NULL, wt_status = NULL, wt_put_away_at = NULL,
                 wt_merged_at = NULL, worktree_choice = NULL WHERE id = ?1",
            params![session_id],
        )
    }

    /// Adds a pull request to the chat's list, or replaces the one with the
    /// same link. Returns the list afterwards and whether it changed.
    ///
    /// A repo that is renamed or handed over changes every link, so one with
    /// the same number from the same branch is the same pull request too: it
    /// is replaced, not listed a second time. A second entry left by an older
    /// build is dropped here as well: it would stay "open" for good, since
    /// asking about its old link answers with the new one.
    ///
    /// The only way the list is written, and it reads and writes under one
    /// lock, so two updates at once (a refresh and a new pull request) can't
    /// undo each other.
    pub fn upsert_pr(&self, session_id: &str, pr: &PrInfo) -> Result<(Vec<PrInfo>, bool), String> {
        let conn = self.conn.lock().unwrap();
        let saved: Option<Option<String>> = conn
            .query_row("SELECT prs FROM sessions WHERE id = ?1", [session_id], |row| row.get(0))
            .optional()
            .map_err(err)?;
        let Some(saved) = saved else {
            return Ok((Vec::new(), false)); // the chat is gone
        };
        let mut prs: Vec<PrInfo> = saved.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let same_one = |p: &PrInfo| p.url == pr.url || (p.number == pr.number && !pr.branch.is_empty() && p.branch == pr.branch);
        let before = prs.clone();
        match prs.iter().position(same_one) {
            Some(first) => {
                prs[first] = pr.clone();
                let mut at = 0;
                prs.retain(|p| {
                    at += 1;
                    at - 1 == first || !same_one(p)
                });
            }
            None => prs.push(pr.clone()),
        }
        if prs == before {
            return Ok((prs, false));
        }
        let json = serde_json::to_string(&prs).map_err(|e| e.to_string())?;
        conn.execute("UPDATE sessions SET prs = ?2 WHERE id = ?1", params![session_id, json])
            .map_err(err)?;
        Ok((prs, true))
    }

    /// Pins a chat to the sidebar's pinned section, or unpins it. A chat
    /// already pinned keeps its place.
    pub fn set_chat_pinned(&self, session_id: &str, pinned: bool) -> Result<(), String> {
        if pinned {
            self.exec(
                "UPDATE sessions SET pinned_at = COALESCE(pinned_at, ?2) WHERE id = ?1",
                params![session_id, now_ms()],
            )
        } else {
            self.exec("UPDATE sessions SET pinned_at = NULL WHERE id = ?1", params![session_id])
        }
    }

    /// Moves a chat to the trash (`Some(now)`) or back out (`None`).
    pub fn set_trashed(&self, session_id: &str, at: Option<i64>) -> Result<(), String> {
        self.exec(
            "UPDATE sessions SET trashed_at = ?2 WHERE id = ?1",
            params![session_id, at],
        )
    }

    fn exec(&self, sql: &str, params: impl rusqlite::Params) -> Result<(), String> {
        self.conn
            .lock()
            .unwrap()
            .execute(sql, params)
            .map(|_| ())
            .map_err(err)
    }

    pub fn set_agent_session_id(&self, session_id: &str, agent_session_id: &str) -> Result<(), String> {
        self.update("agent_session_id", session_id, agent_session_id)
    }

    /// Forgets the agent's session, so the next start is a fresh one: the
    /// chat moved to another agent.
    pub fn clear_agent_session_id(&self, session_id: &str) -> Result<(), String> {
        self.conn
            .lock()
            .unwrap()
            .execute("UPDATE sessions SET agent_session_id = NULL WHERE id = ?1", [session_id])
            .map(|_| ())
            .map_err(err)
    }

    /// Marks a side chat that became a chat (true), or that its agent has
    /// started as one since (false). See `retell`.
    pub fn set_retell(&self, session_id: &str, retell: bool) -> Result<(), String> {
        self.conn
            .lock()
            .unwrap()
            .execute("UPDATE sessions SET retell = ?2 WHERE id = ?1", params![session_id, retell.then_some(1)])
            .map(|_| ())
            .map_err(err)
    }

    /// Whether the chat was a side chat whose agent hasn't started as a main
    /// chat's yet, so it still has a main chat's instructions to hear.
    pub fn retell(&self, session_id: &str) -> bool {
        self.conn
            .lock()
            .unwrap()
            .query_row("SELECT retell FROM sessions WHERE id = ?1", [session_id], |r| r.get::<_, Option<i64>>(0))
            .optional()
            .ok()
            .flatten()
            .flatten()
            .is_some_and(|v| v != 0)
    }

    pub fn set_mode(&self, session_id: &str, mode: &str) -> Result<(), String> {
        self.update("mode", session_id, mode)
    }

    pub fn set_model(&self, session_id: &str, model: &str) -> Result<(), String> {
        self.update("model", session_id, model)
    }

    pub fn set_effort(&self, session_id: &str, effort: &str) -> Result<(), String> {
        self.update("effort", session_id, effort)
    }

    /// `column` is always one of the fixed names above, never user input.
    fn update(&self, column: &str, session_id: &str, value: &str) -> Result<(), String> {
        self.conn
            .lock()
            .unwrap()
            .execute(
                &format!("UPDATE sessions SET {column} = ?2 WHERE id = ?1"),
                params![session_id, value],
            )
            .map(|_| ())
            .map_err(err)
    }

    /// The chats whose history names `text` anywhere, as it is written in an
    /// event's JSON. Reads every event, so only for things done now and then
    /// (a project doc renamed).
    pub fn sessions_naming(&self, text: &str) -> Result<Vec<String>, String> {
        let quoted = serde_json::to_string(text).map_err(|e| e.to_string())?;
        let inner = &quoted[1..quoted.len() - 1];
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT DISTINCT session_id FROM events WHERE instr(payload, ?1) > 0")
            .map_err(err)?;
        let ids = stmt.query_map(params![inner], |row| row.get::<_, String>(0)).map_err(err)?;
        ids.collect::<Result<Vec<_>, _>>().map_err(err)
    }

    /// Adds one event to a chat's history. A chat that doesn't exist (deleted
    /// while its process was still talking) is skipped quietly.
    pub fn append_event(&self, session_id: &str, event: &AgentEvent) -> Result<(), String> {
        let payload = serde_json::to_string(event).map_err(|e| e.to_string())?;
        let conn = self.conn.lock().unwrap();
        let saved = conn
            .execute(
                "INSERT INTO events (session_id, payload, created_at)
                 SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM sessions WHERE id = ?1)",
                params![session_id, payload, now_ms()],
            )
            .map_err(err)?
            == 1;
        if !saved {
            return Ok(());
        }
        let event_id = conn.last_insert_rowid();
        self.own.lock().unwrap().entry(session_id.to_string()).or_default().push(event_id);
        // What was said goes in the search index too (see `build_chat_index`).
        let said = match event {
            AgentEvent::UserMessage { text, .. } => Some(("user", text)),
            AgentEvent::AssistantBlock { block: Block::Text { text }, parent_tool_id: None, .. } => {
                Some(("agent", text))
            }
            _ => None,
        };
        if let Some((role, text)) = said {
            conn.execute(
                "INSERT INTO chat_text (body, session_id, event_id, role) VALUES (?1, ?2, ?3, ?4)",
                params![text, session_id, event_id, role],
            )
            .map_err(err)?;
        }
        // A message taken back leaves the index, as it leaves the chat.
        if let AgentEvent::MessageWithdrawn { id, ok: true } = event {
            conn.execute(
                "DELETE FROM chat_text WHERE session_id = ?1 AND role = 'user' AND event_id IN (
                     SELECT id FROM events WHERE session_id = ?1
                       AND json_extract(payload, '$.kind') = 'user_message'
                       AND json_extract(payload, '$.id') = ?2)",
                params![session_id, id],
            )
            .map_err(err)?;
        }
        Ok(())
    }

    /// The one chat in a project whose ID starts with `id`, the trash and the
    /// asking chat (`asking`) left out. Agents are shown the first 8
    /// characters of an ID, so a start is enough.
    pub fn find_chat(&self, project_path: &str, id: &str, asking: &str) -> Result<SessionRow, String> {
        let id = id.trim();
        if id.is_empty() {
            return Err("Give the chat's id.".into());
        }
        let conn = self.conn.lock().unwrap();
        let mut found: Vec<SessionRow> = conn
            .prepare(&format!(
                "SELECT {SESSION_COLUMNS} FROM sessions s JOIN projects p ON p.id = s.project_id
                 WHERE p.path = ?1 AND s.trashed_at IS NULL AND substr(s.id, 1, length(?2)) = ?2"
            ))
            .map_err(err)?
            .query_map(params![project_path, id], session_from)
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        // A whole ID names its chat, this one included.
        if let Some(at) = found.iter().position(|s| s.id == id) {
            return Ok(found.remove(at));
        }
        // This chat itself, when the start of its ID matches nothing else: an
        // agent that took the chat over rereads it (see `handoff_note`).
        if found.len() == 1 && found[0].id == asking {
            return Ok(found.remove(0));
        }
        found.retain(|s| s.id != asking);
        match found.len() {
            0 => Err("No chat with that id in this project.".into()),
            1 => Ok(found.remove(0)),
            _ => Err("More than one chat's id starts with that. Give more of the id.".into()),
        }
    }

    /// A project's latest chats, newest first, the trash and the asking chat
    /// left out.
    pub fn recent_chats(&self, project_path: &str, asking: &str, limit: usize) -> Result<Vec<SessionRow>, String> {
        let conn = self.conn.lock().unwrap();
        let rows = conn
            .prepare(&format!(
                "SELECT {SESSION_COLUMNS} FROM sessions s JOIN projects p ON p.id = s.project_id
                 WHERE p.path = ?1 AND s.trashed_at IS NULL AND s.id <> ?2
                 ORDER BY s.last_used_at DESC LIMIT ?3"
            ))
            .map_err(err)?
            .query_map(params![project_path, asking, limit as i64], session_from)
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err);
        rows
    }

    /// How many messages the user sent in a chat, not counting ones taken back.
    pub fn turn_count(&self, session_id: &str) -> Result<usize, String> {
        turns_upto(&self.conn.lock().unwrap(), session_id, None).map_err(err)
    }

    /// The project's chats that match the words, best first, and how many
    /// more matched than are handed back. The trash and the asking chat are
    /// left out.
    ///
    /// A chat ranks by how many of the words it holds, with a word in its
    /// title counting three times: that is what tells the chat about a thing
    /// from a long chat that happens to mention each word often. Chats that
    /// tie are ordered by their three best-matching messages, then by which
    /// was used last.
    pub fn search_chats(
        &self,
        project_path: &str,
        asking: &str,
        words: &[String],
    ) -> Result<(Vec<ChatHit>, usize), String> {
        if words.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let conn = self.conn.lock().unwrap();

        #[derive(Default)]
        struct Found {
            /// How many of the words it holds, a title word counted three times.
            weight: usize,
            /// Its matching messages' ranks (bm25: negative, lower is better).
            ranks: Vec<f64>,
            /// The best matching message: its rank, event and snippet.
            best: Option<(f64, i64, String)>,
        }
        let mut found: std::collections::HashMap<String, Found> = std::collections::HashMap::new();

        // Which chats hold each word, and whether in the title.
        let mut holders = conn
            .prepare(
                "SELECT chat_text.session_id, max(chat_text.role = 'title') FROM chat_text
                 JOIN sessions s ON s.id = chat_text.session_id
                 JOIN projects p ON p.id = s.project_id
                 WHERE chat_text MATCH ?1 AND p.path = ?2 AND s.trashed_at IS NULL AND s.id <> ?3
                 GROUP BY chat_text.session_id",
            )
            .map_err(err)?;
        for word in words {
            let rows: Vec<(String, bool)> = holders
                .query_map(params![format!("\"{word}\""), project_path, asking], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(err)?
                .collect::<Result<_, _>>()
                .map_err(err)?;
            for (id, in_title) in rows {
                found.entry(id).or_default().weight += if in_title { 3 } else { 1 };
            }
        }

        // The messages that match, for the order among equals and the snippet.
        let any: Vec<(String, i64, f64, String)> = conn
            .prepare(
                "SELECT chat_text.session_id, chat_text.event_id, bm25(chat_text),
                        snippet(chat_text, 0, '', '', '…', 16)
                 FROM chat_text
                 JOIN sessions s ON s.id = chat_text.session_id
                 JOIN projects p ON p.id = s.project_id
                 WHERE chat_text MATCH ?1 AND chat_text.role <> 'title'
                   AND p.path = ?2 AND s.trashed_at IS NULL AND s.id <> ?3
                 ORDER BY bm25(chat_text) LIMIT 500",
            )
            .map_err(err)?
            .query_map(params![match_text(words, " OR "), project_path, asking], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        for (id, event_id, rank, snippet) in any {
            let chat = found.entry(id).or_default();
            // Best first, so the first three are the three best.
            if chat.ranks.len() < 3 {
                chat.ranks.push(rank);
            }
            if chat.best.is_none() {
                chat.best = Some((rank, event_id, snippet));
            }
        }

        let mut hits: Vec<(String, Found, SessionRow)> = Vec::new();
        for (id, chat) in found {
            let row = conn
                .query_row(
                    &format!(
                        "SELECT {SESSION_COLUMNS} FROM sessions s JOIN projects p ON p.id = s.project_id
                         WHERE s.id = ?1"
                    ),
                    [&id],
                    session_from,
                )
                .map_err(err)?;
            hits.push((id, chat, row));
        }
        let score = |chat: &Found| -> f64 { chat.ranks.iter().map(|rank| -rank).sum() };
        hits.sort_by(|(_, a, a_row), (_, b, b_row)| {
            b.weight
                .cmp(&a.weight)
                .then(score(b).partial_cmp(&score(a)).unwrap_or(std::cmp::Ordering::Equal))
                .then(b_row.last_used_at.cmp(&a_row.last_used_at))
        });
        let more = hits.len().saturating_sub(SEARCH_CHATS);
        hits.truncate(SEARCH_CHATS);
        let mut out = Vec::new();
        for (id, chat, session) in hits {
            let turns = turns_upto(&conn, &id, None).map_err(err)?;
            let (snippet, snippet_turn) = match chat.best {
                Some((_, event_id, snippet)) => (snippet, turns_upto(&conn, &id, Some(event_id)).map_err(err)?),
                None => (String::new(), 0),
            };
            out.push(ChatHit { session, turns, snippet, snippet_turn });
        }
        Ok((out, more))
    }

    /// The places in one chat that match any of the words: the ten best,
    /// newest first.
    pub fn search_in_chat(&self, session_id: &str, words: &[String]) -> Result<Vec<TurnHit>, String> {
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.conn.lock().unwrap();
        let mut rows: Vec<(String, i64, String)> = conn
            .prepare(
                "SELECT role, event_id, snippet(chat_text, 0, '', '', '…', 24) FROM chat_text
                 WHERE chat_text MATCH ?1 AND session_id = ?2 AND role <> 'title'
                 ORDER BY bm25(chat_text) LIMIT 10",
            )
            .map_err(err)?
            .query_map(params![match_text(words, " OR "), session_id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        rows.sort_by(|a, b| b.1.cmp(&a.1));
        let mut out = Vec::new();
        for (role, event_id, snippet) in rows {
            let turn = turns_upto(&conn, session_id, Some(event_id)).map_err(err)?;
            out.push(TurnHit { turn, role, snippet });
        }
        Ok(out)
    }

    /// A chat's history in order. Entries this version can't read are skipped,
    /// so an older or newer build's data never breaks loading.
    pub fn events(&self, session_id: &str) -> Result<Vec<AgentEvent>, String> {
        Ok(self.events_stamped(session_id)?.0)
    }

    /// A chat's history in order, with its stamp: the ID of the last event
    /// in it, 0 when it has none. Whoever keeps the history in memory gives
    /// the stamp back later to ask what came after (`added_elsewhere`).
    pub fn events_stamped(&self, session_id: &str) -> Result<(Vec<AgentEvent>, i64), String> {
        let conn = self.conn.lock().unwrap();
        let rows = events_after(&conn, session_id, 0)?;
        let stamp = rows.last().map_or(0, |(id, _)| *id);
        Ok((rows.iter().filter_map(|(_, payload)| serde_json::from_str(payload).ok()).collect(), stamp))
    }

    /// What another process added to a chat's history after `stamp`, in
    /// order, and the chat's stamp now. The events this process added are
    /// left out: whoever asks took those in as they happened. The app asks
    /// this to show what a chat did in the terminal. Ask with the stamp last
    /// given, never an older one: what came before it is forgotten here.
    pub fn added_elsewhere(&self, session_id: &str, stamp: i64) -> Result<(Vec<AgentEvent>, i64), String> {
        let conn = self.conn.lock().unwrap();
        let rows = events_after(&conn, session_id, stamp)?;
        let mut own = self.own.lock().unwrap();
        let mine = own.entry(session_id.to_string()).or_default();
        mine.retain(|id| *id > stamp);
        let added = rows.iter().filter(|(id, _)| !mine.contains(id)).filter_map(|(_, payload)| serde_json::from_str(payload).ok()).collect();
        Ok((added, rows.last().map_or(stamp, |(id, _)| *id)))
    }

    /// A chat's last `limit` saved events, oldest first: when each was saved
    /// (ms since 1970) and the event as saved. For a bug report.
    pub fn recent_events(&self, session_id: &str, limit: usize) -> Result<Vec<(i64, String)>, String> {
        let conn = self.conn.lock().unwrap();
        let mut rows: Vec<(i64, String)> = conn
            .prepare("SELECT created_at, payload FROM events WHERE session_id = ?1 ORDER BY id DESC LIMIT ?2")
            .map_err(err)?
            .query_map(params![session_id, limit as i64], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err)?;
        rows.reverse();
        Ok(rows)
    }

    /// The ID of every chat, the trash included.
    pub fn session_ids(&self) -> Result<std::collections::HashSet<String>, String> {
        let conn = self.conn.lock().unwrap();
        let ids = conn
            .prepare("SELECT id FROM sessions")
            .map_err(err)?
            .query_map([], |row| row.get(0))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err);
        ids
    }

    /// Removes a chat and its history. A project left with no chats goes too.
    pub fn delete_session(&self, session_id: &str) -> Result<(), String> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction().map_err(err)?;
        tx.execute("DELETE FROM sessions WHERE id = ?1", [session_id])
            .map_err(err)?;
        tx.execute("DELETE FROM chat_text WHERE session_id = ?1", [session_id])
            .map_err(err)?;
        tx.execute(
            "DELETE FROM projects WHERE id NOT IN (SELECT project_id FROM sessions)",
            [],
        )
        .map_err(err)?;
        tx.commit().map_err(err)
    }

    /// Gives a chat a new title. An empty name is refused.
    pub fn rename_session(&self, session_id: &str, title: &str) -> Result<(), String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("A chat needs a name".into());
        }
        let conn = self.conn.lock().unwrap();
        let changed = conn
            .execute(
                "UPDATE sessions SET title = ?2, title_source = 'user' WHERE id = ?1",
                params![session_id, title],
            )
            .map_err(err)?;
        if changed > 0 {
            index_title(&conn, session_id, title).map_err(err)?;
        }
        Ok(())
    }

    /// The sites a project's browser lets the agent use, besides localhost,
    /// oldest first. `project`: its main folder.
    pub fn browser_sites(&self, project: &str) -> Result<Vec<String>, String> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT site FROM browser_sites WHERE project = ?1 ORDER BY added_at, site")
            .map_err(err)?;
        let rows = stmt
            .query_map([project], |row| row.get(0))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err);
        rows
    }

    /// Adds a site to a project's list; one already there stays as it was.
    pub fn add_browser_site(&self, project: &str, site: &str) -> Result<(), String> {
        self.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT OR IGNORE INTO browser_sites (project, site, added_at) VALUES (?1, ?2, ?3)",
                params![project, site, now_ms()],
            )
            .map(|_| ())
            .map_err(err)
    }

    pub fn remove_browser_site(&self, project: &str, site: &str) -> Result<(), String> {
        self.conn
            .lock()
            .unwrap()
            .execute("DELETE FROM browser_sites WHERE project = ?1 AND site = ?2", params![project, site])
            .map(|_| ())
            .map_err(err)
    }

    /// A project's docs pinned to the sidebar, by file name in
    /// its docs folder, in the order pinned. `project`: its main folder.
    pub fn pinned_docs(&self, project: &str) -> Result<Vec<String>, String> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT name FROM pinned_docs WHERE project = ?1 ORDER BY pinned_at, name")
            .map_err(err)?;
        let rows = stmt
            .query_map([project], |row| row.get(0))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err);
        rows
    }

    /// Every project's pinned docs as (project, file name), in the order pinned.
    pub fn all_pinned_docs(&self) -> Result<Vec<(String, String)>, String> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn
            .prepare("SELECT project, name FROM pinned_docs ORDER BY pinned_at, project, name")
            .map_err(err)?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(err)?
            .collect::<Result<_, _>>()
            .map_err(err);
        rows
    }

    /// Pins a doc; one already pinned keeps its place.
    pub fn pin_doc(&self, project: &str, name: &str) -> Result<(), String> {
        self.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT OR IGNORE INTO pinned_docs (project, name, pinned_at) VALUES (?1, ?2, ?3)",
                params![project, name, now_ms()],
            )
            .map(|_| ())
            .map_err(err)
    }

    pub fn unpin_doc(&self, project: &str, name: &str) -> Result<(), String> {
        self.conn
            .lock()
            .unwrap()
            .execute("DELETE FROM pinned_docs WHERE project = ?1 AND name = ?2", params![project, name])
            .map(|_| ())
            .map_err(err)
    }

    /// A pinned doc was renamed: its pin follows, in its place. Nothing
    /// changes for a doc that isn't pinned.
    pub fn rename_pinned_doc(&self, project: &str, from: &str, to: &str) -> Result<(), String> {
        self.conn
            .lock()
            .unwrap()
            .execute(
                "UPDATE OR REPLACE pinned_docs SET name = ?3 WHERE project = ?1 AND name = ?2",
                params![project, from, to],
            )
            .map(|_| ())
            .map_err(err)
    }

    pub fn setting(&self, key: &str) -> Option<String> {
        self.conn
            .lock()
            .unwrap()
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), String> {
        self.conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = ?2",
                params![key, value],
            )
            .map(|_| ())
            .map_err(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> AgentEvent {
        AgentEvent::UserMessage { text: text.into(), id: None, images: vec![] }
    }

    #[test]
    fn a_title_names_dropped_files_without_their_paths() {
        assert_eq!(title_from("look at [a b.pdf](</Users/me/a b.pdf>) and [c/](</x/c>) now"), "look at [a b.pdf] and [c/] now");
        assert_eq!(title_from("a [link](<half"), "a [link](<half");
    }

    #[test]
    fn first_message_creates_project_and_titled_chat() {
        let store = Store::in_memory();
        store
            .touch_session("s1", "/work/app", "\n  Fix the login bug\nmore detail", "plan", "opus")
            .unwrap();
        let sidebar = store.sidebar().unwrap();
        assert_eq!(sidebar.len(), 1);
        assert_eq!(sidebar[0].path, "/work/app");
        let chat = &sidebar[0].sessions[0];
        assert_eq!(chat.title, "Fix the login bug");
        assert_eq!((chat.mode.as_str(), chat.model.as_str()), ("plan", "opus"));
        assert_eq!(chat.agent_session_id, None);
    }

    #[test]
    fn later_messages_keep_the_title_and_update_mode_and_model() {
        let store = Store::in_memory();
        store.touch_session("s1", "/work/app", "First", "default", "default").unwrap();
        store.touch_session("s1", "/work/app", "Second", "acceptEdits", "haiku").unwrap();
        let chat = store.session("s1").unwrap().unwrap();
        assert_eq!(chat.title, "First");
        assert_eq!((chat.mode.as_str(), chat.model.as_str()), ("acceptEdits", "haiku"));
        assert_eq!(store.sidebar().unwrap()[0].sessions.len(), 1);
    }

    #[test]
    fn long_titles_are_cut() {
        let store = Store::in_memory();
        store.touch_session("s1", "/p", &"x".repeat(200), "default", "default").unwrap();
        let title = store.session("s1").unwrap().unwrap().title;
        assert_eq!(title.chars().count(), TITLE_CHARS + 1);
        assert!(title.ends_with('…'));
    }

    #[test]
    fn chats_group_by_folder_and_resume_id_is_kept() {
        let store = Store::in_memory();
        store.touch_session("a", "/one", "A", "default", "default").unwrap();
        store.touch_session("b", "/two", "B", "default", "default").unwrap();
        store.touch_session("c", "/one", "C", "default", "default").unwrap();
        store.set_agent_session_id("a", "agent-1").unwrap();
        let sidebar = store.sidebar().unwrap();
        assert_eq!(sidebar.len(), 2);
        let one = sidebar.iter().find(|p| p.path == "/one").unwrap();
        assert_eq!(one.sessions.len(), 2);
        assert_eq!(
            store.session("a").unwrap().unwrap().agent_session_id.as_deref(),
            Some("agent-1")
        );
        store.clear_agent_session_id("a").unwrap();
        assert_eq!(store.session("a").unwrap().unwrap().agent_session_id, None);
        assert_eq!(store.session("nope").unwrap(), None);
    }

    #[test]
    fn what_another_process_added_to_a_chat_is_told_from_this_ones_own() {
        // Two stores on one file stand in for the app and the terminal.
        let dir = std::env::temp_dir().join(format!("tilde-store-{}", uuid::Uuid::new_v4()));
        let app = Store::open(&dir).unwrap();
        let terminal = Store::open(&dir).unwrap();
        app.touch_session("s1", "/p", "hi", "default", "default").unwrap();
        app.append_event("s1", &user("one")).unwrap();
        let (events, stamp) = app.events_stamped("s1").unwrap();
        assert_eq!(events, [user("one")]);
        assert!(stamp > 0);
        assert_eq!(app.added_elsewhere("s1", stamp).unwrap(), (vec![], stamp));

        // The terminal's turn, with an event of the app's own in the middle
        // (a pull request it checked, say), which the window saw as it came.
        terminal.append_event("s1", &user("two")).unwrap();
        app.append_event("s1", &user("three")).unwrap();
        terminal.append_event("s1", &user("four")).unwrap();
        let (added, later) = app.added_elsewhere("s1", stamp).unwrap();
        assert_eq!(added, [user("two"), user("four")]);
        assert!(later > stamp);
        // Asked twice with one stamp, the answer is the same.
        assert_eq!(app.added_elsewhere("s1", stamp).unwrap(), (added, later));
        assert_eq!(app.added_elsewhere("s1", later).unwrap(), (vec![], later));

        // The app's own events move the stamp and are never handed back.
        app.append_event("s1", &user("five")).unwrap();
        let (added, last) = app.added_elsewhere("s1", later).unwrap();
        assert!(added.is_empty() && last > later);

        assert_eq!(app.events_stamped("no such chat").unwrap(), (vec![], 0));
        drop((app, terminal));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn events_come_back_in_order_and_unreadable_ones_are_skipped() {
        let store = Store::in_memory();
        store.touch_session("s1", "/p", "hi", "default", "default").unwrap();
        store.append_event("s1", &user("one")).unwrap();
        store
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO events (session_id, payload, created_at) VALUES ('s1', '{\"kind\":\"from_the_future\"}', 0)",
                [],
            )
            .unwrap();
        store.append_event("s1", &user("two")).unwrap();
        assert_eq!(store.events("s1").unwrap(), vec![user("one"), user("two")]);
        // An event for a chat that isn't saved is dropped, not an error.
        store.append_event("ghost", &user("lost")).unwrap();
        assert!(store.events("ghost").unwrap().is_empty());
    }

    #[test]
    fn chats_naming_a_path_are_found_by_its_text() {
        let store = Store::in_memory();
        for id in ["a", "b", "c"] {
            store.touch_session(id, "/p", id, "default", "default").unwrap();
        }
        store.append_event("a", &user("see /docs/plan_v1.md")).unwrap();
        store.append_event("a", &user("and again /docs/plan_v1.md")).unwrap();
        store.append_event("b", &user("a \"quoted\" /docs/plan_v1.md")).unwrap();
        store.append_event("c", &user("only /docs/planXv1.md")).unwrap();
        let mut found = store.sessions_naming("/docs/plan_v1.md").unwrap();
        found.sort();
        assert_eq!(found, vec!["a", "b"]);
        // As written in JSON: a quote in the path is matched escaped.
        assert_eq!(store.sessions_naming("\"quoted\"").unwrap(), vec!["b"]);
    }

    #[test]
    fn deleting_the_last_chat_removes_its_project_and_history() {
        let store = Store::in_memory();
        store.touch_session("a", "/one", "A", "default", "default").unwrap();
        store.touch_session("b", "/one", "B", "default", "default").unwrap();
        store.append_event("a", &user("x")).unwrap();
        store.delete_session("a").unwrap();
        assert!(store.events("a").unwrap().is_empty());
        assert_eq!(store.sidebar().unwrap()[0].sessions.len(), 1);
        store.delete_session("b").unwrap();
        assert!(store.sidebar().unwrap().is_empty());
    }

    #[test]
    fn a_written_title_replaces_the_cut_one_but_never_a_rename() {
        let store = Store::in_memory();
        assert!(store.touch_session("a", "/p", "fix the thing please", "default", "default").unwrap());
        assert!(store.needs_title("a").unwrap());
        assert!(!store.touch_session("a", "/p", "again", "default", "default").unwrap());
        assert!(store.set_generated_title("a", " Fix the thing ").unwrap());
        assert!(!store.needs_title("a").unwrap());
        assert_eq!(store.session("a").unwrap().unwrap().title, "Fix the thing");
        // Only once: a second written title doesn't replace the first.
        assert!(!store.set_generated_title("a", "Other").unwrap());

        store.touch_session("b", "/p", "hello", "default", "default").unwrap();
        assert!(store.needs_title("b").unwrap());
        store.rename_session("b", "Mine").unwrap();
        assert!(!store.needs_title("b").unwrap());
        assert!(!store.set_generated_title("b", "Written").unwrap());
        assert_eq!(store.session("b").unwrap().unwrap().title, "Mine");
        assert!(!store.set_generated_title("b", "  ").unwrap());
    }

    #[test]
    fn an_older_store_gains_the_new_columns() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE projects (id TEXT PRIMARY KEY, path TEXT NOT NULL UNIQUE,
                 created_at INTEGER NOT NULL, last_used_at INTEGER NOT NULL);
             CREATE TABLE sessions (id TEXT PRIMARY KEY, project_id TEXT NOT NULL,
                 agent TEXT NOT NULL DEFAULT 'claude-code', agent_session_id TEXT,
                 title TEXT NOT NULL, mode TEXT NOT NULL DEFAULT 'default',
                 model TEXT NOT NULL DEFAULT 'default', created_at INTEGER NOT NULL,
                 last_used_at INTEGER NOT NULL);
             INSERT INTO projects VALUES ('p', '/old', 0, 0);
             INSERT INTO sessions (id, project_id, title, created_at, last_used_at)
                 VALUES ('s', 'p', 'Old chat', 0, 0);",
        )
        .unwrap();
        let store = Store::with(conn).unwrap();
        assert!(store.set_generated_title("s", "New name").unwrap());
        assert_eq!(store.session("s").unwrap().unwrap().title, "New name");
    }

    fn worktree() -> Worktree {
        Worktree {
            repo_root: "/one".into(),
            subpath: "web".into(),
            path: "/wts/one-abc".into(),
            branch: "tilde/x-abc".into(),
            base_commit: "c1".into(),
            base_branch: Some("main".into()),
            seen: Vec::new(),
        }
    }

    #[test]
    fn a_worktree_is_saved_shown_and_cleared() {
        let store = Store::in_memory();
        store.touch_session("a", "/one/web", "A", "default", "default").unwrap();
        store.set_start("a", Some("main"), "c1").unwrap();
        store.set_choice("a", Some("worktree")).unwrap();
        store.set_worktree("a", &worktree(), "live").unwrap();
        let row = store.session("a").unwrap().unwrap();
        assert_eq!(row.work_path.as_deref().map(std::path::Path::new), Some(std::path::Path::new("/wts/one-abc/web")));
        assert_eq!(row.branch.as_deref(), Some("tilde/x-abc"));
        assert_eq!(row.project_path, "/one/web");

        let open = pr(4, "open");
        let pr = open.clone();
        store.upsert_pr("a", &pr).unwrap();
        store.set_worktree("a", &worktree(), "put_away").unwrap();
        let git = store.chat_git("a").unwrap().unwrap();
        assert_eq!(git.status.as_deref(), Some("put_away"));
        assert!(git.put_away_at.is_some());
        assert_eq!(git.prs, vec![pr.clone()]);
        assert_eq!(git.worktree, Some(worktree()));
        assert_eq!((git.start_branch.as_deref(), git.start_commit.as_deref()), (Some("main"), Some("c1")));
        assert_eq!(store.sweep_list().unwrap().len(), 1);

        // The folder moved to another branch: only that changes.
        let moved = Worktree { branch: "part-2".into(), ..worktree() };
        store.update_worktree("a", &moved).unwrap();
        let git = store.chat_git("a").unwrap().unwrap();
        assert_eq!((git.worktree, git.status.as_deref()), (Some(moved), Some("put_away")));
        assert_eq!(git.prs, vec![pr.clone()]);

        store.clear_worktree("a").unwrap();
        let git = store.chat_git("a").unwrap().unwrap();
        assert_eq!((git.choice, git.status, git.worktree), (None, None, None));
        assert!(store.session("a").unwrap().unwrap().work_path.is_none());
        // Still swept while its pull request is open, to keep the mark fresh.
        assert_eq!(store.sweep_list().unwrap().len(), 1);
        // The pull requests outlive the worktree, so the sidebar keeps its mark.
        assert_eq!(store.session("a").unwrap().unwrap().prs, vec![pr.clone()]);
        // A new worktree keeps unfinished ones...
        store.set_worktree("a", &worktree(), "live").unwrap();
        assert_eq!(store.chat_git("a").unwrap().unwrap().prs, vec![pr]);
        // ...and starts a fresh list once they are all finished.
        store.upsert_pr("a", &PrInfo { state: "merged".into(), ..open }).unwrap();
        store.clear_worktree("a").unwrap();
        assert!(store.sweep_list().unwrap().is_empty());
        store.set_worktree("a", &worktree(), "live").unwrap();
        assert_eq!(store.chat_git("a").unwrap().unwrap().prs, vec![]);
        store.update_worktree("missing", &worktree()).unwrap();
    }

    fn pr(number: i64, state: &str) -> PrInfo {
        PrInfo {
            number,
            state: state.into(),
            url: format!("https://github.com/o/r/pull/{number}"),
            head: "h".into(),
            branch: format!("b{number}"),
        }
    }

    #[test]
    fn pull_requests_are_added_and_replaced_by_link() {
        let store = Store::in_memory();
        store.touch_session("a", "/one", "A", "default", "default").unwrap();
        assert_eq!(store.upsert_pr("a", &pr(1, "open")).unwrap(), (vec![pr(1, "open")], true));
        assert_eq!(store.upsert_pr("a", &pr(2, "draft")).unwrap().0.len(), 2);
        // The same again changes nothing; a new state replaces in place.
        assert!(!store.upsert_pr("a", &pr(1, "open")).unwrap().1);
        let (prs, changed) = store.upsert_pr("a", &pr(1, "merged")).unwrap();
        assert!(changed);
        assert_eq!(prs, vec![pr(1, "merged"), pr(2, "draft")]);
        assert_eq!(store.session("a").unwrap().unwrap().prs, prs);
        // A chat that is gone takes nothing.
        assert_eq!(store.upsert_pr("gone", &pr(1, "open")).unwrap(), (vec![], false));
    }

    #[test]
    fn a_pull_request_whose_link_changed_is_still_one_entry() {
        let store = Store::in_memory();
        store.touch_session("a", "/one", "A", "default", "default").unwrap();
        store.upsert_pr("a", &pr(1, "open")).unwrap();
        store.upsert_pr("a", &pr(2, "open")).unwrap();
        // The repo was renamed: the same pull request comes back under a new link.
        let moved = |number: i64, state: &str| PrInfo { url: format!("https://github.com/o/renamed/pull/{number}"), ..pr(number, state) };
        let (prs, changed) = store.upsert_pr("a", &moved(1, "merged")).unwrap();
        assert!(changed);
        assert_eq!(prs, vec![moved(1, "merged"), pr(2, "open")]);

        // Two entries for one pull request, as a build before this left them, become one.
        let twice = serde_json::to_string(&vec![pr(2, "open"), moved(2, "merged")]).unwrap();
        store.exec("UPDATE sessions SET prs = ?2 WHERE id = ?1", params!["a", twice]).unwrap();
        let (prs, changed) = store.upsert_pr("a", &moved(2, "merged")).unwrap();
        assert!(changed);
        assert_eq!(prs, vec![moved(2, "merged")]);

        // The same number from another branch is another pull request (another repo's, say).
        let other = PrInfo { url: "https://github.com/o/other/pull/2".into(), branch: "elsewhere".into(), ..pr(2, "open") };
        assert_eq!(store.upsert_pr("a", &other).unwrap().0, vec![moved(2, "merged"), other]);
    }

    #[test]
    fn an_older_stores_single_pull_request_becomes_the_list() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE projects (id TEXT PRIMARY KEY, path TEXT NOT NULL UNIQUE,
                 created_at INTEGER NOT NULL, last_used_at INTEGER NOT NULL);
             CREATE TABLE sessions (id TEXT PRIMARY KEY, project_id TEXT NOT NULL,
                 agent TEXT NOT NULL DEFAULT 'claude-code', agent_session_id TEXT, title TEXT NOT NULL,
                 mode TEXT NOT NULL DEFAULT 'default', model TEXT NOT NULL DEFAULT 'default',
                 created_at INTEGER NOT NULL, last_used_at INTEGER NOT NULL, pr TEXT);
             INSERT INTO projects VALUES ('p', '/old', 0, 0);
             INSERT INTO sessions (id, project_id, title, created_at, last_used_at, pr) VALUES
                 ('with', 'p', 'A', 0, 0, '{\"number\":1,\"state\":\"merged\",\"url\":\"u\",\"head\":\"h\"}'),
                 ('without', 'p', 'B', 0, 0, NULL);",
        )
        .unwrap();
        let store = Store::with(conn).unwrap();
        let old = PrInfo { number: 1, state: "merged".into(), url: "u".into(), head: "h".into(), branch: String::new() };
        assert_eq!(store.session("with").unwrap().unwrap().prs, vec![old]);
        assert_eq!(store.session("without").unwrap().unwrap().prs, vec![]);
    }

    #[test]
    fn trashed_chats_leave_the_sidebar_and_can_come_back() {
        let store = Store::in_memory();
        store.touch_session("a", "/one", "A", "default", "default").unwrap();
        store.touch_session("b", "/two", "B", "default", "default").unwrap();
        store.set_trashed("b", Some(5)).unwrap();
        let sidebar = store.sidebar().unwrap();
        assert_eq!(sidebar.len(), 1, "a project with only trashed chats is hidden");
        assert_eq!(store.trash().unwrap()[0].id, "b");
        assert_eq!(store.sweep_list().unwrap().len(), 1);
        store.set_trashed("b", None).unwrap();
        assert_eq!(store.sidebar().unwrap().len(), 2);
        assert!(store.trash().unwrap().is_empty());
    }

    #[test]
    fn a_side_chat_turned_chat_is_marked_until_its_agent_starts() {
        let store = Store::in_memory();
        store.touch_session("s1", "/work", "hi", "default", "default").unwrap();
        assert!(!store.retell("s1"));
        store.set_retell("s1", true).unwrap();
        assert!(store.retell("s1"));
        store.set_retell("s1", false).unwrap();
        assert!(!store.retell("s1"));
        assert!(!store.retell("nope"));
    }

    #[test]
    fn a_pending_note_is_handed_over_once() {
        let store = Store::in_memory();
        store.touch_session("s1", "/p", "hi", "default", "default").unwrap();
        assert_eq!(store.take_pending_note("s1").unwrap(), None);
        store.add_pending_note("s1", "The folder moved.").unwrap();
        store.add_pending_note("s1", "And again.").unwrap();
        assert_eq!(store.take_pending_note("s1").unwrap().as_deref(), Some("The folder moved.\n\nAnd again."));
        assert_eq!(store.take_pending_note("s1").unwrap(), None);
        assert_eq!(store.take_pending_note("nope").unwrap(), None);
    }

    #[test]
    fn a_projects_saved_terminal_tabs_follow_its_folder() {
        let store = Store::in_memory();
        store.touch_session("s1", "/old/app", "hi", "default", "default").unwrap();
        store.touch_session("s2", "/new/app", "hi", "default", "default").unwrap();
        let tab = |id: &str, project: &str, folder: &str, position: i64| SavedTerminal {
            id: id.into(),
            project: project.into(),
            folder: folder.into(),
            worktree: None,
            label: "app".into(),
            position,
            output: Vec::new(),
            saved_at: 0,
            chat: None,
        };
        store
            .save_terminals(&[
                tab("t1", "/old/app", "/old/app", 0),
                tab("t2", "/old/app", "/old/app/web", 1),
                tab("t3", "/old/app", "/somewhere/else", 2),
                tab("t4", "/new/app", "/new/app", 0),
            ])
            .unwrap();
        assert_eq!(store.relocate_project("/old/app", "/new/app", None).unwrap(), ["s1"]);
        let tabs: Vec<(String, String, String, i64)> =
            store.load_terminals().unwrap().into_iter().map(|t| (t.id, t.project, t.folder, t.position)).collect();
        assert_eq!(
            tabs,
            [
                ("t4".into(), "/new/app".into(), "/new/app".into(), 0),
                ("t1".into(), "/new/app".into(), "/new/app".into(), 1),
                ("t2".into(), "/new/app".into(), "/new/app/web".into(), 2),
                ("t3".into(), "/new/app".into(), "/somewhere/else".into(), 3),
            ]
        );
        // Moved a second time, it remembers both places it has been.
        store.relocate_project("/new/app", "/newer/app", None).unwrap();
        assert_eq!(store.session("s1").unwrap().unwrap().former_paths, ["/old/app", "/new/app"]);
        assert_eq!(swap_root("/old/app/x.md", "/old/app/", "/new/app"), Some("/new/app/x.md".to_string()));
        assert_eq!(swap_root("/old/application/x.md", "/old/app", "/new/app"), None);
    }

    #[test]
    fn a_note_for_every_chat_reaches_each_one_after_what_was_waiting() {
        let store = Store::in_memory();
        store.touch_session("s1", "/p", "hi", "default", "default").unwrap();
        store.touch_session("s2", "/p", "hi", "default", "default").unwrap();
        store.add_pending_note("s1", "The folder moved.").unwrap();
        store.add_pending_note_to_all("Renamed.").unwrap();
        assert_eq!(store.take_pending_note("s1").unwrap().as_deref(), Some("The folder moved.\n\nRenamed."));
        assert_eq!(store.take_pending_note("s2").unwrap().as_deref(), Some("Renamed."));
    }

    #[test]
    fn a_database_keeps_the_file_name_it_was_made_with() {
        let dir = std::env::temp_dir().join(format!("tilde-store-test-{}", uuid::Uuid::new_v4()));
        // A new install.
        Store::open(&dir).unwrap().set_setting("made", "new").unwrap();
        assert!(dir.join("tilde.db").is_file());
        assert!(!dir.join("harness.db").exists());
        let _ = std::fs::remove_dir_all(&dir);

        // One made when the app was called Harness is opened where it is.
        std::fs::create_dir_all(&dir).unwrap();
        {
            let old = Store::with(Connection::open(dir.join("harness.db")).unwrap()).unwrap();
            old.set_setting("made", "old").unwrap();
        }
        assert_eq!(Store::open(&dir).unwrap().setting("made").as_deref(), Some("old"));
        assert!(!dir.join("tilde.db").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn project_bookmarks_round_trip_and_survive_relocation() {
        let store = Store::in_memory();
        store.touch_session("s1", "/old/app", "hi", "default", "default").unwrap();
        assert!(!store.has_project_bookmark("/old/app").unwrap());
        store.set_project_bookmark("/old/app", b"bm-bytes").unwrap();
        assert!(store.has_project_bookmark("/old/app").unwrap());
        assert_eq!(
            store.project_bookmarks().unwrap(),
            vec![("/old/app".to_string(), Some(b"bm-bytes".to_vec()))]
        );
        store.relocate_project("/old/app", "/new/app", None).unwrap();
        assert_eq!(
            store.project_bookmarks().unwrap(),
            vec![("/new/app".to_string(), Some(b"bm-bytes".to_vec()))]
        );
    }

    #[test]
    fn settings_round_trip() {
        let store = Store::in_memory();
        assert_eq!(store.setting("idle_seconds"), None);
        store.set_setting("idle_seconds", "120").unwrap();
        store.set_setting("idle_seconds", "300").unwrap();
        assert_eq!(store.setting("idle_seconds").as_deref(), Some("300"));
    }

    fn said(text: &str) -> AgentEvent {
        AgentEvent::AssistantBlock { message_id: "m".into(), block: Block::Text { text: text.into() }, parent_tool_id: None }
    }

    fn words(query: &str) -> Vec<String> {
        search_words(query)
    }

    fn found(store: &Store, asking: &str, query: &str) -> Vec<String> {
        let (hits, _) = store.search_chats("/p", asking, &words(query)).unwrap();
        hits.into_iter().map(|h| h.session.id).collect()
    }

    #[test]
    fn a_search_is_cut_into_plain_words() {
        assert_eq!(words("Tab-reordering, the TABS & a b!"), ["tab", "reordering", "the", "tabs"]);
        assert!(words(" . ").is_empty());
        assert_eq!(words(&"w1 w2 w3 w4 w5 w6 w7 w8 w9 w10 w11 w12 w13 w14").len(), 12);
    }

    #[test]
    fn chats_are_found_by_what_was_said_and_by_title() {
        let store = Store::in_memory();
        store.touch_session("title", "/p", "Reordering side panel tabs", "default", "default").unwrap();
        store.append_event("title", &user("let people drag them")).unwrap();
        store.touch_session("body", "/p", "Browser work", "default", "default").unwrap();
        store.append_event("body", &user("first message")).unwrap();
        store.append_event("body", &said("ok")).unwrap();
        store.append_event("body", &user("we reordered the tabs in the panel yesterday")).unwrap();
        store.touch_session("some", "/p", "Other things", "default", "default").unwrap();
        store.append_event("some", &said("The tabs are fine.")).unwrap();
        store.touch_session("none", "/p", "Unrelated", "default", "default").unwrap();
        store.append_event("none", &user("nothing here")).unwrap();
        store.touch_session("asking", "/p", "Reorder tabs again", "default", "default").unwrap();
        store.touch_session("gone", "/p", "Reorder tabs, trashed", "default", "default").unwrap();
        store.set_trashed("gone", Some(1)).unwrap();
        store.touch_session("far", "/elsewhere", "Reorder tabs elsewhere", "default", "default").unwrap();

        // A word matches its other forms. A word in the title counts most; a
        // chat with every word comes before one with only some. The asking
        // chat, the trash and other projects stay out.
        assert_eq!(found(&store, "asking", "reorder tabs"), ["title", "body", "some"]);

        let (hits, more) = store.search_chats("/p", "asking", &words("reorder tabs")).unwrap();
        assert_eq!(more, 0);
        assert_eq!((hits[0].turns, hits[0].snippet.as_str(), hits[0].snippet_turn), (1, "", 0));
        assert_eq!((hits[1].turns, hits[1].snippet_turn), (2, 2));
        assert!(hits[1].snippet.contains("reordered the tabs"), "{}", hits[1].snippet);

        assert!(found(&store, "asking", "zebra").is_empty());
        assert!(store.search_chats("/p", "asking", &[]).unwrap().0.is_empty());
    }

    #[test]
    fn the_chat_about_a_thing_beats_a_long_chat_that_mentions_it_often() {
        let store = Store::in_memory();
        store.touch_session("long", "/p", "Backslash commands", "default", "default").unwrap();
        for _ in 0..40 {
            store.append_event("long", &said("The side panel has tabs. The panel's rules for a tab in the side panel.")).unwrap();
        }
        store.touch_session("right", "/p", "Reordering side panel tabs", "default", "default").unwrap();
        store.append_event("right", &user("let people drag them")).unwrap();
        // Both hold most of the words; the one named for them comes first.
        assert_eq!(found(&store, "x", "reordering tabs in the side panel rules"), ["right", "long"]);
    }

    #[test]
    fn a_search_hands_back_the_best_few_and_counts_the_rest() {
        let store = Store::in_memory();
        for n in 0..11 {
            store.touch_session(&format!("c{n}"), "/p", "A chat", "default", "default").unwrap();
            store.append_event(&format!("c{n}"), &user("about zebras")).unwrap();
        }
        let (hits, more) = store.search_chats("/p", "c0", &words("zebra")).unwrap();
        assert_eq!((hits.len(), more), (SEARCH_CHATS, 2));
    }

    #[test]
    fn only_what_the_user_and_the_agent_said_is_searchable() {
        let store = Store::in_memory();
        store.touch_session("s1", "/p", "A chat", "default", "default").unwrap();
        store.append_event("s1", &user("about apples")).unwrap();
        store
            .append_event(
                "s1",
                &AgentEvent::AssistantBlock {
                    message_id: "m".into(),
                    block: Block::Text { text: "subagent bananas".into() },
                    parent_tool_id: Some("t1".into()),
                },
            )
            .unwrap();
        store
            .append_event(
                "s1",
                &AgentEvent::ToolResult {
                    tool_id: "t1".into(),
                    content: serde_json::json!("cherries"),
                    is_error: false,
                    parent_tool_id: None,
                },
            )
            .unwrap();
        store
            .append_event("s1", &AgentEvent::UserMessage { text: "about dates".into(), id: Some("u2".into()), images: vec![] })
            .unwrap();
        assert_eq!(found(&store, "x", "apples"), ["s1"]);
        assert_eq!(found(&store, "x", "dates"), ["s1"]);
        assert!(found(&store, "x", "bananas").is_empty());
        assert!(found(&store, "x", "cherries").is_empty());

        // A message taken back leaves the search, and isn't counted as a turn.
        store.append_event("s1", &AgentEvent::MessageWithdrawn { id: "u2".into(), ok: true }).unwrap();
        assert!(found(&store, "x", "dates").is_empty());
        assert_eq!(store.turn_count("s1").unwrap(), 1);

        // An event for a chat that isn't there is not indexed either.
        store.append_event("nope", &user("about elderberries")).unwrap();
        assert!(found(&store, "x", "elderberries").is_empty());
    }

    #[test]
    fn the_search_index_is_built_from_history_saved_before_it() {
        let store = Store::in_memory();
        store.touch_session("s1", "/p", "Old chat", "default", "default").unwrap();
        store
            .append_event("s1", &AgentEvent::UserMessage { text: "about figs".into(), id: Some("u1".into()), images: vec![] })
            .unwrap();
        store.append_event("s1", &said("Figs it is.")).unwrap();
        store
            .append_event("s1", &AgentEvent::UserMessage { text: "about grapes".into(), id: Some("u2".into()), images: vec![] })
            .unwrap();
        store.append_event("s1", &AgentEvent::MessageWithdrawn { id: "u2".into(), ok: true }).unwrap();
        {
            // As an older build left it: history, and no index.
            let conn = store.conn.lock().unwrap();
            conn.execute_batch("DELETE FROM chat_text; DELETE FROM settings WHERE key = 'chat_index';").unwrap();
            build_chat_index(&conn).unwrap();
            // A second open leaves it alone.
            build_chat_index(&conn).unwrap();
            let rows: i64 = conn.query_row("SELECT count(*) FROM chat_text", [], |r| r.get(0)).unwrap();
            assert_eq!(rows, 3);
        }
        assert_eq!(found(&store, "x", "figs"), ["s1"]);
        assert_eq!(found(&store, "x", "old"), ["s1"]);
        assert!(found(&store, "x", "grapes").is_empty());
    }

    #[test]
    fn a_new_title_replaces_the_old_one_in_the_search() {
        let store = Store::in_memory();
        store.touch_session("s1", "/p", "about kiwis", "default", "default").unwrap();
        assert_eq!(found(&store, "x", "kiwis"), ["s1"]);
        assert!(store.set_generated_title("s1", "Lemon Notes").unwrap());
        assert!(found(&store, "x", "kiwis").is_empty());
        assert_eq!(found(&store, "x", "lemon"), ["s1"]);
        store.rename_session("s1", "Mango plans").unwrap();
        assert!(found(&store, "x", "lemon").is_empty());
        assert_eq!(found(&store, "x", "mango"), ["s1"]);

        // A deleted chat leaves nothing behind.
        store.append_event("s1", &user("about nectarines")).unwrap();
        store.delete_session("s1").unwrap();
        let rows: i64 = store.conn.lock().unwrap().query_row("SELECT count(*) FROM chat_text", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0);
    }

    #[test]
    fn a_chat_is_found_by_the_start_of_its_id() {
        let store = Store::in_memory();
        store.touch_session("abcd-1", "/p", "One", "default", "default").unwrap();
        store.touch_session("abcd-2", "/p", "Two", "default", "default").unwrap();
        store.touch_session("ef01-3", "/p", "Three", "default", "default").unwrap();
        store.touch_session("9999-4", "/elsewhere", "Four", "default", "default").unwrap();
        store.touch_session("7777-5", "/p", "Five", "default", "default").unwrap();
        store.set_trashed("7777-5", Some(1)).unwrap();

        assert_eq!(store.find_chat("/p", "ef01", "x").unwrap().title, "Three");
        assert_eq!(store.find_chat("/p", " abcd-2 ", "x").unwrap().title, "Two");
        assert!(store.find_chat("/p", "abcd", "x").unwrap_err().contains("Give more of the id"));
        // With the asking chat set aside, the start names one chat.
        assert_eq!(store.find_chat("/p", "abcd", "abcd-1").unwrap().title, "Two");
        assert_eq!(store.find_chat("/p", "ef01", "ef01-3").unwrap().title, "Three");
        assert_eq!(store.find_chat("/p", "abcd-1", "abcd-1").unwrap().title, "One");
        for missing in ["9999", "7777", "zzzz", "%"] {
            assert_eq!(store.find_chat("/p", missing, "x").unwrap_err(), "No chat with that id in this project.");
        }
        assert_eq!(store.find_chat("/p", " ", "x").unwrap_err(), "Give the chat's id.");

        let recent: Vec<String> = store.recent_chats("/p", "abcd-1", 2).unwrap().into_iter().map(|c| c.title).collect();
        assert_eq!(recent.len(), 2);
        assert!(!recent.contains(&"One".to_string()) && !recent.contains(&"Five".to_string()));
    }

    #[test]
    fn one_chat_can_be_searched_for_its_matching_turns() {
        let store = Store::in_memory();
        store.touch_session("s1", "/p", "Plums", "default", "default").unwrap();
        store.append_event("s1", &user("first, about plums")).unwrap();
        store.append_event("s1", &said("Plums noted.")).unwrap();
        store.append_event("s1", &user("second, about something else")).unwrap();
        store.append_event("s1", &user("third, plums again")).unwrap();
        let hits = store.search_in_chat("s1", &words("plum")).unwrap();
        let places: Vec<(usize, &str)> = hits.iter().map(|h| (h.turn, h.role.as_str())).collect();
        // Newest first, and the title is not a turn.
        assert_eq!(places, [(3, "user"), (1, "agent"), (1, "user")]);
        assert!(store.search_in_chat("s1", &words("zebra")).unwrap().is_empty());
    }

    #[test]
    fn a_pinned_chat_keeps_its_place_until_unpinned() {
        let store = Store::in_memory();
        store.touch_session("s1", "/p", "One", "default", "default").unwrap();
        assert_eq!(store.session("s1").unwrap().unwrap().pinned_at, None);
        store.set_chat_pinned("s1", true).unwrap();
        let at = store.session("s1").unwrap().unwrap().pinned_at.expect("pinned");
        store.set_chat_pinned("s1", true).unwrap();
        assert_eq!(store.session("s1").unwrap().unwrap().pinned_at, Some(at), "pinned once");
        assert_eq!(store.sidebar().unwrap()[0].sessions[0].pinned_at, Some(at));
        store.set_chat_pinned("s1", false).unwrap();
        assert_eq!(store.session("s1").unwrap().unwrap().pinned_at, None);
    }

    #[test]
    fn pinned_docs_keep_their_order_and_follow_a_rename() {
        let store = Store::in_memory();
        for name in ["TODO.md", "plan.md", "TODO.md"] {
            store.pin_doc("/w/app", name).unwrap();
        }
        store.pin_doc("/w/other", "theirs.md").unwrap();
        assert_eq!(store.pinned_docs("/w/app").unwrap().len(), 2, "pinned once");

        store.rename_pinned_doc("/w/app", "TODO.md", "later.md").unwrap();
        store.rename_pinned_doc("/w/app", "not-pinned.md", "x.md").unwrap();
        let mut pinned = store.pinned_docs("/w/app").unwrap();
        pinned.sort();
        assert_eq!(pinned, ["later.md", "plan.md"]);

        store.unpin_doc("/w/app", "plan.md").unwrap();
        assert_eq!(store.pinned_docs("/w/app").unwrap(), ["later.md"]);
        assert_eq!(store.pinned_docs("/w/other").unwrap(), ["theirs.md"]);
        assert_eq!(
            store.all_pinned_docs().unwrap(),
            [("/w/app".to_string(), "later.md".to_string()), ("/w/other".to_string(), "theirs.md".to_string())]
        );
    }
}
