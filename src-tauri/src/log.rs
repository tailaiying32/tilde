//! The app's log: one text file per day in the home folder's `logs`, holding
//! what went wrong and a short trail of what each chat was doing. Never what
//! was said in a chat. `report` bundles the end of it into a bug report.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use chrono::{Local, NaiveDate, TimeZone};

use crate::events::AgentEvent;

/// How many days of log files are kept.
const KEEP_DAYS: i64 = 7;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn label(self) -> &'static str {
        match self {
            Level::Info => "INFO ",
            Level::Warn => "WARN ",
            Level::Error => "ERROR",
        }
    }

    /// From the window's word for it; anything unknown is an error.
    pub fn named(name: &str) -> Self {
        match name {
            "info" => Level::Info,
            "warn" => Level::Warn,
            _ => Level::Error,
        }
    }
}

struct Logger {
    dir: PathBuf,
    /// The day the open file is for; None when it couldn't be opened.
    open: Option<(NaiveDate, File)>,
}

fn file_name(day: NaiveDate) -> String {
    format!("tilde-{}.log", day.format("%Y-%m-%d"))
}

/// The day a log file is for, from its name.
fn file_day(name: &str) -> Option<NaiveDate> {
    let day = name.strip_prefix("tilde-")?.strip_suffix(".log")?;
    NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()
}

impl Logger {
    /// Makes the folder and deletes log files older than `KEEP_DAYS`.
    fn new(dir: &Path, today: NaiveDate) -> Self {
        let _ = fs::create_dir_all(dir);
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let old = entry
                .file_name()
                .to_str()
                .and_then(file_day)
                .is_some_and(|day| (today - day).num_days() > KEEP_DAYS);
            if old {
                let _ = fs::remove_file(entry.path());
            }
        }
        Self { dir: dir.to_path_buf(), open: None }
    }

    /// Adds a finished line to `day`'s file, opening it first on a new day.
    fn append(&mut self, day: NaiveDate, line: &str) {
        if self.open.as_ref().is_none_or(|(open_day, _)| *open_day != day) {
            let file = OpenOptions::new().create(true).append(true).open(self.dir.join(file_name(day)));
            self.open = file.ok().map(|file| (day, file));
        }
        if let Some((_, file)) = &mut self.open {
            let _ = writeln!(file, "{line}");
            let _ = file.flush();
        }
    }

    /// The last `count` lines, oldest first, from the newest files back.
    fn tail(&self, count: usize) -> Vec<String> {
        let mut days: Vec<NaiveDate> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().to_str().and_then(file_day))
            .collect();
        days.sort();
        let mut lines: Vec<String> = Vec::new();
        for day in days.into_iter().rev() {
            if lines.len() >= count {
                break;
            }
            let text = fs::read(self.dir.join(file_name(day))).unwrap_or_default();
            let text = String::from_utf8_lossy(&text);
            let mut older: Vec<String> = text.lines().map(str::to_string).collect();
            let need = count - lines.len();
            if older.len() > need {
                older.drain(..older.len() - need);
            }
            older.append(&mut lines);
            lines = older;
        }
        lines
    }
}

/// One log line: the time, the level, what part of the app, and what
/// happened. Line breaks in the message are written as `\n`, so an entry is
/// always one line.
fn line(at: chrono::DateTime<Local>, level: Level, area: &str, message: &str) -> String {
    let message = message.trim_end().replace('\r', "").replace('\n', "\\n");
    format!("{} {} {area}: {message}", at.format("%Y-%m-%d %H:%M:%S%.3f"), level.label())
}

static LOG: OnceLock<Mutex<Logger>> = OnceLock::new();

/// Starts writing to files in `dir`. Until then lines only go to the terminal.
pub fn init(dir: &Path) {
    let _ = LOG.set(Mutex::new(Logger::new(dir, Local::now().date_naive())));
}

/// Where the log files are, once `init` has run.
pub fn dir() -> Option<PathBuf> {
    LOG.get().map(|log| lock(log).dir.clone())
}

/// A crash while the lock was held must not stop the crash being logged.
fn lock(log: &Mutex<Logger>) -> std::sync::MutexGuard<'_, Logger> {
    log.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Set when the app itself is drawn in the terminal it was started from
