//! Each agent's permission modes as the terminal offers them, and what a
//! chat's messages go out with: the agent, its model and effort, and the
//! mode. The window keeps its picks in the web view, out of a terminal's
//! reach, so the terminal keeps its own in the store's settings.
//!
//! The modes are the Rust copy of `agentModes`, `modeFor` and `defaultMode`
//! in `src/lib/models.ts`: keep the two in step.

use crate::agent::{self, ALL, ANTIGRAVITY, CLAUDE, CODEX, CURSOR};
use crate::events::ModelInfo;
use crate::sessions::YOLO_MODE;
use crate::store::{SessionRow, Store};

/// An agent's modes as (id, label), in the order Shift+Tab steps through them.
pub fn modes(agent: &str) -> &'static [(&'static str, &'static str)] {
    match agent {
        CURSOR => &[("agent", "agent"), ("plan", "plan"), ("ask", "ask only")],
        // Codex's own: its default asks before leaving the project.
        CODEX => &[("default", "default"), ("plan", "plan"), ("read-only", "read only"), ("full-access", "full access")],
        // Antigravity's own, named as Claude Code's are.
        ANTIGRAVITY => &[
            ("default", "ask before edits"),
            ("accept-edits", "auto-accept edits"),
            ("plan", "plan"),
            ("auto", "auto"),
        ],
        _ => &[
            ("default", "ask before edits"),
            ("acceptEdits", "auto-accept edits"),
            ("plan", "plan"),
            ("auto", "auto"),
        ],
    }
}

/// The mode a new chat starts in.
pub fn default_mode(agent: &str) -> &'static str {
    if agent == CURSOR { "agent" } else { "default" }
}

/// A mode's name as shown. One the table doesn't know (the app's "yolo",
/// or a mode an agent added) is shown by its ID.
pub fn mode_label(agent: &str, mode: &str) -> String {
    modes(agent).iter().find(|(id, _)| *id == mode).map(|(_, label)| label.to_string()).unwrap_or_else(|| mode.to_string())
}

/// The mode after `mode` in the agent's list, going round. From a mode not
/// in the list, the first.
pub fn next_mode(agent: &str, mode: &str) -> &'static str {
    let list = modes(agent);
    let at = list.iter().position(|(id, _)| *id == mode).map(|at| at + 1).unwrap_or(0);
    list[at % list.len()].0
}

/// The same mode under another agent's name for it.
fn same_mode(mode: &str) -> Option<&'static str> {
    match mode {
        "acceptEdits" => Some("accept-edits"),
        "accept-edits" => Some("acceptEdits"),
        _ => None,
    }
}

fn has_mode(agent: &str, mode: &str) -> bool {
    modes(agent).iter().any(|(id, _)| *id == mode)
}

/// The mode a chat that has sent nothing yet takes on `agent`, coming from
/// `mode`: plan and yolo stay as picked, a mode the agent has under another
/// name is that one, and anything else is the agent's default (for Claude
/// Code the user's usual mode, `saved`).
pub fn mode_for(agent: &str, mode: &str, saved: &str) -> String {
    if mode == YOLO_MODE || has_mode(agent, mode) {
        return mode.to_string();
    }
    if let Some(same) = same_mode(mode).filter(|same| has_mode(agent, same)) {
        return same.to_string();
    }
    if mode == "plan" {
        return "plan".to_string();
    }
    started_mode(agent, saved)
}

/// The mode a chat that has started takes when it moves to `agent`: that
/// agent's own default, nothing carried over. For Claude Code that is the
/// user's usual mode (`saved`), never plan.
pub fn started_mode(agent: &str, saved: &str) -> String {
    if agent == CLAUDE && saved != "plan" && has_mode(CLAUDE, saved) {
        return saved.to_string();
    }
    default_mode(agent).to_string()
}

