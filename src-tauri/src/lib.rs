mod agent;
mod bookmarks;
mod browser;
mod chats;
mod diff;
mod docs;
mod events;
mod github;
mod gitops;
mod home;
mod images;
mod keep_awake;
mod locate;
mod log;
mod menubar;
mod notes;
mod pages;
mod panel;
mod sessions;
mod side_chat;
mod sites;
mod skills;
mod store;
mod terminal;
mod update;
mod worktree;

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{Manager, RunEvent, State};

use agent::claude_code::ClaudeCodeAdapter;
use agent::antigravity::AntigravityAdapter;
use agent::codex::CodexAdapter;
use agent::cursor::CursorAdapter;
use agent::{Agents, AppTools};
use browser::Browsers;
use events::{AgentEvent, CommandInfo, Decision, Envelope, ModelInfo};
use home::Home;
use locate::SetupInfo;
use sessions::{Out, SessionManager, TerminalHooks};
use side_chat::SideChats;
use store::{ProjectRow, SessionRow, Store};
use terminal::{TabInfo, Terminals};

/// How long quitting waits for chat processes to finish up.
const QUIT_WAIT: Duration = Duration::from_secs(3);

struct AppState {
    sessions: SessionManager,
    side: SideChats,
    /// Each chat's side-panel browser.
    browsers: Browsers,
    /// Each project's side-panel terminal tabs.
    terminals: Terminals,
    store: Arc<Store>,
    /// One app-wide channel to the window, so chats that aren't open still report status.
    channel: Arc<Mutex<Option<Channel<Envelope>>>>,
    /// Every agent and where its program is (found by `check_setup`).
    agents: Agents,
    /// Markdown files shown in the side panel, which the user may edit.
    docs: Arc<docs::Docs>,
    /// Holds the computer awake while the user is away.
    keep_awake: keep_awake::KeepAwake,
    /// Mac menu bar icon and quick-act dropdown state.
    menubar: menubar::MenubarState,
    /// Local video files currently opened in the media viewer, keyed by opaque token.
    media: Arc<Mutex<HashMap<String, PathBuf>>>,
}

#[tauri::command]
fn menubar_sync(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    snapshot: serde_json::Value,
    count: usize,
) {
    menubar::sync(&app, &state.menubar, snapshot, count);
}

#[tauri::command]
fn menubar_state(state: State<'_, AppState>) -> Option<serde_json::Value> {
    state.menubar.snapshot()
}

#[tauri::command]
fn menubar_pop(app: tauri::AppHandle, request_id: String, in_front: bool) {
    menubar::pop(&app, request_id, in_front);
}

#[tauri::command]
fn menubar_show(app: tauri::AppHandle, seq: u64, width: f64, height: f64) {
    menubar::show(&app, seq, width, height);
}

#[tauri::command]
fn menubar_hide(app: tauri::AppHandle) {
    menubar::hide(&app);
}

#[tauri::command]
fn menubar_resize(app: tauri::AppHandle, width: f64, height: f64) {
    menubar::resize(&app, width, height);
}

#[tauri::command]
fn menubar_action(app: tauri::AppHandle, action: serde_json::Value) {
    menubar::action(&app, action);
}

/// Starts keep awake, or changes the one running. Overnight takes its end
/// time; the others count from now.
#[tauri::command]
async fn keep_awake_start(
    state: State<'_, AppState>,
    mode: keep_awake::Mode,
    ends_at: Option<u64>,
) -> Result<keep_awake::KeepAwakeState, String> {
    let keep_awake = state.keep_awake.clone();
    // Overnight asks about the battery, which starts a process on Mac.
    tauri::async_runtime::spawn_blocking(move || keep_awake.start(mode, ends_at))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn keep_awake_stop(state: State<'_, AppState>) {
    state.keep_awake.stop();
}

#[tauri::command]
fn keep_awake_state(state: State<'_, AppState>) -> Option<keep_awake::KeepAwakeState> {
    state.keep_awake.state()
}

/// Whether the computer runs on battery, for the overnight choice.
#[tauri::command]
async fn on_battery() -> bool {
    tauri::async_runtime::spawn_blocking(keep_awake::on_battery).await.unwrap_or(false)
}

/// The sidebar: every project with its chats.
#[tauri::command]
async fn sidebar(state: State<'_, AppState>) -> Result<Vec<ProjectRow>, String> {
    for chat in state.sessions.sync_project_bookmarks().await {
        state.side.end_chat(&chat);
    }
    let mut projects = state.store.sidebar()?;
    // A project whose folder was moved or renamed is marked, so the window
    // can offer to be pointed at where it is now.
    for project in &mut projects {
        project.missing = !Path::new(&project.path).is_dir();
    }
    Ok(projects)
}

/// A project's folder moved or was renamed: the user picked where it is
/// now. Everything kept for it follows (`SessionManager::relocate_project`).
#[tauri::command]
async fn relocate_project(state: State<'_, AppState>, from: String, to: String) -> Result<(), String> {
    for chat in state.sessions.relocate_project(&from, &to).await? {
        // A side chat is a copy made for the old folder.
        state.side.end_chat(&chat);
    }
    Ok(())
}

/// A saved chat: its details, its history in order, and whether a process is
/// running for it right now.
#[derive(serde::Serialize)]
struct LoadedSession {
    session: SessionRow,
    events: Vec<AgentEvent>,
    live: bool,
    /// The chat's own folder (its notes and docs) as it is now. Paths saved
    /// in the history may name an older place for it.
    chat_folder: String,
}

#[tauri::command]
async fn load_session(state: State<'_, AppState>, session_id: String) -> Result<LoadedSession, String> {
    let session = state
        .store
        .session(&session_id)?
        .ok_or("That chat no longer exists")?;
    let store = state.store.clone();
    let id = session_id.clone();
    // A long chat is a lot of rows; read them off the main thread.
    let events = tauri::async_runtime::spawn_blocking(move || store.events(&id))
        .await
        .map_err(|e| e.to_string())??;
    Ok(LoadedSession {
        session,
        events,
        live: state.sessions.is_live(&session_id),
        chat_folder: state.sessions.notes().folder(&session_id)?.display().to_string(),
    })
}

/// Moves a chat to the trash.
#[tauri::command]
async fn delete_session(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    state.side.end_chat(&session_id);
    state.browsers.close(&session_id);
    state.sessions.delete_soon(&session_id)
}

/// Chats in the trash, most recently trashed first.
#[tauri::command]
fn list_trash(state: State<'_, AppState>) -> Result<Vec<SessionRow>, String> {
    state.sessions.list_trash()
}

/// Takes a chat out of the trash.
#[tauri::command]
fn restore_chat(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    state.sessions.restore_chat(&session_id)
}

/// Deletes every chat in the trash for good.
#[tauri::command]
async fn empty_trash(state: State<'_, AppState>) -> Result<(), String> {
    let sessions = state.sessions.clone();
    sessions.empty_trash().await
}

/// Hours a merged worktree stays after the merge or the chat's last message.
#[tauri::command]
fn merged_hours(state: State<'_, AppState>) -> u32 {
    state.sessions.merged_hours()
}

#[tauri::command]
fn set_merged_hours(state: State<'_, AppState>, hours: u32) -> Result<(), String> {
    state.sessions.set_merged_hours(hours)
}

/// The answer to an agent's request for a worktree: "worktree" or "here".
#[tauri::command]
async fn choose_worktree(
    state: State<'_, AppState>,
    session_id: String,
    request_id: String,
    choice: String,
) -> Result<(), String> {
    let sessions = state.sessions.clone();
    sessions.choose_worktree(&session_id, &request_id, &choice).await
}

/// The answer to the browser's question about a site: allow (once),
/// always_allow or deny.
#[tauri::command]
async fn choose_site(
    state: State<'_, AppState>,
    session_id: String,
    request_id: String,
    decision: Decision,
) -> Result<(), String> {
    let sessions = state.sessions.clone();
    sessions.choose_site(&session_id, &request_id, decision).await
}

/// The sites a project's browser lets the agent use, besides localhost.
#[tauri::command]
fn browser_sites(state: State<'_, AppState>, project: String) -> Result<Vec<String>, String> {
    state.store.browser_sites(&project)
}

/// Adds a site the user typed (a host, or `*.` and a domain) to a project's
/// list, or says why it isn't one. Returns the list.
#[tauri::command]
fn add_browser_site(state: State<'_, AppState>, project: String, site: String) -> Result<Vec<String>, String> {
    let site = sites::clean_entry(&site)?;
    state.store.add_browser_site(&project, &site)?;
    state.store.browser_sites(&project)
}

/// Returns the list left.
#[tauri::command]
fn remove_browser_site(state: State<'_, AppState>, project: String, site: String) -> Result<Vec<String>, String> {
    state.store.remove_browser_site(&project, &site)?;
    state.store.browser_sites(&project)
}

/// The chat's git state for the git buttons in its info panel; None when it has none.
#[tauri::command]
async fn git_state(state: State<'_, AppState>, session_id: String) -> Result<Option<gitops::GitState>, String> {
    let sessions = state.sessions.clone();
    sessions.git_state(&session_id).await
}

/// One git button: commit, push, open a pull request, merge it, cancel a
/// clashing merge, or pull main.
#[tauri::command]
async fn git_action(
    state: State<'_, AppState>,
    session_id: String,
    action: sessions::GitAction,
    text: Option<String>,
    body: Option<String>,
) -> Result<sessions::GitOutcome, String> {
    let sessions = state.sessions.clone();
    sessions.git_action(&session_id, action, text, body).await
}

/// The chat's diff for the Changes view (uncommitted, branch, or one turn).
#[tauri::command]
async fn git_diff(
    state: State<'_, AppState>,
    session_id: String,
    scope: diff::DiffScope,
    single_file: Option<String>,
    whole_file: Option<bool>,
) -> Result<Option<diff::DiffResult>, String> {
    let sessions = state.sessions.clone();
    sessions.git_diff(&session_id, scope, single_file, whole_file.unwrap_or(false)).await
}

/// Reads a live file in the chat's repo folder for full-file editing.
#[tauri::command]
async fn diff_read_file(
    state: State<'_, AppState>,
    session_id: String,
    path: String,
    scope: diff::DiffScope,
) -> Result<diff::RepoFile, String> {
    let sessions = state.sessions.clone();
    sessions.diff_read_file(&session_id, path, scope).await
}

/// Writes a full file from the Changes view while the agent is idle.
#[tauri::command]
async fn diff_write_file(
    state: State<'_, AppState>,
    session_id: String,
    path: String,
    text: String,
    expected_mtime_ms: Option<u64>,
) -> Result<u64, String> {
    let sessions = state.sessions.clone();
    sessions.diff_write_file(&session_id, path, text, expected_mtime_ms).await
}

/// Patches one hunk in a live file from the Changes view while the agent is idle.
#[tauri::command]
async fn diff_patch_hunk(
    state: State<'_, AppState>,
    session_id: String,
    path: String,
    new_start: u32,
    old_line_count: u32,
    replacement_lines: Vec<String>,
    expected_mtime_ms: Option<u64>,
) -> Result<u64, String> {
    let sessions = state.sessions.clone();
    sessions
        .diff_patch_hunk(&session_id, path, new_start, old_line_count, replacement_lines, expected_mtime_ms)
        .await
}

/// The answer to an agent's request to start chats: "start" or "no".
#[tauri::command]
async fn choose_new_chats(
    state: State<'_, AppState>,
    session_id: String,
    request_id: String,
    choice: String,
) -> Result<(), String> {
    let sessions = state.sessions.clone();
    sessions.choose_new_chats(&session_id, &request_id, &choice).await
}

/// Gives a chat a new title.
/// A chat was opened: its pull requests may have been merged or closed since
/// it was last seen. Any change comes back as a `prs_changed` event.
#[tauri::command]
fn check_prs(state: State<'_, AppState>, session_id: String) {
    let sessions = state.sessions.clone();
    tauri::async_runtime::spawn(async move { sessions.check_prs(&session_id).await });
}

/// Pins a chat to the sidebar's pinned section, or unpins it.
#[tauri::command]
fn pin_chat(state: State<'_, AppState>, session_id: String, pinned: bool) -> Result<(), String> {
    state.store.set_chat_pinned(&session_id, pinned)
}

#[tauri::command]
fn rename_session(state: State<'_, AppState>, session_id: String, title: String) -> Result<(), String> {
    state.sessions.rename(&session_id, &title)
}

/// Labels a batch of subagents in chat info; the label arrives as an event.
#[tauri::command]
async fn title_batch(
    state: State<'_, AppState>,
    session_id: String,
    tool_id: String,
    ask: String,
    agents: Vec<String>,
) -> Result<(), String> {
    let sessions = state.sessions.clone();
    sessions.title_batch(&session_id, &tool_id, &ask, agents).await
}

#[tauri::command]
fn subscribe(state: State<'_, AppState>, on_event: Channel<Envelope>) {
    *state.channel.lock().unwrap() = Some(on_event);
}

const CONNECTED_AGENTS_KEY: &str = "connected_agents";

fn canonical_agents(list: &[String]) -> Vec<String> {
    agent::ALL
        .iter()
        .filter(|id| list.iter().any(|x| x == *id))
        .map(|id| (*id).to_string())
        .collect()
}

fn load_connected_agents(store: &Store) -> Option<Vec<String>> {
    let raw = store.setting(CONNECTED_AGENTS_KEY)?;
    let parsed: Vec<String> = serde_json::from_str(&raw).ok()?;
    Some(canonical_agents(&parsed))
}

fn save_connected_agents(store: &Store, list: &[String]) -> Result<Vec<String>, String> {
    let canonical = canonical_agents(list);
    let json = serde_json::to_string(&canonical).map_err(|e| e.to_string())?;
    store.set_setting(CONNECTED_AGENTS_KEY, &json)?;
    Ok(canonical)
}

fn setup_from_agents(agents: &Agents, connected: &[String]) -> SetupInfo {
    let connected = canonical_agents(connected);
    let path_for = |id: &str| {
        connected
            .iter()
            .any(|c| c == id)
            .then(|| agents.binary(id))
            .flatten()
    };
    let claude = path_for(agent::CLAUDE);
    let codex = path_for(agent::CODEX);
    let antigravity = path_for(agent::ANTIGRAVITY);
    let cursor = path_for(agent::CURSOR);
    let present: Vec<String> = agent::ALL
        .iter()
        .filter(|id| match **id {
            agent::CLAUDE => claude.is_some(),
            agent::CODEX => codex.is_some(),
            agent::ANTIGRAVITY => antigravity.is_some(),
            agent::CURSOR => cursor.is_some(),
            _ => false,
        })
        .map(|id| (*id).to_string())
        .collect();
    let shown = |p: Option<PathBuf>| p.map(|p| p.to_string_lossy().into_owned());
    SetupInfo {
        problem: (!connected.is_empty() && present.is_empty())
            .then(|| "None of your connected providers could be found. Check Providers in Settings.".into()),
        binary: shown(claude),
        cursor: shown(cursor),
        codex: shown(codex),
        antigravity: shown(antigravity),
        agents: present,
    }
}

#[tauri::command]
async fn check_setup(state: State<'_, AppState>, existing_user: Option<bool>) -> Result<SetupInfo, String> {
    let info = if let Some(saved) = load_connected_agents(&state.store) {
        tauri::async_runtime::spawn_blocking(move || locate::check_connected(&saved))
            .await
            .map_err(|e| e.to_string())?
    } else if crate::home::app_env_text("AUTOTEST_FOLDER").is_some() {
        tauri::async_runtime::spawn_blocking(locate::check_setup)
            .await
            .map_err(|e| e.to_string())?
    } else {
        let has_history = !state.store.sidebar().unwrap_or_default().is_empty()
            || !state.store.trash().unwrap_or_default().is_empty();
        if existing_user == Some(true) || has_history {
            let found = tauri::async_runtime::spawn_blocking(locate::check_setup)
                .await
                .map_err(|e| e.to_string())?;
            save_connected_agents(&state.store, &found.agents)?;
            found
        } else {
            save_connected_agents(&state.store, &[])?;
            SetupInfo {
                binary: None,
                cursor: None,
                codex: None,
                antigravity: None,
                agents: Vec::new(),
                problem: None,
            }
        }
    };
    state.agents.set_binary(agent::CLAUDE, info.binary.as_ref().map(PathBuf::from));
    state.agents.set_binary(agent::CURSOR, info.cursor.as_ref().map(PathBuf::from));
    state.agents.set_binary(agent::CODEX, info.codex.as_ref().map(PathBuf::from));
    state.agents.set_binary(agent::ANTIGRAVITY, info.antigravity.as_ref().map(PathBuf::from));
    Ok(info)
}

/// Connects a provider: verifies its CLI is installed, triggers browser sign-in
/// only if definitely signed out (`is_signed_in() == Some(false)`), persists it,
/// and returns updated `SetupInfo`.
#[tauri::command]
async fn connect_provider(state: State<'_, AppState>, agent: String) -> Result<SetupInfo, String> {
    if !agent::ALL.contains(&agent.as_str()) {
        return Err(format!("Unknown provider: {agent}"));
    }
    let id = agent.clone();
    let binary = tauri::async_runtime::spawn_blocking(move || locate::find_agent(&id))
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| locate::install_hint(&agent).to_string())?;

    let adapter = state
        .agents
        .adapter(&agent)
        .ok_or_else(|| format!("Unknown provider: {agent}"))?;
    let check_bin = binary.clone();
    let signed_in = tauri::async_runtime::spawn_blocking(move || adapter.is_signed_in(&check_bin))
        .await
        .map_err(|e| e.to_string())?;
    if signed_in == Some(false) {
        let sign_adapter = state
            .agents
            .adapter(&agent)
            .ok_or_else(|| format!("Unknown provider: {agent}"))?;
        let sign_bin = binary.clone();
        tauri::async_runtime::spawn_blocking(move || sign_adapter.sign_in(&sign_bin))
            .await
            .map_err(|e| e.to_string())??;
    }

    let mut connected = load_connected_agents(&state.store).unwrap_or_else(|| state.agents.installed());
    if !connected.iter().any(|c| c == &agent) {
        connected.push(agent.clone());
    }
    let saved = save_connected_agents(&state.store, &connected)?;
    state.agents.set_binary(&agent, Some(binary));
    Ok(setup_from_agents(&state.agents, &saved))
}