/// (`cli/`): a log line printed there would land in the middle of the chat.
static FILE_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// From now on log lines go to the log file only.
pub fn file_only() {
    FILE_ONLY.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Writes a line to the log file and to the terminal the app was started from.
pub fn write(level: Level, area: &str, message: &str) {
    let now = Local::now();
    let line = line(now, level, area, message);
    if !FILE_ONLY.load(std::sync::atomic::Ordering::Relaxed) {
        eprintln!("{line}");
    }
    if let Some(log) = LOG.get() {
        lock(log).append(now.date_naive(), &line);
    }
}

/// The last `count` lines of the log, oldest first.
pub fn tail(count: usize) -> Vec<String> {
    LOG.get().map(|log| lock(log).tail(count)).unwrap_or_default()
}

#[macro_export]
macro_rules! log_info {
    ($area:expr, $($arg:tt)*) => { $crate::log::write($crate::log::Level::Info, $area, &format!($($arg)*)) };
}

#[macro_export]
macro_rules! log_warn {
    ($area:expr, $($arg:tt)*) => { $crate::log::write($crate::log::Level::Warn, $area, &format!($($arg)*)) };
}

#[macro_export]
macro_rules! log_error {
    ($area:expr, $($arg:tt)*) => { $crate::log::write($crate::log::Level::Error, $area, &format!($($arg)*)) };
}

/// Logs a crash before the app goes down with it: what was said and where in
/// the code. The usual report to the terminal still follows.
pub fn install_panic_hook() {
    let usual = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let said = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "no message".to_string());
        let at = info.location().map(|l| format!(" at {}:{}", l.file(), l.line())).unwrap_or_default();
        write(Level::Error, "crash", &format!("{said}{at}"));
        usual(info);
    }));
}

/// The line an event leaves in the log, if it is one worth a line: how a chat
/// moved along, never what was said or done in it.
pub fn trail(event: &AgentEvent) -> Option<(Level, String)> {
    let info = |text: String| Some((Level::Info, text));
    match event {
        AgentEvent::SessionStarted { model, mode, .. } => info(format!(
            "started, model {}, mode {}",
            model.as_deref().unwrap_or("default"),
            mode.as_deref().unwrap_or("default")
        )),
        AgentEvent::Status { state } => info(format!("→ {state:?}")),
        AgentEvent::ApprovalRequest { approval, tool_name, .. } => info(format!("asks approval: {approval:?} {tool_name}")),
        AgentEvent::ApprovalCancelled { .. } => info("approval withdrawn".to_string()),
        AgentEvent::ApprovalAnswered { decision, .. } => info(format!("approval answered: {decision:?}")),
        AgentEvent::ModeChanged { mode } => info(format!("mode {mode}")),
        AgentEvent::TurnEnded { ok, duration_ms } => info(match duration_ms {
            Some(ms) => format!("turn ended ok={ok} in {ms}ms"),
            None => format!("turn ended ok={ok}"),
        }),
        AgentEvent::Interrupted => info("interrupted".to_string()),
        AgentEvent::AgentSwitched { from, to, .. } => info(format!("agent {from} → {to}")),
        AgentEvent::SideMoveAsk { .. } => info("asked to become a chat".to_string()),
        AgentEvent::Error { message } => Some((Level::Error, message.clone())),
        _ => None,
    }
}

/// How a chat is named in the log: the start of its ID.
pub fn chat_area(session_id: &str) -> String {
    format!("chat {}", session_id.chars().take(8).collect::<String>())
}

/// The chat a bug report is about.
pub struct ReportChat {
    pub id: String,
    pub agent: String,
    pub model: String,
    pub mode: String,
    /// Its last saved events, oldest first: when (ms since 1970) and the event as saved.
    pub events: Vec<(i64, String)>,
}

/// The most of one saved event a report shows, in characters.
const EVENT_CHARS: usize = 500;

