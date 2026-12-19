//! One chat runs in one place at a time. The app's window and a terminal
//! (`tilde`, see `cli/`) are separate processes on the same data folder, each
//! with its own agent processes; two of them driving one chat would write
//! its history twice and work in its folder at once.
//!
//! Whoever starts a chat's agent holds that chat's lock file until the agent
//! exits. The lock is the system's own (`flock`, `LockFileEx`), so a process
//! that dies lets go of it. Beside each lock a small file names the holder,
//! for the message the other side shows.
//!
//! One catch on a Mac and Linux: a program started by a process gets a copy
//! of every file that process has open, lock files too, and closes them only
//! as it comes up. So a lock just let go of can read as held for a moment,
//! by a `git` that some other chat started. A lock that looks taken is
//! therefore tried again for a short while before it is believed.

use std::collections::HashSet;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The holder's name when it is the app's window.
pub const APP: &str = "app";
/// The holder's name when it is a terminal.
pub const TERMINAL: &str = "terminal";

/// How long a lock that looks taken is tried again before it is believed
/// (see the catch above). A chat really running elsewhere is refused this
/// much later.
const GRACE: Duration = Duration::from_millis(150);
/// The same when the last to take the lock was this very process, which
/// holds it no more: then only a program it started can have it, and that
/// is over as soon as the program is up.
const OWN_GRACE: Duration = Duration::from_secs(2);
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
    mine: Arc<Mutex<HashSet<String>>>,
}

impl Drop for Held {
    fn drop(&mut self) {
        if self.file.is_some() {
            self.mine.lock().unwrap().remove(&self.chat);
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

    /// Who took the chat last, as written beside its lock: the kind of
    /// process, and its token. A holder that never got to write it is taken
    /// for the other kind of process.
    fn named(&self, chat: &str) -> (String, String) {
        let text = std::fs::read_to_string(self.who_file(chat)).unwrap_or_default();
        let mut words = text.split_whitespace();
        let who = match words.next() {
            Some(APP) => APP,
            Some(TERMINAL) => TERMINAL,
            _ if self.who == APP => TERMINAL,
            _ => APP,
        };
        (who.to_string(), words.next().unwrap_or_default().to_string())
    }

    fn holds(&self, chat: &str) -> bool {
        self.mine.lock().unwrap().contains(chat)
    }

    /// The chat's lock file, locked. Err names who has it. None when the
    /// file can't be made or locked at all (a data folder that can't be
    /// written, a file system without locks).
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
                Ok(()) => return Ok(Some(file)),
                Err(TryLockError::WouldBlock) => {
                    // Taken here meanwhile, on another thread.
                    if self.holds(chat) {
                        return Err(self.who.to_string());
                    }
                    let (who, token) = self.named(chat);
                    let grace = if token == self.token { OWN_GRACE } else { GRACE };
                    if started.elapsed() >= grace {
                        return Err(who);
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
                std::thread::sleep(Duration::from_millis(20));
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
        assert!(there("kept") && there("kept.who"));
        assert!(!there("gone") && !there("gone.who"));
        assert!(there("running") && there("running.who"));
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