#[tauri::command]
async fn disconnect_provider(state: State<'_, AppState>, agent: String) -> Result<SetupInfo, String> {
    if !agent::ALL.contains(&agent.as_str()) {
        return Err(format!("Unknown provider: {agent}"));
    }
    let mut connected = load_connected_agents(&state.store).unwrap_or_else(|| state.agents.installed());
    connected.retain(|c| c != &agent);
    let saved = save_connected_agents(&state.store, &connected)?;
    state.agents.set_binary(&agent, None);
    Ok(setup_from_agents(&state.agents, &saved))
}

#[tauri::command]
async fn send_message(
    state: State<'_, AppState>,
    session_id: String,
    // The agent the chat runs on; a saved chat on another agent is handed
    // over to this one first (`switch_agent`).
    agent: Option<String>,
    project_path: String,
    mode: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    text: String,
    // Numbers of the chat's saved images to send with it.
    images: Option<Vec<u32>>,
    message_id: String,
    // Things the window tells the agent with this message; not shown or saved.
    app_notes: Option<Vec<String>>,
    // The doc the side panel shows, if it shows one.
    shown_doc: Option<String>,
) -> Result<(), String> {
    let project_path = PathBuf::from(project_path);
    if !project_path.is_dir() {
        return Err(format!("Not a folder: {}", project_path.display()));
    }
    let agent = agent.unwrap_or_else(|| agent::CLAUDE.to_string());

    // The manager is cloned so nothing borrowed from `state` is held while waiting.
    let sessions = state.sessions.clone();
    if let Some(doc) = shown_doc {
        sessions.lend_doc(&session_id, &agent, &project_path, Path::new(&doc));
    }
    sessions
        .send_message(&session_id, &agent, project_path, mode, model, effort, &text, &images.unwrap_or_default(), &message_id, &app_notes.unwrap_or_default())
        .await
}

/// Hands a chat whose plan waits to another agent, with the user's answer to
/// the plan: approved, the new agent builds it; sent back, it revises it.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn hand_over_plan(
    state: State<'_, AppState>,
    session_id: String,
    agent: String,
    project_path: String,
    mode: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    text: String,
    message_id: String,
    app_notes: Option<Vec<String>>,
    decision: Decision,
    // The plan as the user edited it.
    plan: Option<String>,
) -> Result<(), String> {
    let project_path = PathBuf::from(project_path);
    if !project_path.is_dir() {
        return Err(format!("Not a folder: {}", project_path.display()));
    }
    let sessions = state.sessions.clone();
    sessions
        .hand_over_plan(
            &session_id,
            &agent,
            project_path,
            mode,
            model,
            effort,
            &text,
            &message_id,
            &app_notes.unwrap_or_default(),
            sessions::PlanAnswer { decision, plan },
        )
        .await
}

/// Ask one of a chat's side chats something. Starts it as a copy of the chat
/// on its first question.
#[tauri::command]
async fn side_send(
    state: State<'_, AppState>,
    side_id: String,
    project_path: String,
    agent: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    text: String,
    message_id: String,
) -> Result<(), String> {
    // Side chats run on their chat's agent; `agent` is for a chat not saved yet.
    let project_path = PathBuf::from(project_path);
    if !project_path.is_dir() {
        return Err(format!("Not a folder: {}", project_path.display()));
    }
    state.side.send(&side_id, &project_path, agent.as_deref(), model, effort, &text, &message_id)
}

