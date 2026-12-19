//! One chat runs in one place at a time. The app's window and a terminal
//! (`tilde`, see `cli/`) are separate processes on the same data folder, each
//! with its own agent processes; two of them driving one chat would write
//! its history twice and work in its folder at once.
//!
//! Whoever starts a chat's agent holds that chat's lock file until the agent
//! exits. The lock is the system's own (`flock`, `LockFileEx`), so a process
//! that dies lets go of it. Beside each held lock a small file names the
//! holder; it is removed when the lock is let go of.
//!
//! One catch on a Mac and Linux: a program started by a process gets a copy
//! of every file that process has open, lock files too, and closes them only
//! as it comes up. So a lock just let go of can read as held for a moment,
//! by a `git` that some other chat started. The holder's file tells the two
//! apart: a lock that is taken with a holder named is held; one that is
//! taken with nobody named is on its way to being free, and is waited for.

use std::collections::HashSet;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The holder's name when it is the app's window.
pub const APP: &str = "app";
/// The holder's name when it is a terminal.
pub const TERMINAL: &str = "terminal";

/// How long a lock that is taken with nobody named as its holder is waited
/// for (see the catch above). It is free within moments; past this, someone
/// holds it who couldn't write their name.
const LINGER: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_millis(3);

/// The lock files of one data folder, as seen by one process.
#[derive(Clone)]
pub struct ChatLocks {
    dir: PathBuf,
    who: &'static str,
    /// Tells this process from every other in the holder's file.
    token: String,
    /// The chats this process holds.
    mine: Arc<Mutex<HashSet<String>>>,
}

/// A chat's lock, held until this is dropped.
pub struct Held {
    /// None when the lock file couldn't be made: the chat runs unlocked.
    file: Option<File>,
    chat: String,
    /// The file that names this holder.
    who_file: PathBuf,
    mine: Arc<Mutex<HashSet<String>>>,
}

impl Drop for Held {
    fn drop(&mut self) {
        if self.file.is_some() {
            self.mine.lock().unwrap().remove(&self.chat);
            // The name goes before the lock does: nobody else can have
            // written theirs yet.
            let _ = std::fs::remove_file(&self.who_file);
        }
        // The file closes after this, which lets go of the lock.
    }
}

impl ChatLocks {
    /// `who` is `APP` or `TERMINAL`: what this process is.
    pub fn new(data_dir: &Path, who: &'static str) -> Self {
        Self {
            dir: data_dir.join("locks"),
            who,
            token: uuid::Uuid::new_v4().simple().to_string(),
            mine: Arc::default(),
        }
    }

    /// A chat's lock file. Chat IDs are UUIDs; anything else in one can't
    /// name a file outside the folder.
    fn file(&self, chat: &str) -> PathBuf {
        let name: String = chat.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
        self.dir.join(name)
    }

    /// The file beside a chat's lock that names its holder.
    fn who_file(&self, chat: &str) -> PathBuf {
        self.file(chat).with_extension("who")
    }

    /// The chat's holder as written beside its lock: the kind of process,
    /// and its token. None when nobody is named.
    fn named(&self, chat: &str) -> Option<(&'static str, String)> {
        let text = std::fs::read_to_string(self.who_file(chat)).ok()?;
        let mut words = text.split_whitespace();
        let who = match words.next()? {
            APP => APP,
            TERMINAL => TERMINAL,
            _ => return None,
        };
        Some((who, words.next().unwrap_or_default().to_string()))
    }

