//! Puts the `tilde` command where a terminal finds it: a link to the
//! launcher (`Home::write_cli_command`) in a folder on the user's PATH.
//!
//! Nothing here asks for a password or edits a shell's startup file. When no
//! folder on the PATH can be written, the user gets the line to add to that
//! file themselves. Mac and Linux only.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::home::{self, Home};

/// The command's name in the folder it is linked into.
const NAME: &str = "tilde";
/// How long the user's shell gets to say what its PATH is.
const SHELL_WAIT: Duration = Duration::from_secs(5);
/// Printed before the PATH, to find it among what startup files print.
const MARK: &str = "__TILDE_PATH__";

/// Where the `tilde` command stands.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Installed {
    /// The command's place on the PATH, when it has one.
    pub path: Option<String>,
    /// When it has none: the line that gives it one, and the shell startup
    /// file the line goes in.
    pub line: Option<String>,
    pub file: Option<String>,
}

/// The folders the command may be linked into, best first: the usual places
/// for a user's own commands. `TILDE_CLI_DIRS` names others, for trying
/// this out without touching the real ones.
fn folders() -> Vec<PathBuf> {
    if let Some(given) = home::app_env("CLI_DIRS") {
        return std::env::split_paths(&given).collect();
    }
    let mut folders = vec![PathBuf::from("/usr/local/bin"), PathBuf::from("/opt/homebrew/bin")];
    if let Some(user) = home::user_home() {
        folders.push(user.join(".local/bin"));
        folders.push(user.join("bin"));
    }
    folders
}

/// Where the command is linked already, without asking the shell: for
/// Settings to show when it opens.
pub fn linked(home: &Home) -> Option<String> {
    let launcher = home.cli_command();
    folders().iter().map(|folder| folder.join(NAME)).find(|at| is_ours(at, &launcher)).map(|at| at.display().to_string())
}

/// Puts the command on the PATH, or says how the user can. `program` is the
/// app's own program file, for a launcher that isn't written yet.
pub fn install(home: &Home, program: &Path) -> Result<Installed, String> {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
    install_into(home, program, &folders(), &shell_path(&shell), &shell)
}

/// `install`, given the folders to try, the PATH a terminal has and the
/// user's shell.
fn install_into(home: &Home, program: &Path, folders: &[PathBuf], path: &[PathBuf], shell: &str) -> Result<Installed, String> {
    let launcher = home.cli_command();
    // The app writes the launcher when it starts; a dev build doesn't, and
    // one that is there is left as the installed app made it.
    if !launcher.exists() {
        home.write_cli_command(program)?;
    }
    // The launcher's own folder is on the PATH for someone who added the line below.
    let at = if on_path(&home.bin_dir(), path) { Some(launcher.clone()) } else { link(&launcher, folders, path) };
    Ok(match at {
        Some(at) => Installed {
            path: Some(at.display().to_string()),
            line: None,
            file: None,
        },
        None => {
            let (line, file) = by_hand(&home.bin_dir(), shell, home::user_home().as_deref());
            Installed {
                path: None,
                line: Some(line),
                file: Some(file),
            }
        }
    })
}

/// Links `launcher` as `tilde` into the first of `folders` that is there,
/// is on `path` and can be written. Another program's `tilde` is left alone.
fn link(launcher: &Path, folders: &[PathBuf], path: &[PathBuf]) -> Option<PathBuf> {
    folders.iter().filter(|folder| folder.is_dir() && on_path(folder, path)).find_map(|folder| {
        let at = folder.join(NAME);
        if is_ours(&at, launcher) {
            return Some(at);
        }
        match std::fs::symlink_metadata(&at) {
            // A link to nothing is nobody's command any more.
            Ok(found) if found.file_type().is_symlink() && !at.exists() => std::fs::remove_file(&at).ok()?,
            Ok(_) => return None,
            Err(_) => {}
        }
        std::os::unix::fs::symlink(launcher, &at).ok().map(|()| at)
    })
}

/// `at` is a link to the launcher.
fn is_ours(at: &Path, launcher: &Path) -> bool {
    std::fs::read_link(at).is_ok_and(|target| target == launcher || same(&target, launcher))
}

fn on_path(folder: &Path, path: &[PathBuf]) -> bool {
    path.iter().any(|entry| entry == folder || same(entry, folder))
}