#[tauri::command]
fn side_withdraw_message(state: State<'_, AppState>, side_id: String, message_id: String) -> Result<(), String> {
    state.side.withdraw_message(&side_id, &message_id)
}

#[tauri::command]
fn side_interrupt(state: State<'_, AppState>, side_id: String) -> Result<(), String> {
    state.side.interrupt(&side_id)
}

/// End a side chat and forget it.
#[tauri::command]
async fn side_end(state: State<'_, AppState>, side_id: String) -> Result<(), String> {
    state.side.end(&side_id);
    Ok(())
}

/// Moves a side chat to the sidebar: it becomes a chat of its own, whose ID
/// comes back. `go_on`: its agent asked for this, so it carries on at once.
#[tauri::command]
async fn side_move(
    state: State<'_, AppState>,
    side_id: String,
    project_path: String,
    go_on: bool,
) -> Result<String, String> {
    state.sessions.adopt_side(&state.side, &side_id, Path::new(&project_path), go_on).await
}

/// The user's "not now" to a side chat's agent asking to become a chat.
#[tauri::command]
fn side_decline_move(state: State<'_, AppState>, side_id: String, request_id: String) -> Result<(), String> {
    state.side.decline_move(&side_id, &request_id)
}

/// A fresh window: end the side chats an earlier one left running.
#[tauri::command]
async fn side_end_all(state: State<'_, AppState>) -> Result<(), String> {
    state.side.end_all();
    Ok(())
}

#[tauri::command]
fn answer_approval(
    state: State<'_, AppState>,
    session_id: String,
    request_id: String,
    decision: Decision,
    message: Option<String>,
    answers: Option<BTreeMap<String, String>>,
    // A plan the user edited before approving it.
    plan: Option<String>,
) -> Result<(), String> {
    state
        .sessions
        .answer_approval(&session_id, &request_id, decision, message, answers, plan)
}


/// The app's own skills, for Settings.
#[tauri::command]
async fn list_skills(state: State<'_, AppState>) -> Result<Vec<skills::SkillInfo>, String> {
    let skills = state.sessions.skills().clone();
    tauri::async_runtime::spawn_blocking(move || skills.list()).await.map_err(|e| e.to_string())
}

/// Copies a skill in from a folder, a .zip or a .md file.
#[tauri::command]
async fn import_skill(state: State<'_, AppState>, path: String) -> Result<skills::SkillInfo, String> {
    let skills = state.sessions.skills().clone();
    tauri::async_runtime::spawn_blocking(move || skills.import(Path::new(&path)))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn remove_skill(state: State<'_, AppState>, name: String) -> Result<(), String> {
    let skills = state.sessions.skills().clone();
    tauri::async_runtime::spawn_blocking(move || skills.remove(&name))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn withdraw_message(state: State<'_, AppState>, session_id: String, message_id: String) -> Result<(), String> {
    state.sessions.withdraw_message(&session_id, &message_id)
}

#[tauri::command]
fn interrupt(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    state.sessions.interrupt(&session_id)
}

#[tauri::command]
fn set_mode(state: State<'_, AppState>, session_id: String, mode: String) -> Result<(), String> {
    state.sessions.set_mode(&session_id, &mode)
}

#[tauri::command]
fn set_model(state: State<'_, AppState>, session_id: String, model: String) -> Result<(), String> {
    state.sessions.set_model(&session_id, &model)
}

#[tauri::command]
fn set_effort(state: State<'_, AppState>, session_id: String, effort: String) -> Result<(), String> {
    state.sessions.set_effort(&session_id, &effort)
}

/// Keeps a pasted or dropped image for a chat. `data` is base64. When it was
/// shrunk to fit the agent's limits, `original` is the full-size one, kept for
/// looking at. Returns the image's number, which its `[image n]` word uses.
#[tauri::command]
async fn save_image(
    state: State<'_, AppState>,
    session_id: String,
    media_type: String,
    data: String,
    original: Option<OriginalImage>,
) -> Result<images::ImageRef, String> {
    let sessions = state.sessions.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let bytes = images::decode_base64(&data)?;
        let original = match &original {
            Some(o) => Some((o.media_type.as_str(), images::decode_base64(&o.data)?)),
            None => None,
        };
        let original = original.as_ref().map(|(t, b)| (*t, b.as_slice()));
        sessions.images().save_with_original(&session_id, &media_type, &bytes, original)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(serde::Deserialize)]
struct OriginalImage {
    media_type: String,
    data: String,
}

/// A chat's image as raw bytes, for looking at: the full-size original of a
/// shrunk paste.
#[tauri::command]
async fn read_image(state: State<'_, AppState>, session_id: String, n: u32) -> Result<tauri::ipc::Response, String> {
    let sessions = state.sessions.clone();
    let (bytes, _) = tauri::async_runtime::spawn_blocking(move || sessions.images().read_largest(&session_id, n))
        .await
        .map_err(|e| e.to_string())??;
    Ok(tauri::ipc::Response::new(bytes))
}

/// Image files a drop turns into `[image n]`, by extension.
const IMAGE_EXTENSIONS: [&str; 11] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "avif", "heic", "heif", "tif", "tiff"];
/// The largest image file read for the page; larger ones go as plain files.
const MAX_IMAGE_FILE: u64 = 45 * 1024 * 1024;

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

/// Image files a link in the chat opens in the app's image view: the kinds
/// the window can draw. Keep in step with `SHOWN_IMAGE` in src/lib/paths.ts.
const SHOWN_IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "svg"];

/// Video files a link in the chat opens in the app's media view.
/// Keep in step with `SHOWN_VIDEO` in src/lib/paths.ts.
const SHOWN_VIDEO_EXTENSIONS: [&str; 5] = ["mp4", "mov", "webm", "m4v", "ogv"];

/// Max bytes sent per open-ended HTTP Range response for local video streaming.
const VIDEO_CHUNK_BYTES: u64 = 4 * 1024 * 1024;

fn video_mime(path: &Path) -> &'static str {
    match extension(path).as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        _ => "application/octet-stream",
    }
}

/// Registers a local video file for the `tilde-media` streaming protocol and
/// returns its URL. Only video files on disk are accepted.
#[tauri::command]
fn open_shown_video(state: State<'_, AppState>, path: String) -> Result<String, String> {
    let file = PathBuf::from(&path);
    if !SHOWN_VIDEO_EXTENSIONS.contains(&extension(&file).as_str()) {
        return Err("That isn't a supported video file".to_string());
    }
    if !file.is_file() {
        return Err("It isn't there".to_string());
    }
    let token = uuid::Uuid::new_v4().simple().to_string();
    let mut media = state.media.lock().unwrap();
    if media.len() >= 64 {
        media.clear();
    }
    media.insert(token.clone(), file);
    #[cfg(windows)]
    let url = format!("http://tilde-media.localhost/{token}");
    #[cfg(not(windows))]
    let url = format!("tilde-media://localhost/{token}");
    Ok(url)
}

/// Serves registered local video files with HTTP Range (`206 Partial Content`)
/// support so WebKit and WebView2 can seek and play large files without
/// buffering the entire file into memory.
fn serve_media(path: &Path, range_header: Option<&str>) -> tauri::http::Response<Vec<u8>> {
    let bad = |status: tauri::http::StatusCode, msg: &str| {
        tauri::http::Response::builder()
            .status(status)
            .header("Content-Type", "text/plain")
            .body(msg.as_bytes().to_vec())
            .unwrap()
    };
    let Ok(mut file) = std::fs::File::open(path) else {
        return bad(tauri::http::StatusCode::NOT_FOUND, "Not found");
    };
    let Ok(meta) = file.metadata() else {
        return bad(tauri::http::StatusCode::INTERNAL_SERVER_ERROR, "Metadata error");
    };
    let total = meta.len();
    let mime = video_mime(path);
    if total == 0 {
        return tauri::http::Response::builder()
            .status(tauri::http::StatusCode::OK)
            .header("Content-Type", mime)
            .header("Accept-Ranges", "bytes")
            .header("Content-Length", "0")
            .body(Vec::new())
            .unwrap();
    }
    if let Some(spec) = range_header.and_then(|h| h.strip_prefix("bytes=")) {
        let first = spec.split(',').next().unwrap_or("").trim();
        let Some((s, e)) = first.split_once('-') else {
            return bad(tauri::http::StatusCode::RANGE_NOT_SATISFIABLE, "Invalid range");
        };
        let (start, end) = if s.is_empty() {
            let suffix = e.parse::<u64>().unwrap_or(0);
            if suffix == 0 {
                return bad(tauri::http::StatusCode::RANGE_NOT_SATISFIABLE, "Invalid range");
            }
            (total.saturating_sub(suffix), total - 1)
        } else {
            let Ok(start) = s.parse::<u64>() else {
                return bad(tauri::http::StatusCode::RANGE_NOT_SATISFIABLE, "Invalid range");
            };
            if start >= total {
                return tauri::http::Response::builder()
                    .status(tauri::http::StatusCode::RANGE_NOT_SATISFIABLE)
                    .header("Content-Range", format!("bytes */{total}"))
                    .body(Vec::new())
                    .unwrap();
            }
            let end = if e.is_empty() {
                (start + VIDEO_CHUNK_BYTES - 1).min(total - 1)
            } else {
                e.parse::<u64>().unwrap_or(total - 1).min(total - 1)
            };
            (start, end)
        };
        if start > end {
            return bad(tauri::http::StatusCode::RANGE_NOT_SATISFIABLE, "Invalid range");
        }
        let count = (end - start + 1) as usize;
        let mut buf = vec![0u8; count];
        if file.seek(SeekFrom::Start(start)).is_err() || file.read_exact(&mut buf).is_err() {
            return bad(tauri::http::StatusCode::INTERNAL_SERVER_ERROR, "Read error");
        }
        return tauri::http::Response::builder()
            .status(tauri::http::StatusCode::PARTIAL_CONTENT)
            .header("Content-Type", mime)
            .header("Accept-Ranges", "bytes")
            .header("Content-Range", format!("bytes {start}-{end}/{total}"))
            .header("Content-Length", count.to_string())
            .body(buf)
            .unwrap();
    }
    let count = total.min(VIDEO_CHUNK_BYTES) as usize;
    let mut buf = vec![0u8; count];
    if file.read_exact(&mut buf).is_err() {
        return bad(tauri::http::StatusCode::INTERNAL_SERVER_ERROR, "Read error");
    }
    let status = if (count as u64) < total {
        tauri::http::StatusCode::PARTIAL_CONTENT
    } else {
        tauri::http::StatusCode::OK
    };
    let mut builder = tauri::http::Response::builder()
        .status(status)
        .header("Content-Type", mime)
        .header("Accept-Ranges", "bytes")
        .header("Content-Length", count.to_string());
    if (count as u64) < total {
        builder = builder.header("Content-Range", format!("bytes 0-{}/{total}", count - 1));
    }
    builder.body(buf).unwrap()
}