/// The mode the user means by `name`: its ID or what it is shown as, in any
/// case, with or without the spaces and dashes. Yolo isn't listed anywhere
/// (the window keeps it behind a setting), so it is taken only typed whole.
pub fn mode_named(agent: &str, name: &str) -> Option<String> {
    let plain = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let wanted = plain(name);
    if wanted.is_empty() {
        return None;
    }
    if wanted == YOLO_MODE {
        return Some(YOLO_MODE.to_string());
    }
    modes(agent).iter().find(|(id, label)| plain(id) == wanted || plain(label) == wanted).map(|(id, _)| id.to_string())
}

/// The agent the user means by `name`: its ID, or what it is called.
pub fn agent_named(name: &str) -> Option<&'static str> {
    let plain = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase();
    let wanted = plain(name);
    ALL.into_iter().find(|id| plain(id) == wanted || plain(agent::label(id)) == wanted || (*id == CLAUDE && wanted == "claude"))
}

/// A model as shown: by the name its agent lists it under, when the list
/// (`models`) has it.
pub fn model_name(agent: &str, models: &[ModelInfo], value: &str) -> String {
    match models.iter().find(|model| model.value == value) {
        Some(model) => model.name.clone(),
        None if value == "default" => if agent == CURSOR { "Auto" } else { "default" }.to_string(),
        None => value.to_string(),
    }
}

/// What a chat's messages go out with.
#[derive(Debug, Clone, PartialEq)]
pub struct Picks {
    pub agent: String,
    /// An alias, a full name, or "default".
    pub model: String,
    /// A level, or "default".
    pub effort: String,
    pub mode: String,
}

/// What the command line asked for, over what is saved.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Asked {
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
}

const AGENT_KEY: &str = "cli_agent";
const MODE_KEY: &str = "cli_mode";
fn model_key(agent: &str) -> String {
    format!("cli_model_{agent}")
}
fn effort_key(agent: &str) -> String {
    format!("cli_effort_{agent}")
}
fn models_key(agent: &str) -> String {
    format!("cli_models_{agent}")
}

fn saved_or_default(store: &Store, key: &str) -> String {
    store.setting(key).filter(|value| !value.is_empty()).unwrap_or_else(|| "default".to_string())
}

/// The mode the user last picked in a terminal, if any.
pub fn saved_mode(store: &Store) -> Option<String> {
    store.setting(MODE_KEY).filter(|mode| !mode.is_empty())
}

/// The model and effort last picked for `agent` in a terminal.
pub fn saved_model(store: &Store, agent: &str) -> (String, String) {
    (saved_or_default(store, &model_key(agent)), saved_or_default(store, &effort_key(agent)))
}

/// Keeps the agent, model and effort the user picked in a chat for the next one.
pub fn save_model(store: &Store, picks: &Picks) {
    let _ = store.set_setting(AGENT_KEY, &picks.agent);
    let _ = store.set_setting(&model_key(&picks.agent), &picks.model);
    let _ = store.set_setting(&effort_key(&picks.agent), &picks.effort);
}

/// Keeps the mode the user picked in a chat for the next one. Plan and yolo
/// are picked for one piece of work, so neither is ever kept.
pub fn save_mode(store: &Store, mode: &str) {
    if mode != "plan" && mode != YOLO_MODE {
        let _ = store.set_setting(MODE_KEY, mode);
    }
}

/// An agent's models as last listed, so the menu is full at once. Empty
/// before the first listing.
pub fn cached_models(store: &Store, agent: &str) -> Vec<ModelInfo> {
    store.setting(&models_key(agent)).and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default()
}

pub fn cache_models(store: &Store, agent: &str, models: &[ModelInfo]) {
    if let Ok(json) = serde_json::to_string(models) {
        let _ = store.set_setting(&models_key(agent), &json);
    }
}