/// A bug report as text: the app's details, the end of the log, and the end
/// of the open chat.
pub fn report(header: &str, log: &[String], chat: Option<&ReportChat>) -> String {
    let mut out = format!("{header}\n\n## Log (last {} lines)\n", log.len());
    for line in log {
        out.push_str(line);
        out.push('\n');
    }
    if let Some(chat) = chat {
        out.push_str(&format!("\n## Chat {} · {} · {} · {}\n", chat.id, chat.agent, chat.model, chat.mode));
        for (at, payload) in &chat.events {
            let time = Local
                .timestamp_millis_opt(*at)
                .single()
                .map(|t| t.format("%Y-%m-%d %H:%M:%S%.3f").to_string())
                .unwrap_or_else(|| at.to_string());
            let mut shown: String = payload.chars().take(EVENT_CHARS).collect();
            if shown.len() < payload.len() {
                shown.push('…');
            }
            out.push_str(&format!("{time} {shown}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        std::env::temp_dir().join(format!("tilde-log-test-{}", uuid::Uuid::new_v4()))
    }

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn a_line_has_time_level_and_area_and_stays_on_one_line() {
        let at = Local.with_ymd_and_hms(2026, 12, 8, 14, 3, 22).unwrap();
        let text = line(at, Level::Warn, "worktree", "couldn't put it away:\r\nno such folder\n");
        assert_eq!(text, "2026-12-08 14:03:22.000 WARN  worktree: couldn't put it away:\\nno such folder");
    }

    #[test]
    fn lines_land_in_the_days_file() {
        let dir = scratch();
        let mut log = Logger::new(&dir, day("2026-12-08"));
        log.append(day("2026-12-08"), "one");
        log.append(day("2026-12-08"), "two");
        log.append(day("2026-12-09"), "three");
        assert_eq!(fs::read_to_string(dir.join("tilde-2026-12-08.log")).unwrap(), "one\ntwo\n");
        assert_eq!(fs::read_to_string(dir.join("tilde-2026-12-09.log")).unwrap(), "three\n");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn old_files_go_and_the_rest_stay() {
        let dir = scratch();
        fs::create_dir_all(&dir).unwrap();
        for name in ["tilde-2026-11-30.log", "tilde-2026-12-01.log", "tilde-2026-12-08.log", "notes.txt"] {
            fs::write(dir.join(name), "x\n").unwrap();
        }
        Logger::new(&dir, day("2026-12-08"));
        assert!(!dir.join("tilde-2026-11-30.log").exists());
        assert!(dir.join("tilde-2026-12-01.log").exists());
        assert!(dir.join("tilde-2026-12-08.log").exists());
        assert!(dir.join("notes.txt").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_tail_reaches_back_into_the_day_before() {
        let dir = scratch();
        let mut log = Logger::new(&dir, day("2026-12-08"));
        for n in 1..=3 {
            log.append(day("2026-12-07"), &format!("old {n}"));
        }
        for n in 1..=2 {
            log.append(day("2026-12-08"), &format!("new {n}"));
        }
        assert_eq!(log.tail(1), ["new 2"]);
        assert_eq!(log.tail(3), ["old 3", "new 1", "new 2"]);
        assert_eq!(log.tail(50).len(), 5);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_crash_is_logged_with_where_it_happened() {
        let dir = scratch();
        init(&dir);
        install_panic_hook();
        let _ = std::panic::catch_unwind(|| panic!("boom {}", 7));
        let text: String = tail(10_000).join("\n");
        // `file!()` is this file as the compiler names it: with a backslash on Windows.
        assert!(text.contains(&format!("ERROR crash: boom 7 at {}:", file!())), "{text}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn the_trail_says_how_a_chat_moved_and_never_what_was_said() {
        let ended = AgentEvent::TurnEnded { ok: true, duration_ms: Some(1200) };
        assert_eq!(trail(&ended), Some((Level::Info, "turn ended ok=true in 1200ms".to_string())));
        let failed = AgentEvent::Error { message: "boom".into() };
        assert_eq!(trail(&failed), Some((Level::Error, "boom".to_string())));
        let said = AgentEvent::UserMessage { text: "secret".into(), id: None, images: Vec::new() };
        assert_eq!(trail(&said), None);
        assert_eq!(chat_area("0123456789abcdef"), "chat 01234567");
    }

    #[test]
    fn a_report_has_the_log_and_the_chat_with_long_events_cut() {
        let chat = ReportChat {
            id: "abc".into(),
            agent: "codex".into(),
            model: "default".into(),
            mode: "plan".into(),
            events: vec![(0, "{\"kind\":\"interrupted\"}".into()), (0, "é".repeat(600))],
        };
        let text = report("Tilde 1.0", &["a line".to_string()], Some(&chat));
        assert!(text.starts_with("Tilde 1.0\n\n## Log (last 1 lines)\na line\n\n## Chat abc · codex · default · plan\n"));
        assert!(text.contains(" {\"kind\":\"interrupted\"}\n"));
        assert!(text.ends_with(&format!("{}…\n", "é".repeat(500))));
        assert!(!report("Tilde 1.0", &[], None).contains("## Chat"));
    }
}