/// A dropped image file's bytes. Only image files, and only up to a size.
fn read_image_file_at(path: &Path) -> Result<Vec<u8>, String> {
    read_image_at(path, &IMAGE_EXTENSIONS)
}

/// An image file's bytes, if its extension is one of `kinds` and it isn't too large.
fn read_image_at(path: &Path, kinds: &[&str]) -> Result<Vec<u8>, String> {
    if !kinds.contains(&extension(path).as_str()) {
        return Err("That isn't an image file".to_string());
    }
    if !path.is_file() {
        return Err("It isn't there".to_string());
    }
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_IMAGE_FILE {
        return Err("That image is too large".to_string());
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

/// A dropped image file as raw bytes, for the page to shrink and keep as `[image n]`.
#[tauri::command]
async fn read_image_file(path: String) -> Result<tauri::ipc::Response, String> {
    let bytes = tauri::async_runtime::spawn_blocking(move || read_image_file_at(Path::new(&path)))
        .await
        .map_err(|e| e.to_string())??;
    Ok(tauri::ipc::Response::new(bytes))
}

/// A linked image file's bytes, for the image view.
#[tauri::command]
async fn read_shown_image(path: String) -> Result<tauri::ipc::Response, String> {
    let bytes = tauri::async_runtime::spawn_blocking(move || read_image_at(Path::new(&path), &SHOWN_IMAGE_EXTENSIONS))
        .await
        .map_err(|e| e.to_string())??;
    Ok(tauri::ipc::Response::new(bytes))
}

/// "folder" or "file" (also for a path that isn't there).
#[tauri::command]
fn file_kind(path: String) -> &'static str {
    if Path::new(&path).is_dir() { "folder" } else { "file" }
}

/// Whether clicking a file's word should show it in its folder instead of
/// opening it: folders (apps are folders on the Mac) and anything that would
/// run. A click must never run something.
fn only_reveal(path: &Path) -> bool {
    if path.is_dir() {
        return true;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).map(|m| m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        // Everything Windows runs on a double-click, not only programs.
        [
            "exe", "bat", "cmd", "com", "msi", "msp", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "lnk",
            "scr", "pif", "cpl", "msc", "jar", "reg", "appref-ms", "application", "url", "inf", "scf",
        ]
        .contains(&extension(path).as_str())
    }
}

/// The app's version and what it runs on, as the log and a bug report say it.
fn about(app: &tauri::AppHandle) -> String {
    format!("Tilde {} · {} {}", app.package_info().version, std::env::consts::OS, std::env::consts::ARCH)
}

/// A line for the log from the window: a command that failed or an error in
/// its own code.
#[tauri::command]
fn log_ui(level: String, message: String) {
    log::write(log::Level::named(&level), "ui", &message);
}

/// How much a bug report takes from the log and from the chat.
const REPORT_LOG_LINES: usize = 300;
const REPORT_CHAT_EVENTS: usize = 60;

/// A bug report as text, for the clipboard: the app's details, the end of
/// the log, and the end of the chat that is open (if one is).
#[tauri::command]
async fn bug_report(app: tauri::AppHandle, state: State<'_, AppState>, session_id: Option<String>) -> Result<String, String> {
    let header = format!("{} · {}", about(&app), chrono::Local::now().format("%Y-%m-%d %H:%M:%S %:z"));
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        let chat = session_id.and_then(|id| store.session(&id).ok().flatten()).map(|row| log::ReportChat {
            events: store.recent_events(&row.id, REPORT_CHAT_EVENTS).unwrap_or_default(),
            id: row.id,
            agent: row.agent,
            model: row.model,
            mode: row.mode,
        });
        log::report(&header, &log::tail(REPORT_LOG_LINES), chat.as_ref())
    })
    .await
    .map_err(|e| e.to_string())
}

