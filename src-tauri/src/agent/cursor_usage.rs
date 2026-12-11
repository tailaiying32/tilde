//! Cursor's usage limits. Only Cursor's own screen shows them (`/usage`; not
//! over ACP or in print mode), so this opens that screen in a terminal nobody
//! sees, asks for `/usage` and reads what it draws. Cursor signs itself in,
//! so the app never handles the user's login. Seen on Cursor CLI 2026.11.19.
//!
//! What is typed there would go to the model as a message if the screen were
//! not as expected, so Enter is pressed only once Cursor's own menu has
//! `/usage` picked. It runs in an empty folder with a config folder of its
//! own: no hooks, MCP servers or saved chats of the user's are involved.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate, TimeZone};
use portable_pty::{Child, CommandBuilder, PtySize, native_pty_system};

use super::EventSink;
use crate::events::AgentEvent;

/// The least time between two reads, across every chat: one starts Cursor's
/// screen, which takes a few seconds.
const READ_EVERY: Duration = Duration::from_secs(5 * 60);
/// How long a whole read may take.
const TIMEOUT: Duration = Duration::from_secs(40);
/// The screen has stopped drawing.
const QUIET: Duration = Duration::from_millis(500);

static LAST: Mutex<Option<Instant>> = Mutex::new(None);

/// Reads the limits in the background, unless they were read lately. Not on
/// Windows, where Cursor's screen hasn't been tried.
pub fn read_soon(binary: &Path, sink: &EventSink) {
    if cfg!(windows) {
        return;
    }
    {
        let mut last = LAST.lock().unwrap();
        if last.is_some_and(|at| at.elapsed() < READ_EVERY) {
            return;
        }
        *last = Some(Instant::now());
    }
    let (binary, sink) = (binary.to_path_buf(), sink.clone());
    std::thread::spawn(move || match screen(&binary) {
        Ok(text) => {
            for event in usage_events(&text, Local::now().date_naive()) {
                sink(event);
            }
        }
        Err(e) => crate::log_warn!("usage", "Cursor's usage couldn't be read: {e}"),
    });
}

/// Ends Cursor's screen however the read ends.
struct Ended(Box<dyn Child + Send + Sync>);