/// The agent `asked` names, if it can be used.
fn asked_agent(asked: &Asked, connected: &[String]) -> Result<Option<String>, String> {
    let Some(name) = &asked.agent else { return Ok(None) };
    let known = ALL.map(agent::label).join(", ");
    let id = agent_named(name).ok_or_else(|| format!("there is no agent called {name}. The agents are: {known}."))?;
    if !connected.iter().any(|agent| agent == id) {
        return Err(format!("{} isn't connected. Connect it in the Tilde app under Settings, Providers.", agent::label(id)));
    }
    Ok(Some(id.to_string()))
}

fn asked_mode(asked: &Asked, agent: &str) -> Result<Option<String>, String> {
    let Some(name) = &asked.mode else { return Ok(None) };
    let listed = modes(agent).iter().map(|(id, _)| *id).collect::<Vec<_>>().join(", ");
    mode_named(agent, name)
        .map(Some)
        .ok_or_else(|| format!("{} has no mode called {name}. Its modes are: {listed}.", agent::label(agent)))
}

impl Picks {
    /// What a new chat starts with: what the command line asked for, else
    /// what the user last picked in a terminal, else the first connected
    /// agent with its own defaults.
    pub fn for_new(store: &Store, connected: &[String], asked: &Asked) -> Result<Picks, String> {
        let agent = match asked_agent(asked, connected)? {
            Some(agent) => agent,
            None => store
                .setting(AGENT_KEY)
                .filter(|saved| connected.contains(saved))
                .or_else(|| connected.first().cloned())
                .ok_or("no agent is connected yet. Open the Tilde app and connect one under Settings, Providers.")?,
        };
        let usual = saved_mode(store).unwrap_or_else(|| default_mode(&agent).to_string());
        let mode = match asked_mode(asked, &agent)? {
            Some(mode) => mode,
            None => mode_for(&agent, &usual, default_mode(&agent)),
        };
        let (model, effort) = saved_model(store, &agent);
        Ok(Picks {
            model: asked.model.clone().unwrap_or(model),
            effort: asked.effort.clone().unwrap_or(effort),
            agent,
            mode,
        })
    }

