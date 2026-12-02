//! Auto update. The app looks for a newer release on GitHub (the `latest.json`
//! that `scripts/mac-release.sh` and `scripts/windows-release.sh` upload), downloads it in the background, and
//! keeps it until "update" in the sidebar puts it in place and restarts. The
//! download is checked against the update key in `tauri.conf.json`, so only a
//! release signed with its private half is installed.
//!
//! Nothing is installed without that click: quitting leaves the app as it was,
//! and the next start downloads the update again.
//!
//! On Windows the installer takes over: the updater starts it and ends the app
//! at once, without a normal quit, so chats are finished up first.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use tauri::{AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Mutex;

/// The update downloaded and waiting for the click, if any. Held across a
/// whole check, so two checks at once download it only once.
#[derive(Default)]
pub struct Updates(Mutex<Option<(Update, Vec<u8>)>>);

/// Looks for a newer version and downloads it. Gives its version once it is
/// ready to install, or nothing when this one is the latest. Builds for working
/// on the app (`npm run tauri dev`) never look.
#[tauri::command]
pub async fn update_check(app: AppHandle, updates: State<'_, Updates>) -> Result<Option<String>, String> {
    if cfg!(debug_assertions) {
        return Ok(None);
    }
    let mut staged = updates.0.lock().await;
    if let Some((update, _)) = staged.as_ref() {
        return Ok(Some(update.version.clone()));
    }
    let quitting = app.clone();
    let found = app
        .updater_builder()
        .on_before_exit(move || crate::finish_up(&quitting))
        .build()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())?;
    let Some(update) = found else { return Ok(None) };
    let bytes = update.download(|_, _| {}, || {}).await.map_err(|e| e.to_string())?;
    let version = update.version.clone();
    *staged = Some((update, bytes));
    Ok(Some(version))
}

/// Puts the downloaded update in place of the running app, then restarts into
/// it. Quitting runs as usual first, so chats finish up as they do on any quit.
/// When the app sits in a folder the user can't write to, the Mac asks for an
/// admin password; a refusal keeps the update for another try. On Windows the
/// app ends here, and the installer opens it again once done.
#[tauri::command]
pub async fn update_install(app: AppHandle, updates: State<'_, Updates>) -> Result<(), String> {
    let mut staged = updates.0.lock().await;
    let Some((update, bytes)) = staged.take() else {
        return Err("No update is ready.".into());
    };
    // Off this thread: the password prompt runs on the main one.
    let (update, bytes, installed) = tauri::async_runtime::spawn_blocking(move || {
        let installed = update.install(&bytes);
        (update, bytes, installed)
    })
    .await
    .map_err(|e| e.to_string())?;
    if let Err(e) = installed {
        *staged = Some((update, bytes));
        return Err(e.to_string());
    }
    restart_app(&app);
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn app_bundle_of(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .find(|p| p.extension() == Some(OsStr::new("app")))
        .map(Path::to_path_buf)
}

/// Restarts a macOS `.app` bundle only after the current process finishes
/// exiting, so LaunchServices reuses the existing Dock tile instead of
/// opening a second one (`app.request_restart()` invokes `open -n` before exit).
#[cfg(target_os = "macos")]
fn restart_app(app: &AppHandle) {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let Some(bundle) = std::env::current_exe().ok().and_then(|p| app_bundle_of(&p)) else {
        app.request_restart();
        return;
    };
    let mut cmd = Command::new("/bin/sh");
    cmd.args([
        "-c",
        r#"pid="$1"; app="$2"; i=0; while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 100 ]; do sleep 0.1; i=$((i + 1)); done; sleep 0.1; exec /usr/bin/open "$app""#,
        "tilde-restart",
        &std::process::id().to_string(),
    ])
    .arg(&bundle)
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    // Detach into its own session so the waiter survives this process exiting.
    // SAFETY: `setsid` is async-signal-safe and runs in the forked child before exec.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    if cmd.spawn().is_ok() {
        app.exit(0);
    } else {
        app.request_restart();
    }
}

#[cfg(not(target_os = "macos"))]
fn restart_app(app: &AppHandle) {
    app.request_restart();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_app_bundle_ancestor_from_executable_path() {
        assert_eq!(
            app_bundle_of(Path::new("/Applications/Tilde.app/Contents/MacOS/tilde")),
            Some(PathBuf::from("/Applications/Tilde.app"))
        );
        assert_eq!(app_bundle_of(Path::new("/usr/local/bin/tilde")), None);
    }
}
