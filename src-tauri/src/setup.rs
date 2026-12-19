//! Which agents the user has connected, and where each one's program is.
//! The window's commands and the terminal (`cli/`) both start from here.

use std::path::PathBuf;

use crate::agent::{self, Agents};
use crate::locate::{self, SetupInfo};
use crate::store::Store;

const CONNECTED_AGENTS_KEY: &str = "connected_agents";

pub fn canonical_agents(list: &[String]) -> Vec<String> {
    agent::ALL
        .iter()
        .filter(|id| list.iter().any(|x| x == *id))
        .map(|id| (*id).to_string())
        .collect()
}

pub fn load_connected_agents(store: &Store) -> Option<Vec<String>> {
    let raw = store.setting(CONNECTED_AGENTS_KEY)?;
    let parsed: Vec<String> = serde_json::from_str(&raw).ok()?;
    Some(canonical_agents(&parsed))
}

pub fn save_connected_agents(store: &Store, list: &[String]) -> Result<Vec<String>, String> {
    let canonical = canonical_agents(list);
    let json = serde_json::to_string(&canonical).map_err(|e| e.to_string())?;
    store.set_setting(CONNECTED_AGENTS_KEY, &json)?;
    Ok(canonical)
}

pub fn setup_from_agents(agents: &Agents, connected: &[String]) -> SetupInfo {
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

/// Finds the connected agents' programs and tells `agents` where they are.
/// The first run of an existing user (chats saved, or `existing_user` from
/// the window) connects whatever is installed; a new user starts with none
/// and picks. Looks through the user's shell, so call it off the main thread.
pub fn check(store: &Store, agents: &Agents, existing_user: Option<bool>) -> Result<SetupInfo, String> {
    let info = if let Some(saved) = load_connected_agents(store) {
        locate::check_connected(&saved)
    } else if crate::home::app_env_text("AUTOTEST_FOLDER").is_some() {
        locate::check_setup()
    } else {
        let has_history = !store.sidebar().unwrap_or_default().is_empty() || !store.trash().unwrap_or_default().is_empty();
        if existing_user == Some(true) || has_history {
            let found = locate::check_setup();
            save_connected_agents(store, &found.agents)?;
            found
        } else {
            save_connected_agents(store, &[])?;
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
    agents.set_binary(agent::CLAUDE, info.binary.as_ref().map(PathBuf::from));
    agents.set_binary(agent::CURSOR, info.cursor.as_ref().map(PathBuf::from));
    agents.set_binary(agent::CODEX, info.codex.as_ref().map(PathBuf::from));
    agents.set_binary(agent::ANTIGRAVITY, info.antigravity.as_ref().map(PathBuf::from));
    Ok(info)
}