impl Drop for Ended {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// What to do next on Cursor's screen.
#[derive(Debug, PartialEq)]
enum Step {
    /// It asks whether the (empty) folder can be trusted.
    Trust,
    /// Its message box is ready.
    Type,
    /// `/usage` is picked in its menu.
    Enter,
    /// The usage is on screen.
    Done,
    /// It says it can't show it.
    Failed,
    Wait,
}

/// The step a screen calls for, given what was done already.
fn step(text: &str, trusted: bool, typed: bool, entered: bool) -> Step {
    let shows = |words: &str| text.contains(words);
    if entered {
        if shows("Failed to load usage") || shows("not available") {
            return Step::Failed;
        }
        return if shows("% used") && shows("Esc to close") { Step::Done } else { Step::Wait };
    }
    if typed {
        let picked = text.lines().any(|line| {
            let mut words = line.split_whitespace();
            words.next() == Some("→") && words.next() == Some("/usage") && words.next().is_some()
        });
        return if picked { Step::Enter } else { Step::Wait };
    }
    if shows("[a] Trust this workspace") && !trusted {
        return Step::Trust;
    }
    if shows("(shift+tab to cycle)") { Step::Type } else { Step::Wait }
}

/// Cursor's usage screen, as text.
fn screen(binary: &Path) -> Result<String, String> {
    let root = std::env::temp_dir().join("tilde-cursor-usage");
    let (folder, config) = (root.join("empty"), root.join("config"));
    for dir in [&folder, &config] {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    // Each read starts a conversation of its own, with nothing said in it.
    let chats = Chats(config.join("chats"));
    let size = PtySize { rows: 50, cols: 120, pixel_width: 0, pixel_height: 0 };
    let pair = native_pty_system().openpty(size).map_err(|e| e.to_string())?;
    let mut cmd = CommandBuilder::new(binary);
    // Its screen updates Cursor on its own otherwise, under the user's feet.
    cmd.args(["--disable-auto-update", "--mode", "ask"]);
    cmd.cwd(&folder);
    cmd.env("TERM", "xterm-256color");
    cmd.env("CURSOR_CONFIG_DIR", &config);
    cmd.env("NO_OPEN_BROWSER", "1");
    let child = Ended(pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?);
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let mut writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    let started = Instant::now();
    let (mut drawn, mut from, mut last) = (Vec::<u8>::new(), 0, Instant::now());
    let (mut trusted, mut typed, mut entered) = (false, false, false);
    let mut type_in = |keys: &[u8]| writer.write_all(keys).and_then(|()| writer.flush()).map_err(|e| e.to_string());
    let found = loop {
        if started.elapsed() > TIMEOUT {
            break Err("it took too long".to_string());
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(chunk) => {
                // A terminal answers these, and some screens wait for it.
                if contains(&chunk, b"\x1b[6n") {
                    type_in(b"\x1b[1;1R")?;
                }
                if contains(&chunk, b"\x1b[c") {
                    type_in(b"\x1b[?62c")?;
                }
                drawn.extend(chunk);
                last = Instant::now();
                continue;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break Err("it closed".to_string()),
        }
        if last.elapsed() < QUIET {
            continue;
        }
        let text = plain(&drawn[from..]);
        match step(&text, trusted, typed, entered) {
            Step::Wait => continue,
            Step::Trust => {
                trusted = true;
                type_in(b"a")?;
            }
            Step::Type => {
                typed = true;
                for key in b"/usage" {
                    type_in(&[*key])?;
                    std::thread::sleep(Duration::from_millis(40));
                }
            }
            Step::Enter => {
                entered = true;
                type_in(b"\r")?;
            }
            Step::Done => break Ok(text),
            Step::Failed => break Err("Cursor doesn't show it for this account".to_string()),
        }
        from = drawn.len();
        last = Instant::now();
    };
    drop(child);
    drop(chats);
    found
}

/// The conversations Cursor's screen started in the app's own config folder,
/// deleted when the read is over.
struct Chats(PathBuf);

impl Drop for Chats {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// What a terminal was sent, without its control codes. A move to the right
/// counts as that many spaces.
fn plain(sent: &[u8]) -> String {
    let text = String::from_utf8_lossy(sent);
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\x1b' => match chars.next() {
                Some('[') => {
                    let mut params = String::new();
                    for c in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&c) {
                            if c == 'C' {
                                let n = params.parse().unwrap_or(1usize);
                                out.extend(std::iter::repeat_n(' ', n.min(500)));
                            }
                            break;
                        }
                        params.push(c);
                    }
                }
                // A title or link, up to its end mark.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => out.push('\n'),
            c => out.push(c),
        }
    }
    out
}

/// The limits on Cursor's usage screen, as the app's usage readings: one per
/// "Auto   1% used" line, all starting over on the day in "Resets Dec 22".
fn usage_events(text: &str, today: NaiveDate) -> Vec<AgentEvent> {
    let resets_at = text
        .split("Resets ")
        .skip(1)
        .filter_map(|after| reset_day(after, today))
        .last()
        // Some time that day: read as its end, so the limit doesn't look
        // started over before it has.
        .and_then(|day| Local.from_local_datetime(&day.and_hms_opt(23, 59, 59)?).latest())
        .and_then(|at| u64::try_from(at.timestamp()).ok());
    let mut limits: Vec<(String, f64)> = Vec::new();
    for line in text.lines() {
        let Some((before, _)) = line.split_once("% used") else { continue };
        let mut words: Vec<&str> = before.split_whitespace().collect();
        let Some(percent) = words.pop().and_then(|p| p.parse::<f64>().ok()) else { continue };
        let name = words.join(" ").to_lowercase();
        if name.is_empty() || name.len() > 24 || !name.chars().all(|c| c.is_ascii_alphabetic() || " -".contains(c)) {
            continue;
        }
        // Drawn more than once: the last one stands.
        match limits.iter_mut().find(|(n, _)| *n == name) {
            Some(limit) => limit.1 = percent,
            None => limits.push((name, percent)),
        }
    }
    limits
        .into_iter()
        .map(|(name, percent)| AgentEvent::UsageUpdate {
            agent: None,
            window: Some(name),
            utilization: (percent / 100.0).clamp(0.0, 1.0),
            resets_at,
        })
        .collect()
}