    /// What a saved chat goes on with: as it was left, but for what the
    /// command line asked for.
    pub fn for_chat(store: &Store, chat: &SessionRow, connected: &[String], asked: &Asked) -> Result<Picks, String> {
        let agent = match asked_agent(asked, connected)? {
            Some(agent) => agent,
            None if connected.contains(&chat.agent) => chat.agent.clone(),
            None => {
                let name = if ALL.contains(&chat.agent.as_str()) { agent::label(&chat.agent) } else { chat.agent.as_str() };
                return Err(format!("this chat runs on {name}, which isn't connected. Pass --agent to go on with another."));
            }
        };
        // On another agent the chat's model means nothing: that agent's usual one.
        let (model, effort) = if agent == chat.agent { (chat.model.clone(), chat.effort.clone()) } else { saved_model(store, &agent) };
        let usual = saved_mode(store).unwrap_or_else(|| default_mode(&agent).to_string());
        let mode = match asked_mode(asked, &agent)? {
            Some(mode) => mode,
            None if agent == chat.agent => mode_for(&agent, &chat.mode, &usual),
            None => started_mode(&agent, &usual),
        };
        Ok(Picks {
            model: asked.model.clone().unwrap_or(model),
            effort: asked.effort.clone().unwrap_or(effort),
            agent,
            mode,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (Store, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("tilde-cli-agents-{}", uuid::Uuid::new_v4()));
        (Store::open(&dir).unwrap(), dir)
    }

    fn connected(agents: &[&str]) -> Vec<String> {
        agents.iter().map(|agent| agent.to_string()).collect()
    }

    #[test]
    fn a_mode_carries_over_to_an_agent_that_has_it_under_any_name() {
        assert_eq!(mode_for(ANTIGRAVITY, "acceptEdits", "default"), "accept-edits");
        assert_eq!(mode_for(CLAUDE, "accept-edits", "default"), "acceptEdits");
        assert_eq!(mode_for(CODEX, "plan", "default"), "plan");
        assert_eq!(mode_for(CURSOR, "yolo", "default"), "yolo");
        // One the agent has no word for: its own default, or Claude Code's usual.
        assert_eq!(mode_for(CURSOR, "auto", "default"), "agent");
        assert_eq!(mode_for(CODEX, "acceptEdits", "default"), "default");
        assert_eq!(mode_for(CLAUDE, "full-access", "acceptEdits"), "acceptEdits");
    }

    #[test]
    fn a_started_chat_takes_the_new_agents_default_and_never_plan() {
        assert_eq!(started_mode(CURSOR, "acceptEdits"), "agent");
        assert_eq!(started_mode(CODEX, "acceptEdits"), "default");
        assert_eq!(started_mode(CLAUDE, "acceptEdits"), "acceptEdits");
        assert_eq!(started_mode(CLAUDE, "plan"), "default");
        assert_eq!(started_mode(CLAUDE, "nonsense"), "default");
    }

    #[test]
    fn a_mode_is_found_by_its_id_or_its_label_however_it_is_typed() {
        assert_eq!(mode_named(CLAUDE, "acceptEdits").as_deref(), Some("acceptEdits"));
        assert_eq!(mode_named(CLAUDE, "accept-edits").as_deref(), Some("acceptEdits"));
        assert_eq!(mode_named(CLAUDE, "Auto-accept edits").as_deref(), Some("acceptEdits"));
        assert_eq!(mode_named(CODEX, "read only").as_deref(), Some("read-only"));
        assert_eq!(mode_named(CURSOR, "ask").as_deref(), Some("ask"));
        assert_eq!(mode_named(CURSOR, "yolo").as_deref(), Some("yolo"));
        assert_eq!(mode_named(CURSOR, "yol"), None);
        assert_eq!(mode_named(CLAUDE, "read-only"), None);
        assert_eq!(mode_named(CLAUDE, ""), None);
    }

    #[test]
    fn an_agent_is_found_by_its_id_or_its_name() {
        assert_eq!(agent_named("claude-code"), Some(CLAUDE));
        assert_eq!(agent_named("Claude Code"), Some(CLAUDE));
        assert_eq!(agent_named("claude"), Some(CLAUDE));
        assert_eq!(agent_named("CODEX"), Some(CODEX));
        assert_eq!(agent_named("gpt"), None);
    }

    #[test]
    fn a_new_chat_starts_on_the_first_connected_agent_until_one_is_picked() {
        let (store, dir) = store();
        let both = connected(&[CLAUDE, CODEX]);
        let picks = Picks::for_new(&store, &both, &Asked::default()).unwrap();
        assert_eq!(picks, Picks { agent: CLAUDE.into(), model: "default".into(), effort: "default".into(), mode: "default".into() });

        save_model(&store, &Picks { agent: CODEX.into(), model: "gpt-9".into(), effort: "high".into(), mode: "full-access".into() });
        save_mode(&store, "full-access");
        let picks = Picks::for_new(&store, &both, &Asked::default()).unwrap();
        assert_eq!(picks, Picks { agent: CODEX.into(), model: "gpt-9".into(), effort: "high".into(), mode: "full-access".into() });

        // The agent last picked is gone: the first one left, in a mode it has.
        let picks = Picks::for_new(&store, &connected(&[CLAUDE]), &Asked::default()).unwrap();
        assert_eq!(picks, Picks { agent: CLAUDE.into(), model: "default".into(), effort: "default".into(), mode: "default".into() });

        assert!(Picks::for_new(&store, &[], &Asked::default()).unwrap_err().contains("no agent is connected"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plan_and_yolo_are_never_the_mode_kept_for_next_time() {
        let (store, dir) = store();
        save_mode(&store, "acceptEdits");
        for mode in ["plan", "yolo"] {
            save_mode(&store, mode);
            assert_eq!(saved_mode(&store).as_deref(), Some("acceptEdits"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_command_line_wins_over_what_is_saved_and_says_what_it_cant_use() {
        let (store, dir) = store();
        let both = connected(&[CLAUDE, CODEX]);
        let asked = Asked { agent: Some("codex".into()), model: Some("gpt-9".into()), effort: Some("low".into()), mode: Some("read only".into()) };
        let picks = Picks::for_new(&store, &both, &asked).unwrap();
        assert_eq!(picks, Picks { agent: CODEX.into(), model: "gpt-9".into(), effort: "low".into(), mode: "read-only".into() });

        let wrong = |asked: Asked| Picks::for_new(&store, &both, &asked).unwrap_err();
        assert!(wrong(Asked { agent: Some("gpt".into()), ..Asked::default() }).contains("no agent called gpt"));
        assert!(wrong(Asked { agent: Some("cursor".into()), ..Asked::default() }).contains("Cursor isn't connected"));
        let why = wrong(Asked { mode: Some("read-only".into()), ..Asked::default() });
        assert!(why.contains("Claude Code has no mode called read-only") && why.contains("acceptEdits"), "{why}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_saved_chat_goes_on_as_it_was_left() {
        let (store, dir) = store();
        store.touch_session("chat-1", "/repo", "hi", "plan", "opus").unwrap();
        store.set_agent("chat-1", CLAUDE).unwrap();
        store.set_effort("chat-1", "high").unwrap();
        let chat = store.session("chat-1").unwrap().unwrap();
        let both = connected(&[CLAUDE, CODEX]);

        let picks = Picks::for_chat(&store, &chat, &both, &Asked::default()).unwrap();
        assert_eq!(picks, Picks { agent: CLAUDE.into(), model: "opus".into(), effort: "high".into(), mode: "plan".into() });

        // Moved to another agent it takes that agent's own model and default mode.
        let asked = Asked { agent: Some("codex".into()), ..Asked::default() };
        let picks = Picks::for_chat(&store, &chat, &both, &asked).unwrap();
        assert_eq!(picks, Picks { agent: CODEX.into(), model: "default".into(), effort: "default".into(), mode: "default".into() });

        let why = Picks::for_chat(&store, &chat, &connected(&[CODEX]), &Asked::default()).unwrap_err();
        assert!(why.contains("runs on Claude Code, which isn't connected"), "{why}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_model_list_is_kept_between_runs() {
        let (store, dir) = store();
        assert!(cached_models(&store, CLAUDE).is_empty());
        let models = vec![ModelInfo {
            value: "opus".into(),
            name: "Opus 5.5".into(),
            detail: Some("Most capable".into()),
            efforts: vec!["low".into(), "high".into()],
            default_effort: Some("high".into()),
        }];
        cache_models(&store, CLAUDE, &models);
        assert_eq!(cached_models(&store, CLAUDE), models);
        assert!(cached_models(&store, CODEX).is_empty());
        assert_eq!(model_name(CLAUDE, &models, "opus"), "Opus 5.5");
        assert_eq!(model_name(CLAUDE, &models, "default"), "default");
        assert_eq!(model_name(CURSOR, &[], "default"), "Auto");
        assert_eq!(model_name(CODEX, &[], "gpt-9"), "gpt-9");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_agent_starts_in_a_mode_it_has() {
        for agent in ALL {
            assert!(modes(agent).iter().any(|(id, _)| *id == default_mode(agent)), "{agent}");
        }
    }

    #[test]
    fn stepping_goes_round_the_agents_own_modes() {
        assert_eq!(next_mode(CLAUDE, "default"), "acceptEdits");
        assert_eq!(next_mode(CLAUDE, "auto"), "default");
        assert_eq!(next_mode(CURSOR, "ask"), "agent");
        assert_eq!(next_mode(CLAUDE, "yolo"), "default");
    }

    #[test]
    fn a_mode_is_shown_by_its_label_or_its_id() {
        assert_eq!(mode_label(CLAUDE, "acceptEdits"), "auto-accept edits");
        assert_eq!(mode_label(CODEX, "yolo"), "yolo");
    }
}