    /// The other kind of process: the holder, when it couldn't say so itself.
    fn other(&self) -> &'static str {
        if self.who == APP { TERMINAL } else { APP }
    }

    fn holds(&self, chat: &str) -> bool {
        self.mine.lock().unwrap().contains(chat)
    }

    /// The chat's lock file, locked, with nobody named as its holder. Err
    /// names who has it. None when the file can't be made or locked at all
    /// (a data folder that can't be written, a file system without locks).
    fn lock(&self, chat: &str) -> Result<Option<File>, String> {
        if std::fs::create_dir_all(&self.dir).is_err() {
            return Ok(None);
        }
        let Ok(file) = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(self.file(chat)) else {
            return Ok(None);
        };
        let started = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => {
                    // A name still there is from a holder that died.
                    let _ = std::fs::remove_file(self.who_file(chat));
                    return Ok(Some(file));
                }
                Err(TryLockError::WouldBlock) => {
                    // Taken here meanwhile, on another thread.
                    if self.holds(chat) {
                        return Err(self.who.to_string());
                    }
                    match self.named(chat) {
                        // Held, by another process.
                        Some((who, token)) if token != self.token => return Err(who.to_string()),
                        // Nobody's (or this process's, which holds it no
                        // more): a copy of the file in a program that is
                        // starting up. It closes in a moment.
                        named => {
                            if started.elapsed() >= LINGER {
                                return Err(named.map_or(self.other(), |(who, _)| who).to_string());
                            }
                        }
                    }
                    std::thread::sleep(RETRY);
                }
                Err(TryLockError::Error(_)) => return Ok(None),
            }
        }
    }

    /// Takes the chat's lock, or says who has it: the other place, or this
    /// process itself (a lock is held once). When there can be no lock at
    /// all, the chat runs unlocked rather than not at all.
    pub fn try_hold(&self, chat: &str) -> Result<Held, String> {
        if self.holds(chat) {
            return Err(self.who.to_string());
        }
        let file = self.lock(chat)?;
        if file.is_some() {
            let _ = std::fs::write(self.who_file(chat), format!("{} {}", self.who, self.token));
            self.mine.lock().unwrap().insert(chat.to_string());
        }
        Ok(Held {
            file,
            chat: chat.to_string(),
            who_file: self.who_file(chat),
            mine: self.mine.clone(),
        })
    }

    /// Who else holds the chat right now, if anyone. None for a chat this
    /// process holds itself.
    pub fn held_elsewhere(&self, chat: &str) -> Option<String> {
        // No file yet: nobody ever ran this chat.
        if self.holds(chat) || !self.file(chat).exists() {
            return None;
        }
        // Locked for this moment only, and let go of at once.
        self.lock(chat).err()
    }

    /// Removes the lock files of chats that don't exist any more (`known` is
    /// every chat there is), unless one is held.
    pub fn sweep(&self, known: &HashSet<String>) {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            // The holder's name goes with its lock file.
            if path.extension().is_some() || known.contains(&name) {
                continue;
            }
            let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) else {
                continue;
            };
            if file.try_lock().is_ok() {
                let _ = std::fs::remove_file(path.with_extension("who"));
                // Closed first: Windows won't remove an open file.
                drop(file);
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

/// What the user is told when a chat is running in the other place.
pub fn busy_message(holder: &str) -> String {
    if holder == TERMINAL {
        "This chat is running in the terminal. End it there first.".to_string()
    } else {
        "This chat is running in the Tilde app. It frees up a few minutes after its last turn, or when the app quits."
            .to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tilde-lock-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_held_chat_is_refused_to_the_other_side_until_let_go() {
        let dir = scratch();
        let app = ChatLocks::new(&dir, APP);
        let terminal = ChatLocks::new(&dir, TERMINAL);

        let held = app.try_hold("chat-1").unwrap();
        assert_eq!(terminal.try_hold("chat-1").err().as_deref(), Some(APP));
        assert_eq!(terminal.held_elsewhere("chat-1").as_deref(), Some(APP));
        // Another chat is free.
        assert!(terminal.held_elsewhere("chat-2").is_none());

        drop(held);
        assert!(terminal.held_elsewhere("chat-1").is_none());
        let _held = terminal.try_hold("chat-1").unwrap();
        assert_eq!(app.held_elsewhere("chat-1").as_deref(), Some(TERMINAL));
    }

    #[test]
    fn asking_about_a_chat_leaves_no_lock_behind() {
        let dir = scratch();
        let app = ChatLocks::new(&dir, APP);
        let terminal = ChatLocks::new(&dir, TERMINAL);
        drop(app.try_hold("chat-1").unwrap());
        assert!(terminal.held_elsewhere("chat-1").is_none());
        assert!(app.held_elsewhere("chat-1").is_none());
        assert!(app.try_hold("chat-1").is_ok());
    }

    #[test]
    fn a_chat_this_process_holds_isnt_held_elsewhere_and_isnt_taken_twice() {
        let dir = scratch();
        let app = ChatLocks::new(&dir, APP);
        let held = app.try_hold("chat-1").unwrap();
        assert!(app.held_elsewhere("chat-1").is_none());
        assert_eq!(app.try_hold("chat-1").err().as_deref(), Some(APP));
        // A second window on the same data is another process.
        assert_eq!(ChatLocks::new(&dir, APP).held_elsewhere("chat-1").as_deref(), Some(APP));
        drop(held);
        assert!(app.try_hold("chat-1").is_ok());
    }

    /// The catch in the module's notes, played by hand: something else has
    /// the lock's file open for a moment after the holder let go.
    #[cfg(unix)]
    #[test]
    fn a_lock_that_lingers_for_a_moment_after_it_was_let_go_is_waited_out() {
        let dir = scratch();
        let app = ChatLocks::new(&dir, APP);
        let terminal = ChatLocks::new(&dir, TERMINAL);
        let linger = |held: Held| {
            // A copy of the open file, as a starting program has one.
            let copy = held.file.as_ref().unwrap().try_clone().unwrap();
            drop(held);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(60));
                drop(copy);
            })
        };

        // To the process that held it...
        let lingering = linger(app.try_hold("chat-1").unwrap());
        assert!(app.try_hold("chat-1").is_ok(), "its own lock comes back to it");
        lingering.join().unwrap();

        // ...and to the other place.
        let lingering = linger(app.try_hold("chat-2").unwrap());
        assert!(terminal.held_elsewhere("chat-2").is_none());
        lingering.join().unwrap();
    }

    #[test]
    fn lock_files_of_chats_that_are_gone_are_removed_unless_held() {
        let dir = scratch();
        let locks = ChatLocks::new(&dir, APP);
        drop(locks.try_hold("kept").unwrap());
        drop(locks.try_hold("gone").unwrap());
        // A chat started in a terminal a moment ago, not saved yet.
        let _held = ChatLocks::new(&dir, TERMINAL).try_hold("running").unwrap();

        locks.sweep(&HashSet::from(["kept".to_string()]));
        let there = |name: &str| dir.join("locks").join(name).exists();
        assert!(there("kept"));
        assert!(!there("gone"));
        assert!(there("running") && there("running.who"));
    }

    #[test]
    fn the_holder_is_named_only_while_it_holds() {
        let dir = scratch();
        let app = ChatLocks::new(&dir, APP);
        let named = dir.join("locks").join("chat-1.who");
        let held = app.try_hold("chat-1").unwrap();
        assert!(std::fs::read_to_string(&named).unwrap().starts_with("app "));
        drop(held);
        assert!(!named.exists());
    }

    #[test]
    fn a_holder_that_died_is_forgotten() {
        let dir = scratch();
        let terminal = ChatLocks::new(&dir, TERMINAL);
        // What a crashed app leaves: its name, and a lock nobody has.
        std::fs::create_dir_all(dir.join("locks")).unwrap();
        std::fs::write(dir.join("locks").join("chat-1"), "").unwrap();
        std::fs::write(dir.join("locks").join("chat-1.who"), "app 0123abcd").unwrap();

        assert!(terminal.held_elsewhere("chat-1").is_none());
        assert!(!dir.join("locks").join("chat-1.who").exists());
        assert!(terminal.try_hold("chat-1").is_ok());
    }

    #[test]
    fn an_odd_chat_id_stays_inside_the_lock_folder() {
        let dir = scratch();
        let locks = ChatLocks::new(&dir, APP);
        let _held = locks.try_hold("../../escape").unwrap();
        assert!(dir.join("locks").join("______escape").exists());
    }

    #[test]
    fn the_message_names_where_the_chat_runs() {
        assert!(busy_message(TERMINAL).contains("terminal"));
        assert!(busy_message(APP).contains("Tilde app"));
    }
}