/// The next "Dec 22" from today on.
fn reset_day(text: &str, today: NaiveDate) -> Option<NaiveDate> {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let mut words = text.split_whitespace();
    let month = words.next()?;
    let month = MONTHS.iter().position(|m| month.starts_with(m))? as u32 + 1;
    let day = words.next()?.trim_end_matches(|c: char| !c.is_ascii_digit()).parse().ok()?;
    let this_year = NaiveDate::from_ymd_opt(today.year(), month, day)?;
    if this_year >= today { Some(this_year) } else { NaiveDate::from_ymd_opt(today.year() + 1, month, day) }
}

#[cfg(test)]
mod tests {
    use super::*;

    // As drawn by Cursor CLI 2026.11.19, control codes and bars cut down.
    const USAGE: &str = "  Loading usage data...\n────\n Usage • Pro+                     Resets Dec 22\n \
Monthly plan and on-demand usage\n\n Category        Current             Usage\n \
Included        7% used             █████░░░░\n   Auto          1% used             █░░░░\n   \
API           71% used            █████████████░░\n On-Demand       Disabled            ————\n\n \
On-demand usage is off\n\n Esc to close\n";

    #[test]
    fn the_usage_screen_becomes_readings() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
        let got: Vec<(String, f64, Option<u64>)> = usage_events(USAGE, today)
            .into_iter()
            .map(|e| match e {
                AgentEvent::UsageUpdate { window, utilization, resets_at, .. } => (window.unwrap(), utilization, resets_at),
                e => panic!("{e:?}"),
            })
            .collect();
        let resets = Local.with_ymd_and_hms(2026, 12, 22, 23, 59, 59).unwrap().timestamp() as u64;
        assert_eq!(
            got,
            vec![
                ("included".to_string(), 0.07, Some(resets)),
                ("auto".to_string(), 0.01, Some(resets)),
                ("api".to_string(), 0.71, Some(resets)),
            ]
        );
        assert!(usage_events("Usage details are not available for this plan in the CLI.", today).is_empty());
    }

    #[test]
    fn a_reset_day_is_the_next_one() {
        let on = |m, d| NaiveDate::from_ymd_opt(2026, m, d).unwrap();
        assert_eq!(reset_day("Dec 22\n", on(12, 11)), Some(on(12, 22)));
        assert_eq!(reset_day("Dec 22", on(12, 22)), Some(on(12, 22)));
        assert_eq!(reset_day("Jan 3", on(12, 11)), NaiveDate::from_ymd_opt(2027, 1, 3));
        assert_eq!(reset_day("soon", on(12, 11)), None);
    }

    #[test]
    fn enter_is_pressed_only_with_usage_picked() {
        let menu = "  → /usage                    Show plan and on-demand usage\n     /context                  Show context usage";
        assert_eq!(step(menu, true, true, false), Step::Enter);
        // Typed into anything else, it would go to the model.
        for other in [
            "  → a/usage\n",
            "  → /usage\n",
            "  → /usage-report   A skill\n     /usage                    Show plan and on-demand usage",
            "  → /context                  Show context usage\n     /usage                    Show plan",
            "  → Plan, search, build anything",
        ] {
            assert_eq!(step(other, true, true, false), Step::Wait, "{other}");
        }
    }

    #[test]
    fn the_screen_is_taken_in_order() {
        let trust = "  ▶ [a] Trust this workspace\n    [q] Quit";
        assert_eq!(step("Tip: ...", false, false, false), Step::Wait);
        assert_eq!(step(trust, false, false, false), Step::Trust);
        assert_eq!(step(trust, true, false, false), Step::Wait);
        assert_eq!(step("  → Plan, search, build anything\n  Ask (shift+tab to cycle)", true, false, false), Step::Type);
        assert_eq!(step("Loading usage data...", true, true, true), Step::Wait);
        assert_eq!(step(USAGE, true, true, true), Step::Done);
        assert_eq!(step("Failed to load usage data: timeout", true, true, true), Step::Failed);
    }

    #[test]
    fn control_codes_are_left_out() {
        let sent = b"\x1b]0;Cursor\x07\x1b[2K\x1b[1m Auto\x1b[22m\x1b[3C1% used\r\n\x1b]8;;https://x\x1b\\link";
        assert_eq!(plain(sent), " Auto   1% used\n\nlink");
    }

    /// Starts Cursor's real screen: `cargo test live_usage -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_usage() {
        let binary = crate::home::user_home().unwrap().join(".local/bin/cursor-agent");
        let started = Instant::now();
        let text = screen(&binary).unwrap();
        println!("{:?} in {:?}", usage_events(&text, Local::now().date_naive()), started.elapsed());
    }
}