/// Opens the folder the log files are in.
#[tauri::command]
fn show_logs(app: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let dir = log::dir().ok_or("there is no log yet")?;
    app.opener().open_path(dir.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

/// Opens a dropped file in its own app, or shows it in its folder when
/// opening would run it.
#[tauri::command]
fn open_file(app: tauri::AppHandle, path: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let at = Path::new(&path);
    if !at.exists() {
        return Err(format!("{path} isn't there any more"));
    }
    if only_reveal(at) {
        app.opener().reveal_item_in_dir(at).map_err(|e| e.to_string())
    } else {
        app.opener().open_path(path, None::<&str>).map_err(|e| e.to_string())
    }
}

/// Paths of the files on the system clipboard, as copied in Finder or
/// Explorer. Empty when it holds something else.
#[tauri::command]
async fn clipboard_files() -> Vec<String> {
    tauri::async_runtime::spawn_blocking(|| {
        arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.get().file_list())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|path| path.to_str().map(str::to_owned))
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// The address the side panel's frame loads an HTML doc from (`pages.rs`).
#[tauri::command]
async fn open_page(path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || pages::open(Path::new(&path)))
        .await
        .map_err(|e| e.to_string())?
}

/// A doc's text, for a tab in the side panel.
#[tauri::command]
async fn read_doc(state: State<'_, AppState>, path: String) -> Result<String, String> {
    let docs = state.docs.clone();
    tauri::async_runtime::spawn_blocking(move || docs.read(Path::new(&path)))
        .await
        .map_err(|e| e.to_string())?
}

/// Saves the user's edit to a markdown file shown in the side panel.
#[tauri::command]
async fn write_doc(state: State<'_, AppState>, path: String, text: String) -> Result<(), String> {
    let docs = state.docs.clone();
    tauri::async_runtime::spawn_blocking(move || docs.write(Path::new(&path), &text))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn save_doc_image(state: State<'_, AppState>, path: String, src: String, data: String) -> Result<(), String> {
    let docs = state.docs.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if data.len() as u64 > MAX_IMAGE_FILE.div_ceil(3) * 4 {
            return Err("That image is too large.".into());
        }
        docs.save_image(Path::new(&path), &src, &images::decode_base64(&data)?)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The user's working preferences file as it is, for Settings; "" when there
/// is none yet.
#[tauri::command]
async fn read_preferences(state: State<'_, AppState>) -> Result<String, String> {
    let home = state.sessions.home().clone();
    tauri::async_runtime::spawn_blocking(move || home.read_preferences())
        .await
        .map_err(|e| e.to_string())?
}

/// Saves the user's edit to the preferences file from Settings.
#[tauri::command]
async fn write_preferences(state: State<'_, AppState>, text: String) -> Result<(), String> {
    let home = state.sessions.home().clone();
    tauri::async_runtime::spawn_blocking(move || home.save_preferences(&text))
        .await
        .map_err(|e| e.to_string())?
}

/// The chat's folder and the project's docs folder: the places the docs menu
/// shows. `project` is the project's main folder, never a worktree, so every
/// chat of it shares the docs, and a chat not sent yet still sees them.
fn doc_places(sessions: &SessionManager, chat_id: &str, project: &str) -> Result<docs::Places, String> {
    Ok(docs::Places { chat: sessions.notes().folder(chat_id)?, project: sessions.home().project_docs(project) })
}

/// A doc's file name, as its pin is kept.
fn doc_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// A doc moved or was renamed: noted in the chat's history (once the chat
/// exists), so its tab and old tool calls follow, and the panel may save to
/// the new path, not the old one.
fn doc_moved(state: &DocState, chat_id: &str, from: &str, to: &str) -> Result<(), String> {
    if state.store.session(chat_id)?.is_some() {
        state.sessions.doc_saved(chat_id, from, to);
    }
    state.docs.forget(Path::new(from));
    state.docs.read(Path::new(to)).map(|_| ())
}

/// A project doc moved or was renamed: `doc_moved` for the chat that did
/// it, and every other chat whose history names it hears of it too, so its
/// tab and old tool calls follow when it is next opened (and at once, if it
/// is open in the window).
fn shared_doc_moved(state: &DocState, chat_id: &str, from: &str, to: &str) -> Result<(), String> {
    doc_moved(state, chat_id, from, to)?;
    match state.store.sessions_naming(from) {
        Ok(others) => {
            for other in others.iter().filter(|id| *id != chat_id) {
                state.sessions.doc_saved(other, from, to);
            }
        }
        Err(e) => crate::log_warn!("docs", "couldn't tell other chats {from} moved: {e}"),
    }
    Ok(())
}

/// What the doc commands use, off the main thread.
struct DocState {
    sessions: SessionManager,
    store: Arc<Store>,
    docs: Arc<docs::Docs>,
}

impl DocState {
    fn of(state: &AppState) -> Self {
        Self { sessions: state.sessions.clone(), store: state.store.clone(), docs: state.docs.clone() }
    }
}

/// Moves a doc from the chat's folder into the project's docs folder, which
/// is in the app's home folder, not the repo. Returns the new path, which the
/// panel may then save to like any doc it shows.
#[tauri::command]
async fn save_doc_to_project(state: State<'_, AppState>, chat_id: String, path: String, project: String) -> Result<String, String> {
    let state = DocState::of(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let places = doc_places(&state.sessions, &chat_id, &project)?;
        let saved = docs::save_to_project(&places.chat, Path::new(&path), &places.project)?.display().to_string();
        doc_moved(&state, &chat_id, &path, &saved)?;
        Ok(saved)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The docs menu's lists: the chat's docs and the project's, newest first.
#[tauri::command]
async fn list_docs(state: State<'_, AppState>, chat_id: String, project: String) -> Result<docs::DocLists, String> {
    let state = DocState::of(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let mut lists = docs::lists(&doc_places(&state.sessions, &chat_id, &project)?);
        let pinned = state.store.pinned_docs(&project)?;
        for doc in &mut lists.project {
            doc.pinned = pinned.contains(&doc.name);
        }
        Ok(lists)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Starts a doc for the user: `untitled.md` in the chat's folder, or in the
/// project's docs folder when `group` is "project". Returns its path.
#[tauri::command]
async fn create_doc(state: State<'_, AppState>, chat_id: String, project: String, group: String) -> Result<String, String> {
    let state = DocState::of(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let places = doc_places(&state.sessions, &chat_id, &project)?;
        let made = docs::create(if group == "project" { &places.project } else { &places.chat })?;
        state.docs.read(&made)?;
        Ok(made.display().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Names an untitled doc's file after its title, once (`docs::name_once`),
/// noted like a rename. Returns the path now (the same one if unchanged).
#[tauri::command]
async fn name_doc(state: State<'_, AppState>, chat_id: String, project: String, path: String, title: String) -> Result<String, String> {
    let state = DocState::of(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let places = doc_places(&state.sessions, &chat_id, &project)?;
        let shared = docs::in_project(Path::new(&path), &places)?;
        let Some(named) = docs::name_once(Path::new(&path), &title, &places)? else {
            return Ok(path);
        };
        let named = named.display().to_string();
        if shared {
            state.store.rename_pinned_doc(&project, &doc_name(&path), &doc_name(&named))?;
            shared_doc_moved(&state, &chat_id, &path, &named)?;
        } else {
            doc_moved(&state, &chat_id, &path, &named)?;
        }
        Ok(named)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Removes an untitled doc nothing was written in, when its tab closes.
/// Whether it was removed; any other doc is left as it is.
#[tauri::command]
async fn discard_doc(state: State<'_, AppState>, chat_id: String, project: String, path: String) -> Result<bool, String> {
    let state = DocState::of(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let places = doc_places(&state.sessions, &chat_id, &project)?;
        let shared = docs::in_project(Path::new(&path), &places)?;
        let gone = docs::discard_empty(Path::new(&path), &places)?;
        if gone {
            state.docs.forget(Path::new(&path));
            if shared {
                state.store.unpin_doc(&project, &doc_name(&path))?;
            }
        }
        Ok(gone)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Pins a doc to the sidebar's pinned section. A doc of the chat's is
/// saved to the project first. Returns its path now.
#[tauri::command]
async fn pin_doc(state: State<'_, AppState>, chat_id: String, project: String, path: String) -> Result<String, String> {
    let state = DocState::of(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let places = doc_places(&state.sessions, &chat_id, &project)?;
        let mut at = path.clone();
        if !docs::in_project(Path::new(&path), &places)? {
            at = docs::save_to_project(&places.chat, Path::new(&path), &places.project)?.display().to_string();
            doc_moved(&state, &chat_id, &path, &at)?;
        }
        state.store.pin_doc(&project, &doc_name(&at))?;
        Ok(at)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Unpins a project doc. The doc itself stays.
#[tauri::command]
async fn unpin_doc(state: State<'_, AppState>, project: String, path: String) -> Result<(), String> {
    let store = state.store.clone();
    tauri::async_runtime::spawn_blocking(move || store.unpin_doc(&project, &doc_name(&path)))
        .await
        .map_err(|e| e.to_string())?
}

/// A pinned doc with the project it belongs to (its main folder).
#[derive(serde::Serialize)]
struct PinnedDoc {
    project: String,
    #[serde(flatten)]
    doc: docs::DocEntry,
}

/// Every project's pinned docs, in the order pinned, for the sidebar. A pin
/// whose doc is gone is dropped.
#[tauri::command]
async fn all_pinned_docs(state: State<'_, AppState>) -> Result<Vec<PinnedDoc>, String> {
    let state = DocState::of(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let mut pinned = Vec::new();
        for (project, name) in state.store.all_pinned_docs()? {
            match docs::entry(&state.sessions.home().project_docs(&project).join(&name)) {
                Some(doc) => pinned.push(PinnedDoc { project, doc: docs::DocEntry { pinned: true, ..doc } }),
                None => state.store.unpin_doc(&project, &name)?,
            }
        }
        Ok(pinned)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The chat's own folder as it is now. It moves under the project when the
/// chat's first message makes the chat, and docs started before go with it.
#[tauri::command]
async fn chat_folder(state: State<'_, AppState>, chat_id: String) -> Result<String, String> {
    Ok(state.sessions.notes().folder(&chat_id)?.display().to_string())
}

/// Renames a doc in the chat's folder or the project's docs folder. Noted in
/// the chat's history as a move, like a save to the project, so its tab and
/// old tool calls follow. Returns the new path (the same one if unchanged).
#[tauri::command]
async fn rename_doc(state: State<'_, AppState>, chat_id: String, project: String, path: String, name: String) -> Result<String, String> {
    let state = DocState::of(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let places = doc_places(&state.sessions, &chat_id, &project)?;
        let shared = docs::in_project(Path::new(&path), &places)?;
        let Some(renamed) = docs::rename(Path::new(&path), &name, &places)? else {
            return Ok(path);
        };
        let renamed = renamed.display().to_string();
        if shared {
            state.store.rename_pinned_doc(&project, &doc_name(&path), &doc_name(&renamed))?;
            shared_doc_moved(&state, &chat_id, &path, &renamed)?;
        } else {
            doc_moved(&state, &chat_id, &path, &renamed)?;
        }
        Ok(renamed)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Moves a project doc into the chat's folder: the way back from
/// `save_doc_to_project`, noted in the chat's history the same way. A pinned
/// doc is unpinned. Returns the new path.
#[tauri::command]
async fn move_doc_to_chat(state: State<'_, AppState>, chat_id: String, project: String, path: String) -> Result<String, String> {
    let state = DocState::of(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let moved = docs::move_to_chat(Path::new(&path), &doc_places(&state.sessions, &chat_id, &project)?)?;
        let moved = moved.display().to_string();
        state.store.unpin_doc(&project, &doc_name(&path))?;
        shared_doc_moved(&state, &chat_id, &path, &moved)?;
        Ok(moved)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Moves a doc in the chat's folder or the project's docs folder to the
/// Trash. A pinned doc is unpinned.
#[tauri::command]
async fn delete_doc(state: State<'_, AppState>, chat_id: String, project: String, path: String) -> Result<(), String> {
    let state = DocState::of(&state);
    tauri::async_runtime::spawn_blocking(move || {
        let places = doc_places(&state.sessions, &chat_id, &project)?;
        let shared = docs::in_project(Path::new(&path), &places)?;
        docs::delete(Path::new(&path), &places)?;
        state.docs.forget(Path::new(&path));
        if shared {
            state.store.unpin_doc(&project, &doc_name(&path))?;
        }
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The user typed an address in a chat's browser: into `tab`, else the tab
/// on show, else a new tab.
#[tauri::command]
async fn browser_navigate(state: State<'_, AppState>, chat_id: String, tab: Option<String>, url: String) -> Result<(), String> {
    let browsers = state.browsers.clone();
    browsers.navigate(&chat_id, tab.as_deref(), &url).await
}

#[tauri::command]
async fn browser_reload(state: State<'_, AppState>, chat_id: String, tab: String) -> Result<(), String> {
    let browsers = state.browsers.clone();
    browsers.reload(&chat_id, &tab).await
}

#[tauri::command]
async fn browser_resize(
    state: State<'_, AppState>,
    chat_id: String,
    tab: Option<String>,
    width: Option<f64>,
    height: Option<f64>,
    mobile: Option<bool>,
) -> Result<(), String> {
    let browsers = state.browsers.clone();
    browsers.user_resize(&chat_id, tab.as_deref(), width, height, mobile).await
}

#[tauri::command]
async fn browser_snapshot(state: State<'_, AppState>, chat_id: String) -> Result<Option<browser::ViewSnapshot>, String> {
    let browsers = state.browsers.clone();
    Ok(browsers.view_snapshot(&chat_id).await)
}

/// A new empty tab in a chat's browser, shown. Returns its id.
#[tauri::command]
fn browser_new_tab(state: State<'_, AppState>, chat_id: String) -> String {
    state.browsers.new_tab(&chat_id)
}

#[tauri::command]
fn browser_pick(state: State<'_, AppState>, chat_id: String, tab: String) -> Result<(), String> {
    state.browsers.pick(&chat_id, &tab)
}

/// A tab dragged to place `to` in its row.
#[tauri::command]
fn browser_move(state: State<'_, AppState>, chat_id: String, tab: String, to: usize) -> Result<(), String> {
    state.browsers.move_tab(&chat_id, &tab, to)
}

#[tauri::command]
fn browser_close_tab(state: State<'_, AppState>, chat_id: String, tab: String) -> Result<(), String> {
    state.browsers.close_tab(&chat_id, &tab)
}

/// Where the side panel's body is, in the window's logical pixels, and whether
/// the chat's browser should show there (otherwise it is parked out of sight).
#[tauri::command]
fn browser_place(state: State<'_, AppState>, chat_id: String, rect: browser::Rect, visible: bool) {
    state.browsers.place(&chat_id, rect, visible);
}

#[tauri::command]
fn browser_close(state: State<'_, AppState>, chat_id: String) {
    state.browsers.close(&chat_id);
}

/// A chat's browser tabs and the one on show: for a chat the window loads later.
#[derive(serde::Serialize)]
struct BrowserTabs {
    tabs: Vec<events::BrowserTab>,
    shown: Option<String>,
}

#[tauri::command]
fn browser_current(state: State<'_, AppState>, chat_id: String) -> BrowserTabs {
    let (tabs, shown) = state.browsers.current(&chat_id);
    BrowserTabs { tabs, shown }
}

/// Find in the chat's active browser tab ("search", "show" or "clear").
#[tauri::command]
async fn browser_find(
    state: State<'_, AppState>,
    chat_id: String,
    op: String,
    query: Option<String>,
    index: Option<usize>,
) -> Result<usize, String> {
    let browsers = state.browsers.clone();
    browsers.find(&chat_id, &op, query.as_deref(), index).await
}

/// Triggers macOS native undo/redo (`undo:` / `redo:`) on the active first
/// responder (for `<input>`, `<textarea>`, and `contenteditable` fields).
#[tauri::command]
fn native_edit(app: tauri::AppHandle, action: String) {
    #[cfg(target_os = "macos")]
    {
        let _ = app.run_on_main_thread(move || browser::send_edit_action(&action));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, action);
}

/// A project's terminal tabs, in order.
#[tauri::command]
fn terminal_tabs(state: State<'_, AppState>, project: String) -> Vec<TabInfo> {
    state.terminals.tabs(&project)
}

/// Opens a terminal tab in the project's main folder, or in a chat's worktree
/// folder (named `label` when nothing runs in it).
#[tauri::command]
async fn terminal_new(
    state: State<'_, AppState>,
    project: String,
    worktree: Option<String>,
    label: Option<String>,
    cols: u16,
    rows: u16,
) -> Result<TabInfo, String> {
    let terminals = state.terminals.clone();
    tauri::async_runtime::spawn_blocking(move || terminals.open(&project, worktree, label, cols, rows))
        .await
        .map_err(|e| e.to_string())?
}

/// Where a tab's output goes. Returns everything kept so far (raw, with its
/// size marks); what comes next goes to `on_data`.
#[tauri::command]
fn terminal_attach(
    state: State<'_, AppState>,
    tab: String,
    on_data: Channel<InvokeResponseBody>,
) -> Result<tauri::ipc::Response, String> {
    state.terminals.attach(&tab, on_data).map(tauri::ipc::Response::new)
}

/// What the user typed in a tab. Starts a fresh shell in a closed one.
#[tauri::command]
async fn terminal_write(state: State<'_, AppState>, tab: String, data: String) -> Result<(), String> {
    let terminals = state.terminals.clone();
    tauri::async_runtime::spawn_blocking(move || terminals.write(&tab, &data))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn terminal_resize(state: State<'_, AppState>, tab: String, cols: u16, rows: u16) -> Result<(), String> {
    state.terminals.resize(&tab, cols, rows)
}

/// Which tab is on screen, if any.
#[tauri::command]
fn terminal_place(state: State<'_, AppState>, tab: Option<String>, visible: bool) {
    state.terminals.place(tab, visible);
}

/// What runs in a tab besides its shell, for asking before closing it.
#[tauri::command]
async fn terminal_running(state: State<'_, AppState>, tab: String) -> Result<Option<String>, String> {
    let terminals = state.terminals.clone();
    tauri::async_runtime::spawn_blocking(move || terminals.running(&tab))
        .await
        .map_err(|e| e.to_string())
}

/// A tab dragged to place `to` among its project's tabs.
#[tauri::command]
fn terminal_move(state: State<'_, AppState>, tab: String, to: usize) {
    state.terminals.move_tab(&tab, to);
}

#[tauri::command]
fn terminal_close(state: State<'_, AppState>, tab: String) {
    state.terminals.close(&tab);
}

/// A tab's output as plain text, as the agent reads it. For the self-test.
#[tauri::command]
fn terminal_text(state: State<'_, AppState>, tab: String, lines: usize) -> Result<String, String> {
    state.terminals.text(&tab, lines)
}

/// How long after launch background upkeep (worktree sweep, pull request
/// checks) waits, so it doesn't compete with the window's first paint.
const SETTLE: std::time::Duration = std::time::Duration::from_secs(10);

/// When the app started.
fn launched() -> std::time::Instant {
    static AT: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *AT.get_or_init(std::time::Instant::now)
}

/// Closes the window: Cmd+W outside a terminal, as the default menu did.
#[tauri::command]
fn close_window(window: tauri::Window) -> Result<(), String> {
    window.close().map_err(|e| e.to_string())
}

/// Colours Windows' title bar like the theme ("#rrggbb"), so it reads as part
/// of the window instead of a system-grey strip. Windows 11 only; older
/// Windows keeps its own bar (the dark-mode switch still applies on 10).
/// A Mac draws into its title bar already, so there it does nothing.
#[tauri::command]
fn title_bar(window: tauri::Window, bg: String, fg: String, dark: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Graphics::Dwm::{
            DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
        };
        // COLORREF is 0x00BBGGRR.
        let colorref = |hex: &str| -> Option<u32> {
            let v = u32::from_str_radix(hex.strip_prefix('#')?.get(..6)?, 16).ok()?;
            Some(((v & 0xff) << 16) | (v & 0xff00) | ((v >> 16) & 0xff))
        };
        let hwnd = window.hwnd().map_err(|e| e.to_string())?.0;
        let set = |attr: i32, value: u32| {
            // SAFETY: a valid window handle and a 4-byte value of the size given.
            unsafe { DwmSetWindowAttribute(hwnd, attr as u32, (&value as *const u32).cast(), 4) };
        };
        set(DWMWA_USE_IMMERSIVE_DARK_MODE, dark as u32);
        if let Some(c) = colorref(&bg) {
            set(DWMWA_CAPTION_COLOR, c);
        }
        if let Some(c) = colorref(&fg) {
            set(DWMWA_TEXT_COLOR, c);
        }
    }
    #[cfg(not(windows))]
    let _ = (window, bg, fg, dark);
    Ok(())
}

/// Whether the app was built for working on it (`npm run tauri dev`). The
/// window then puts hazard stripes on the icon, so it is told apart from the
/// real app in the Dock.
#[tauri::command]
fn dev_build() -> bool {
    cfg!(debug_assertions)
}

/// Shows a picture (a PNG, base64) as the app's Dock icon while it runs, and
/// saves it for the Dock tile plugin so the picked icon stays in the Dock even
/// after the app quits. Dev builds keep their hazard-striped runtime icon only
/// so they never overwrite the release app's saved icon.
#[tauri::command]
fn set_app_icon(app: tauri::AppHandle, state: State<'_, AppState>, png: String, is_default: Option<bool>) -> Result<(), String> {
    let bytes = images::decode_base64(&png)?;
    #[cfg(target_os = "macos")]
    {
        if !cfg!(debug_assertions) {
            let icon_path = state.sessions.home().root().join("dock-icon.png");
            if is_default == Some(true) {
                match std::fs::remove_file(&icon_path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.to_string()),
                }
            } else {
                if let Some(parent) = icon_path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let tmp = icon_path.with_file_name(".dock-icon.png.tmp");
                std::fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
                if let Err(e) = std::fs::rename(&tmp, &icon_path) {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e.to_string());
                }
            }
        }
        app.run_on_main_thread(move || {
            use objc2::runtime::AnyObject;
            use objc2::{AnyThread, msg_send};
            use objc2_app_kit::{NSApplication, NSImage};
            use objc2_foundation::{NSData, NSString};
            // SAFETY: this runs on the main thread.
            let mtm = unsafe { objc2::MainThreadMarker::new_unchecked() };
            if let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&bytes)) {
                // SAFETY: a picture that loaded.
                unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
            }
            if !cfg!(debug_assertions) {
                unsafe {
                    let center: *mut AnyObject = msg_send![objc2::class!(NSDistributedNotificationCenter), defaultCenter];
                    if !center.is_null() {
                        let name = NSString::from_str("com.tailaiying.tilde.iconChanged");
                        let nil: *const AnyObject = std::ptr::null();
                        let _: () = msg_send![
                            center,
                            postNotificationName: &*name,
                            object: nil,
                            userInfo: nil,
                            deliverImmediately: true
                        ];
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (app, state, bytes, is_default);
    Ok(())
}

/// The models an agent offers (Claude Code if none is named). Starts a
/// short-lived agent process, so it runs off the main thread: about 7 seconds
/// for Claude Code; for Cursor a few seconds plus about one per model named in
/// `efforts_for` (whose effort levels are read). The window shows the last
/// list meanwhile.
#[tauri::command]
async fn list_models(
    state: State<'_, AppState>,
    agent: Option<String>,
    efforts_for: Option<Vec<String>>,
) -> Result<Vec<ModelInfo>, String> {
    let (adapter, binary) = state.agents.get(agent.as_deref().unwrap_or(agent::CLAUDE))?;
    tauri::async_runtime::spawn_blocking(move || adapter.list_models(&binary, efforts_for.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

/// The slash commands an agent (Claude Code if none is named) takes in a
/// folder, as it reports them, merged with skills installed on disk.
#[tauri::command]
async fn list_commands(
    state: State<'_, AppState>,
    agent: Option<String>,
    folder: String,
) -> Result<Vec<CommandInfo>, String> {
    let agent_id = agent.as_deref().unwrap_or(agent::CLAUDE).to_string();
    let (adapter, binary) = state.agents.get(&agent_id)?;
    tauri::async_runtime::spawn_blocking(move || {
        let path = Path::new(&folder);
        let mut commands = adapter.list_commands(&binary, path)?;
        skills::merge_installed(&mut commands, skills::discover_installed(&agent_id, path));
        Ok(commands)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Skills installed in the project or user skill folders (fast local scan, no CLI).
#[tauri::command]
fn list_installed_skills(agent: Option<String>, folder: String) -> Vec<CommandInfo> {
    let agent_id = agent.as_deref().unwrap_or(agent::CLAUDE);
    skills::discover_installed(agent_id, Path::new(&folder))
}

/// Runs an agent's own sign-in (Claude Code if none is named), which opens
/// the browser. Waits until the user is done there, up to a few minutes.
#[tauri::command]
async fn sign_in(state: State<'_, AppState>, agent: Option<String>) -> Result<(), String> {
    let (adapter, binary) = state.agents.get(agent.as_deref().unwrap_or(agent::CLAUDE))?;
    tauri::async_runtime::spawn_blocking(move || adapter.sign_in(&binary))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn close_session(state: State<'_, AppState>, session_id: String) {
    if side_chat::chat_of(&session_id).is_ok() {
        state.side.close(&session_id);
    } else {
        state.sessions.close(&session_id);
    }
}

/// Self-test settings, read from the environment. Used to smoke-test and measure
/// the real window without a person typing:
///   TILDE_AUTOTEST_FOLDER    folder to chat in (turns the self-test on)
///   TILDE_AUTOTEST_MESSAGES  JSON array of messages (optional)
///   TILDE_AUTOTEST_REPORT    file the window writes its transcript to
///   TILDE_AUTOTEST_THEME     theme id to show (optional, not saved)
///   TILDE_AUTOTEST_SIZE      compact, regular or roomy (optional, not saved)
///   TILDE_AUTOTEST_MODEL     model to start on (optional, not saved)
/// Messages starting with `@` steer the test; see `runSelfTest` in App.svelte.
/// Every name here is also read with the old `HARNESS_` prefix (`home::app_env`).
/// More variables help tests without touching real data:
///   TILDE_DATA_DIR           where the saved chats live (default: the app data folder)
///   TILDE_HOME               where chats' folders and projects' docs live (default: ~/.tilde;
///                              with TILDE_DATA_DIR set and this not, a `home` folder inside that)
///   TILDE_IDLE_SECONDS       idle time before a chat's process is closed
///   TILDE_WORKTREE_IDLE_SECONDS  time without a message before a worktree is put away
///   TILDE_TRASH_SECONDS      how long put-away branches and trashed chats are kept
///   TILDE_GH                 a program to use in place of GitHub's `gh`
///   TILDE_{CLAUDE,CURSOR,CODEX,ANTIGRAVITY}_PATH  an agent's program, in place of the one found
///   TILDE_BROWSER_IDLE_SECONDS  time a browser sits off screen and unused before its page is put away
///   TILDE_TERMINAL_IDLE_SECONDS  time a terminal tab sits unused before its shell is closed
///   TILDE_KEEP_AWAKE_{LIMIT,DONE_LIMIT,QUIET,TICK}_SECONDS  keep awake's timed run, longest run
///                              until done, no-work time that means done, and check interval
#[derive(serde::Serialize)]
struct AutoTest {
    folder: String,
    messages: Vec<String>,
    theme: Option<String>,
    size: Option<String>,
    model: Option<String>,
}

#[tauri::command]
fn autotest() -> Option<AutoTest> {
    let folder = crate::home::app_env_text("AUTOTEST_FOLDER")?;
    let messages = crate::home::app_env_text("AUTOTEST_MESSAGES")
        .and_then(|m| serde_json::from_str(&m).ok())
        .unwrap_or_else(|| vec!["Reply with the single word: one".to_string()]);
    Some(AutoTest {
        folder,
        messages,
        theme: crate::home::app_env_text("AUTOTEST_THEME"),
        size: crate::home::app_env_text("AUTOTEST_SIZE"),
        model: crate::home::app_env_text("AUTOTEST_MODEL"),
    })
}

/// A pause for the self-test, timed here in the core: a hidden window's own
/// timers are slowed down by the system and can run very late.
#[tauri::command]
async fn autotest_wait(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms.min(120_000))).await;
}

/// Writes only to the path named in the environment, never one the window picks.
#[tauri::command]
fn autotest_report(text: String) -> Result<(), String> {
    let path = crate::home::app_env_text("AUTOTEST_REPORT").ok_or_else(|| "TILDE_AUTOTEST_REPORT is not set".to_string())?;
    std::fs::write(path, text).map_err(|e| e.to_string())
}

/// The Mac menu: Tauri's default one, except Close Window (Cmd+W) asks the
/// window first, so a terminal with focus can close a tab instead.
#[cfg(target_os = "macos")]
fn app_menu(app: &tauri::AppHandle) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{AboutMetadata, Menu, MenuItem, PredefinedMenuItem, Submenu};
    let info = app.package_info();
    let about = AboutMetadata {
        name: Some(info.name.clone()),
        version: Some(info.version.to_string()),
        ..Default::default()
    };
    Menu::with_items(
        app,
        &[
            &Submenu::with_items(
                app,
                info.name.clone(),
                true,
                &[
                    &PredefinedMenuItem::about(app, None, Some(about))?,
                    &PredefinedMenuItem::separator(app)?,
                    &PredefinedMenuItem::services(app, None)?,
                    &PredefinedMenuItem::separator(app)?,
                    &PredefinedMenuItem::hide(app, None)?,
                    &PredefinedMenuItem::hide_others(app, None)?,
                    &PredefinedMenuItem::separator(app)?,
                    &PredefinedMenuItem::quit(app, None)?,
                ],
            )?,
            &Submenu::with_items(
                app,
                "File",
                true,
                &[
                    &MenuItem::with_id(app, TAB_KEYS[0].0, "New Tab", true, Some("CmdOrCtrl+T"))?,
                    &MenuItem::with_id(app, TAB_KEYS[1].0, "Close Tab or Window", true, Some("CmdOrCtrl+W"))?,
                    &PredefinedMenuItem::separator(app)?,
                    &MenuItem::with_id(app, TAB_KEYS[2].0, "Show Previous Tab", true, Some("CmdOrCtrl+Shift+["))?,
                    &MenuItem::with_id(app, TAB_KEYS[3].0, "Show Next Tab", true, Some("CmdOrCtrl+Shift+]"))?,
                ],
            )?,
            &Submenu::with_items(
                app,
                "Edit",
                true,
                &[
                    &MenuItem::with_id(app, EDIT_KEYS[0].0, "Undo", true, Some("CmdOrCtrl+Z"))?,
                    &MenuItem::with_id(app, EDIT_KEYS[1].0, "Redo", true, Some("CmdOrCtrl+Shift+Z"))?,
                    &PredefinedMenuItem::separator(app)?,
                    &PredefinedMenuItem::cut(app, None)?,
                    &PredefinedMenuItem::copy(app, None)?,
                    &PredefinedMenuItem::paste(app, None)?,
                    &PredefinedMenuItem::select_all(app, None)?,
                    &PredefinedMenuItem::separator(app)?,
                    &MenuItem::with_id(app, EDIT_KEYS[2].0, "Find…", true, Some("CmdOrCtrl+F"))?,
                ],
            )?,
            &Submenu::with_items(app, "View", true, &[&PredefinedMenuItem::fullscreen(app, None)?])?,
            &Submenu::with_items(
                app,
                "Window",
                true,
                &[
                    &PredefinedMenuItem::minimize(app, None)?,
                    &PredefinedMenuItem::maximize(app, None)?,
                ],
            )?,
        ],
    )
}

/// The tab keys' menu items, and the action each sends to the window.
#[cfg(target_os = "macos")]
const TAB_KEYS: [(&str, &str); 4] = [
    ("tab-new", "new"),
    ("tab-close", "close"),
    ("tab-prev", "prev"),
    ("tab-next", "next"),
];

/// Edit menu items routed through the window so the markdown editor, plain
/// text boxes, and embedded browser pages all get consistent undo/redo/find.
#[cfg(target_os = "macos")]
const EDIT_KEYS: [(&str, &str); 3] = [
    ("edit-undo", "undo"),
    ("edit-redo", "redo"),
    ("edit-find", "find"),
];

/// Turns on the Mac's spell check while typing for the app's web views (a
/// plain web view leaves it off; Safari turns it on), so docs show misspelt
/// words with the red underline. Automatic correction stays off: a doc holds
/// exactly what was typed. These are defaults, so a choice made in the
/// right-click Spelling menu still wins. Must run before any web view exists.
#[cfg(target_os = "macos")]
fn spell_check_while_typing() {
    use objc2::msg_send;
    use objc2::runtime::AnyObject;
    use objc2_foundation::{NSDictionary, NSNumber, NSString};
    let on = NSString::from_str("WebContinuousSpellCheckingEnabled");
    let fix = NSString::from_str("WebAutomaticSpellingCorrectionEnabled");
    let (yes, no) = (NSNumber::new_bool(true), NSNumber::new_bool(false));
    let defaults = NSDictionary::from_slices(&[&*on, &*fix], &[&*yes, &*no]);
    unsafe {
        let user: *mut AnyObject = msg_send![objc2::class!(NSUserDefaults), standardUserDefaults];
        let _: () = msg_send![user, registerDefaults: &*defaults];
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "macos")]
    spell_check_while_typing();
    // The window's saved settings stay in the folder made before the rename
    // (the identifier, and with it the web view's folder, changed). WebView2
    // reads this before the folder it is handed. One set by hand wins.
    #[cfg(windows)]
    if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none() {
        let old = std::env::var_os("LOCALAPPDATA").and_then(|local| home::old_webview_folder(Path::new(&local)));
        if let Some(old) = old {
            // SAFETY: first thing at start, before any other thread runs.
            unsafe { std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", old) };
        }
    }
    log::install_panic_hook();
    tauri::Builder::default()
        .register_uri_scheme_protocol("tilde-media", |ctx, req| {
            let token = req.uri().path().trim_start_matches('/');
            let path = ctx
                .app_handle()
                .try_state::<AppState>()
                .and_then(|s| s.media.lock().unwrap().get(token).cloned());
            match path {
                Some(path) => {
                    let range = req.headers().get("range").and_then(|v| v.to_str().ok());
                    serve_media(&path, range)
                }
                None => tauri::http::Response::builder()
                    .status(tauri::http::StatusCode::NOT_FOUND)
                    .body(Vec::new())
                    .unwrap(),
            }
        })
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(update::Updates::default())
        .setup(|app| {
            launched();
            let dir = match crate::home::app_env("DATA_DIR") {
                Some(dir) => PathBuf::from(dir),
                None => home::data_folder(&app.path().data_dir()?),
            };
            let store = Arc::new(Store::open(&dir)?);
            let channel: Arc<Mutex<Option<Channel<Envelope>>>> = Arc::default();
            let out: Out = {
                let channel = channel.clone();
                Arc::new(move |envelope: Envelope| {
                    if let Some(ch) = channel.lock().unwrap().as_ref() {
                        let _ = ch.send(envelope);
                    }
                })
            };
            // Keep awake sends its own events straight to the window, and
            // watches every chat event to know which chats are working.
            let keep_awake = keep_awake::KeepAwake::new(out.clone());
            let out: Out = {
                let (keep_awake, out) = (keep_awake.clone(), out);
                Arc::new(move |envelope: Envelope| {
                    keep_awake.observe(&envelope);
                    out(envelope)
                })
            };
            tauri::async_runtime::spawn(keep_awake.clone().run());
            let browsers = Browsers::new(app.handle().clone(), out.clone());
            #[cfg(target_os = "macos")]
            {
                app.set_menu(app_menu(app.handle())?)?;
                let out = out.clone();
                let browsers = browsers.clone();
                app.on_menu_event(move |_, event| {
                    if let Some((_, action)) = TAB_KEYS.iter().find(|(id, _)| event.id() == *id) {
                        out(Envelope {
                            session_id: String::new(),
                            event: AgentEvent::TabKey { action: action.to_string() },
                        });
                    } else if let Some((_, action)) = EDIT_KEYS.iter().find(|(id, _)| event.id() == *id) {
                        let in_browser = browsers.has_focus();
                        if *action == "find" {
                            if in_browser {
                                browsers.yield_focus();
                            }
                            out(Envelope {
                                session_id: String::new(),
                                event: AgentEvent::EditKey {
                                    action: if in_browser { "find-browser" } else { "find" }.to_string(),
                                },
                            });
                        } else if in_browser {
                            browser::send_edit_action(action);
                        } else {
                            out(Envelope {
                                session_id: String::new(),
                                event: AgentEvent::EditKey { action: action.to_string() },
                            });
                        }
                    }
                });
            }
            let claude = Arc::new(ClaudeCodeAdapter);
            let agents = Agents::default();
            agents.add(agent::CLAUDE, claude.clone(), None);
            agents.add(agent::CURSOR, Arc::new(CursorAdapter), None);
            agents.add(agent::CODEX, Arc::new(CodexAdapter), None);
            agents.add(agent::ANTIGRAVITY, Arc::new(AntigravityAdapter), None);
            let home = Home::resolve(&dir);
            log::init(&home.logs_dir());
            log_info!("app", "started {}", about(app.handle()));
            // The command agents run to open a terminal tab; rewritten if changed.
            if let Err(e) = home.write_tab_command() {
                crate::log_warn!("app", "couldn't write tilde-tab: {e}");
            }
            let tab_command = home.tab_command();
            let side = SideChats::new(agents.clone(), store.clone(), out.clone(), home.clone(), &dir);
            let terminals = Terminals::new(out.clone(), store.clone());
            // How an agent's tab learns that its command failed.
            match home.write_shell_hook() {
                Ok(()) => terminals.set_zsh_hook(home.zsh_hook_dir()),
                Err(e) => crate::log_warn!("app", "couldn't write the shell hook: {e}"),
            }
            let panel_out = out.clone();
            let sessions = SessionManager::new(agents.clone(), store.clone(), out, dir, home);
            // Every chat's agent can drive that chat's browser and read its
            // project's terminal.
            {
                let browsers = browsers.clone();
                let terminals = terminals.clone();
                let skills = sessions.skills().clone();
                let chats = chats::Chats::new(
                    store.clone(),
                    Arc::new(notes::Notes::for_store(sessions.home().clone(), store.clone())),
                );
                // A side chat that couldn't copy its chat reads it with this.
                let chats_tools: side_chat::ChatTools = {
                    let chats = chats.clone();
                    Arc::new(move |chat_id: &str, project: &str| {
                        let chats = chats.clone();
                        let chat_id = chat_id.to_string();
                        let project = project.to_string();
                        AppTools {
                            server: chats::SERVER,
                            instruction: chats::INSTRUCTION.into(),
                            list: chats::tools(),
                            call: Arc::new(move |tool, args| {
                                let chats = chats.clone();
                                let chat_id = chat_id.clone();
                                let project = project.clone();
                                Box::pin(async move { chats.call(&chat_id, &project, &tool, &args).await })
                            }),
                        }
                    })
                };
                side.set_chat_tools(chats_tools.clone());
                let keep_awake = keep_awake.clone();
                let panel_out = panel_out.clone();
                let tab_command = tab_command.clone();
                let site_sessions = sessions.clone();
                sessions.set_app_tools(Arc::new(move |chat_id: &str, project: &str| {
                    let browser_tools = {
                        let browsers = browsers.clone();
                        let chat_id = chat_id.to_string();
                        // Which sites the agent may use, asking the user about others.
                        let gate = site_sessions.site_gate(&chat_id, project);
                        AppTools {
                            server: browser::SERVER,
                            instruction: browser::INSTRUCTION.into(),
                            list: browser::tools(),
                            call: Arc::new(move |tool, args| {
                                let browsers = browsers.clone();
                                let chat_id = chat_id.clone();
                                let gate = gate.clone();
                                Box::pin(async move { browsers.call(&chat_id, &tool, &args, &gate).await })
                            }),
                        }
                    };
                    let terminal_tools = {
                        let terminals = terminals.clone();
                        let project = project.to_string();
                        AppTools {
                            server: terminal::SERVER,
                            instruction: terminal::instruction(&tab_command),
                            list: terminal::tools(),
                            call: Arc::new(move |tool, args| {
                                let terminals = terminals.clone();
                                let project = project.clone();
                                Box::pin(async move { terminals.call(&project, &tool, &args).await })
                            }),
                        }
                    };
                    // Every chat's agent can look up the project's earlier chats.
                    let chats_tools = chats_tools(chat_id, project);
                    // Every chat's agent can keep the computer awake.
                    let keep_awake_tools = {
                        let keep_awake = keep_awake.clone();
                        AppTools {
                            server: keep_awake::SERVER,
                            instruction: keep_awake::INSTRUCTION.into(),
                            list: keep_awake::tools(),
                            call: Arc::new(move |tool, args| {
                                let keep_awake = keep_awake.clone();
                                Box::pin(async move { keep_awake.call(&tool, &args).await })
                            }),
                        }
                    };
                    // Every chat's agent can open things in its side panel.
                    let panel_tools = {
                        let out = panel_out.clone();
                        let chat_id = chat_id.to_string();
                        AppTools {
                            server: panel::SERVER,
                            instruction: panel::INSTRUCTION.into(),
                            list: panel::tools(),
                            call: Arc::new(move |tool, args| {
                                let result = panel::call(&out, &chat_id, &tool, &args);
                                Box::pin(async move { result })
                            }),
                        }
                    };
                    let mut tools = vec![browser_tools, terminal_tools, chats_tools, keep_awake_tools, panel_tools];
                    // Read on every start, so a new chat sees the skills
                    // imported since; none means no skills tool at all.
                    let list = skills.list();
                    if !list.is_empty() {
                        let skills = skills.clone();
                        tools.push(AppTools {
                            server: skills::SERVER,
                            instruction: skills::instruction(&list),
                            list: skills::tools(&list),
                            call: Arc::new(move |tool, args| {
                                let skills = skills.clone();
                                Box::pin(async move { skills.call(&tool, &args).await })
                            }),
                        });
                    }
                    tools
                }));
            }
            // Worktree cleanup checks for and tells the terminal.
            {
                let (a, b) = (terminals.clone(), terminals.clone());
                sessions.set_terminal_hooks(TerminalHooks {
                    in_use: Arc::new(move |root: &Path| a.in_worktree(root)),
                    gone: Arc::new(move |root: &Path, why: &str| b.worktree_gone(root, why)),
                    moved: {
                        let terminals = terminals.clone();
                        Arc::new(move |from: &str, to: &str| terminals.project_moved(from, to))
                    },
                    chat_gone: {
                        let terminals = terminals.clone();
                        Arc::new(move |chat: &str| terminals.chat_gone(chat))
                    },
                    run: {
                        let terminals = terminals.clone();
                        Arc::new(
                            move |project: &str, chat: &str, worktree: Option<String>, command: &str, show: &dyn Fn(&terminal::TabInfo)| {
                                terminals.run_for_agent(project, chat, worktree, command, show)
                            },
                        )
                    },
                });
            }
            // Images of chats that are gone, and of new chats never sent.
            {
                let sessions = sessions.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    sessions.move_chat_folders();
                    sessions.note_rename();
                    sessions.sweep_chat_files();
                });
            }
            // The worktree cleanup pass: soon after start, then every hour.
            // Not at once: its git and gh calls would compete with the first
            // paint, and on Windows each process start is slow.
            {
                let sessions = sessions.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(SETTLE).await;
                    loop {
                        sessions.sweep().await;
                        tokio::time::sleep(sessions::SWEEP_EVERY).await;
                    }
                });
            }
            app.manage(AppState {
                sessions,
                side,
                browsers,
                terminals,
                store,
                channel,
                agents,
                docs: Arc::default(),
                keep_awake,
                menubar: menubar::MenubarState::new(),
                media: Arc::default(),
            });
            if let Err(e) = menubar::setup(app.handle()) {
                log::write(log::Level::Warn, "menubar", &format!("setup failed: {e}"));
            }
            Ok(())
        })
        // Back in front: pull requests merged or closed meanwhile show at once.
        // The first focus, at launch, waits until startup has settled.
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            if let tauri::WindowEvent::Focused(true) = event {
                menubar::hide(window.app_handle());
                if let Some(state) = window.try_state::<AppState>() {
                    let sessions = state.sessions.clone();
                    let side = state.side.clone();
                    tauri::async_runtime::spawn(async move {
                        for chat in sessions.sync_project_bookmarks().await {
                            side.end_chat(&chat);
                        }
                    });
                    let sessions = state.sessions.clone();
                    let wait = SETTLE.saturating_sub(launched().elapsed());
                    tauri::async_runtime::spawn(async move {
                        tokio::time::sleep(wait).await;
                        sessions.check_all_prs().await
                    });
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            log_ui,
            bug_report,
            show_logs,
            keep_awake_start,
            keep_awake_stop,
            keep_awake_state,
            on_battery,
            list_skills,
            import_skill,
            remove_skill,
            subscribe,
            check_setup,
            connect_provider,
            disconnect_provider,
            sidebar,
            relocate_project,
            load_session,
            delete_session,
            list_trash,
            restore_chat,
            empty_trash,
            merged_hours,
            set_merged_hours,
            choose_worktree,
            choose_site,
            browser_sites,
            add_browser_site,
            remove_browser_site,
            git_state,
            git_action,
            git_diff,
            diff_read_file,
            diff_write_file,
            diff_patch_hunk,
            choose_new_chats,
            rename_session,
            check_prs,
            title_batch,
            send_message,
            hand_over_plan,
            answer_approval,
            withdraw_message,
            interrupt,
            set_mode,
            set_model,
            set_effort,
            list_models,
            list_commands,
            list_installed_skills,
            sign_in,
            side_send,
            side_withdraw_message,
            side_interrupt,
            side_end,
            side_move,
            side_decline_move,
            side_end_all,
            close_session,
            read_doc,
            open_page,
            write_doc,
            save_doc_image,
            read_preferences,
            write_preferences,
            save_doc_to_project,
            list_docs,
            create_doc,
            name_doc,
            discard_doc,
            pin_doc,
            unpin_doc,
            all_pinned_docs,
            pin_chat,
            chat_folder,
            rename_doc,
            move_doc_to_chat,
            delete_doc,
            browser_navigate,
            browser_reload,
            browser_resize,
            browser_snapshot,
            browser_place,
            browser_close,
            browser_new_tab,
            browser_pick,
            browser_close_tab,
            browser_move,
            browser_current,
            browser_find,
            native_edit,
            terminal_tabs,
            terminal_new,
            terminal_attach,
            terminal_write,
            terminal_resize,
            terminal_place,
            terminal_running,
            terminal_close,
            terminal_move,
            terminal_text,
            close_window,
            title_bar,
            dev_build,
            set_app_icon,
            save_image,
            read_image,
            read_image_file,
            read_shown_image,
            open_shown_video,
            file_kind,
            open_file,
            clipboard_files,
            autotest,
            autotest_wait,
            autotest_report,
            update::update_check,
            update::update_install,
            menubar_sync,
            menubar_state,
            menubar_pop,
            menubar_show,
            menubar_hide,
            menubar_resize,
            menubar_action,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                finish_up(app);
            }
        });
}

/// Quitting: asks every chat's process to finish up, and waits briefly. Also
/// run by an update on Windows, which ends the app without a normal quit.
pub(crate) fn finish_up(app: &tauri::AppHandle) {
    menubar::hide(app);
    if let Some(state) = app.try_state::<AppState>() {
        state.keep_awake.shutdown();
        state.terminals.shutdown();
        state.side.shutdown();
        state.sessions.shutdown(QUIT_WAIT);
    }
}

#[cfg(test)]
mod provider_tests {
    use super::*;

    #[test]
    fn connected_agents_round_trip_canonical_order() {
        let dir = std::env::temp_dir().join(format!("tilde-providers-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir).unwrap();
        assert_eq!(load_connected_agents(&store), None);

        let saved = save_connected_agents(
            &store,
            &[
                "cursor".into(),
                "unknown".into(),
                "claude-code".into(),
                "cursor".into(),
            ],
        )
        .unwrap();
        assert_eq!(saved, vec!["claude-code".to_string(), "cursor".to_string()]);
        assert_eq!(load_connected_agents(&store), Some(saved));

        let empty = save_connected_agents(&store, &[]).unwrap();
        assert!(empty.is_empty());
        assert_eq!(load_connected_agents(&store), Some(vec![]));

        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn serve_media_supports_full_and_byte_range_requests() {
        let dir = std::env::temp_dir().join(format!("tilde-media-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("clip.mp4");
        std::fs::write(&file, b"0123456789abcdef").unwrap();

        let full = serve_media(&file, None);
        assert_eq!(full.status(), tauri::http::StatusCode::OK);
        assert_eq!(full.headers().get("content-type").unwrap(), "video/mp4");
        assert_eq!(full.body(), b"0123456789abcdef");

        let slice = serve_media(&file, Some("bytes=2-5"));
        assert_eq!(slice.status(), tauri::http::StatusCode::PARTIAL_CONTENT);
        assert_eq!(slice.headers().get("content-range").unwrap(), "bytes 2-5/16");
        assert_eq!(slice.body(), b"2345");

        let open = serve_media(&file, Some("bytes=10-"));
        assert_eq!(open.status(), tauri::http::StatusCode::PARTIAL_CONTENT);
        assert_eq!(open.headers().get("content-range").unwrap(), "bytes 10-15/16");
        assert_eq!(open.body(), b"abcdef");

        let suffix = serve_media(&file, Some("bytes=-4"));
        assert_eq!(suffix.status(), tauri::http::StatusCode::PARTIAL_CONTENT);
        assert_eq!(suffix.headers().get("content-range").unwrap(), "bytes 12-15/16");
        assert_eq!(suffix.body(), b"cdef");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