/// Two paths name one place (a link in the way, a trailing slash).
fn same(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// The PATH a new terminal tab has. An app started from the Dock doesn't
/// get it, so the user's shell is asked, started the way a terminal starts
/// it (login and interactive, so every startup file is read), then as a
/// login shell alone, then the app's own PATH is taken.
fn shell_path(shell: &str) -> Vec<PathBuf> {
    ["-ilc", "-lc"]
        .iter()
        .find_map(|flags| ask_shell(shell, flags))
        .or_else(|| std::env::var("PATH").ok())
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default()
}

/// Has the shell print its PATH. None when it fails, prints none, or takes
/// too long (a startup file that waits for a key, say): it is then stopped.
fn ask_shell(shell: &str, flags: &str) -> Option<String> {
    let mut child = Command::new(shell)
        // In quotes, so fish joins its list of folders with colons too.
        .args([flags, &format!("echo {MARK}\"$PATH\"")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < SHELL_WAIT => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let output = child.wait_with_output().ok()?;
    path_in(&String::from_utf8_lossy(&output.stdout))
}

/// The PATH in what the shell printed: after the mark, on the last line
/// that has one. Startup files may print lines of their own.
fn path_in(printed: &str) -> Option<String> {
    let line = printed.lines().rev().find_map(|line| line.split_once(MARK))?.1.trim();
    (!line.is_empty()).then(|| line.to_string())
}

/// What the user adds by hand when no folder could be linked into: the line
/// that puts the launcher's folder (`bin`) on the PATH, and the startup file
/// of their shell that it goes in.
fn by_hand(bin: &Path, shell: &str, user: Option<&Path>) -> (String, String) {
    // `$HOME` keeps the line good on another machine with the same files.
    let folder = match user.and_then(|user| bin.strip_prefix(user).ok()) {
        Some(inside) => format!("$HOME/{}", inside.display()),
        None => bin.display().to_string(),
    };
    match Path::new(shell).file_name().and_then(|name| name.to_str()).unwrap_or_default() {
        "fish" => (format!("fish_add_path \"{folder}\""), "~/.config/fish/config.fish".to_string()),
        "bash" => {
            let file = if cfg!(target_os = "macos") { "~/.bash_profile" } else { "~/.bashrc" };
            (format!("export PATH=\"{folder}:$PATH\""), file.to_string())
        }
        _ => (format!("export PATH=\"{folder}:$PATH\""), "~/.zshrc".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch folder with `names` made in it as folders.
    fn scratch(names: &[&str]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tilde-cli-install-{}", uuid::Uuid::new_v4()));
        for name in names {
            std::fs::create_dir_all(dir.join(name)).unwrap();
        }
        dir
    }

    #[test]
    fn the_command_is_linked_into_the_first_folder_on_the_path_that_takes_it() {
        let dir = scratch(&["home/bin", "off-path", "locked", "taken", "free", "later"]);
        let launcher = dir.join("home/bin/tilde");
        std::fs::write(&launcher, "#!/bin/sh\n").unwrap();
        // Another program's `tilde` is in the way in one folder; one can't be written.
        std::fs::write(dir.join("taken/tilde"), "someone else's").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o555)).unwrap();

        let folders: Vec<PathBuf> = ["missing", "off-path", "locked", "taken", "free", "later"].iter().map(|name| dir.join(name)).collect();
        let path: Vec<PathBuf> = ["locked", "taken", "free", "later"].iter().map(|name| dir.join(name)).collect();
        let at = link(&launcher, &folders, &path).unwrap();
        assert_eq!(at, dir.join("free/tilde"));
        assert_eq!(std::fs::read_link(&at).unwrap(), launcher);
        assert_eq!(std::fs::read_to_string(dir.join("taken/tilde")).unwrap(), "someone else's");
        assert!(!dir.join("off-path/tilde").exists() && !dir.join("later/tilde").exists());

        // Asked again, it is found where it is and nothing is added.
        assert_eq!(link(&launcher, &folders, &path).unwrap(), at);
        assert!(!dir.join("later/tilde").exists());

        // With no folder that takes it there is nothing to link.
        assert_eq!(link(&launcher, &folders[..4], &path), None);

        std::fs::set_permissions(dir.join("locked"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn installing_writes_the_launcher_links_it_and_falls_back_to_a_line_to_add() {
        let dir = scratch(&["free", "elsewhere"]);
        let home = Home::new(dir.join("home"));
        let program = dir.join("Tilde.app/tilde");

        // A folder on the PATH takes the link; the launcher is written first.
        let (folders, path) = ([dir.join("free")], [dir.join("free")]);
        let done = install_into(&home, &program, &folders, &path, "/bin/zsh").unwrap();
        assert_eq!(done.path, Some(dir.join("free/tilde").display().to_string()));
        assert_eq!((done.line, done.file), (None, None));
        let launcher = std::fs::read_to_string(home.cli_command()).unwrap();
        assert!(launcher.contains("Tilde.app/tilde' cli"), "{launcher}");

        // A launcher that is there is left as it is: the installed app wrote it.
        install_into(&home, &dir.join("some/dev/build"), &folders, &path, "/bin/zsh").unwrap();
        assert_eq!(std::fs::read_to_string(home.cli_command()).unwrap(), launcher);

        // No folder on the PATH takes it: the user gets the line to add.
        let nowhere = install_into(&home, &program, &[dir.join("elsewhere")], &[dir.join("other")], "/bin/zsh").unwrap();
        assert_eq!(nowhere.path, None);
        assert!(nowhere.line.is_some_and(|line| line.starts_with("export PATH=\"") && line.contains("home/bin")));
        assert_eq!(nowhere.file.as_deref(), Some("~/.zshrc"));

        // Once the launcher's own folder is on the PATH, that is where the command is.
        let own = install_into(&home, &program, &[], &[home.bin_dir()], "/bin/zsh").unwrap();
        assert_eq!(own.path, Some(home.cli_command().display().to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_link_left_pointing_at_nothing_is_replaced() {
        let dir = scratch(&["home/bin", "free"]);
        let launcher = dir.join("home/bin/tilde");
        std::fs::write(&launcher, "#!/bin/sh\n").unwrap();
        std::os::unix::fs::symlink(dir.join("gone/tilde"), dir.join("free/tilde")).unwrap();
        let folders = [dir.join("free")];
        assert_eq!(link(&launcher, &folders, &folders), Some(dir.join("free/tilde")));
        assert_eq!(std::fs::read_link(dir.join("free/tilde")).unwrap(), launcher);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_on_the_path_is_known_by_another_spelling_of_it() {
        let dir = scratch(&["bin"]);
        let spelled = PathBuf::from(format!("{}/", dir.join("bin").display()));
        assert!(on_path(&dir.join("bin"), &[dir.join("other"), spelled]));
        assert!(!on_path(&dir.join("bin"), &[dir.join("other")]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_path_is_read_from_under_what_startup_files_print() {
        assert_eq!(path_in("Welcome back!\n__TILDE_PATH__/usr/bin:/bin\n").as_deref(), Some("/usr/bin:/bin"));
        // A prompt theme may print before the mark on its line.
        assert_eq!(path_in("\x1b[0m__TILDE_PATH__/a:/b").as_deref(), Some("/a:/b"));
        assert_eq!(path_in("no mark here\n"), None);
        assert_eq!(path_in("__TILDE_PATH__\n"), None);
    }

    #[test]
    fn the_shell_is_asked_for_its_path() {
        // `sh` reads no startup files worth the name: the PATH it is given comes back.
        assert!(ask_shell("/bin/sh", "-c").is_some_and(|path| !path.is_empty()));
        assert_eq!(ask_shell("/no/such/shell", "-c"), None);
    }

    #[test]
    fn the_line_to_add_by_hand_suits_the_shell() {
        let user = Path::new("/Users/me");
        let bin = user.join(".tilde/bin");
        assert_eq!(by_hand(&bin, "/bin/zsh", Some(user)), ("export PATH=\"$HOME/.tilde/bin:$PATH\"".to_string(), "~/.zshrc".to_string()));
        assert_eq!(by_hand(&bin, "/opt/homebrew/bin/fish", Some(user)), ("fish_add_path \"$HOME/.tilde/bin\"".to_string(), "~/.config/fish/config.fish".to_string()));
        // Elsewhere than the user's folder, the path is given whole.
        assert_eq!(by_hand(Path::new("/data/home/bin"), "", Some(user)).0, "export PATH=\"/data/home/bin:$PATH\"");
    }
}
