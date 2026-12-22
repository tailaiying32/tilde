//! The slash commands of the message box: the terminal's own, Tilde's
//! skills, and each agent's as it lists them, less the few that do nothing
//! useful through Tilde.
//!
//! `HIDDEN`, `SCREEN_ONLY` and the matching are the Rust copy of
//! `src/lib/commands.svelte.ts`, worded for a terminal. Keep the two in
//! step: an agent's command that is hidden or caught there belongs here too.
//!
//! Nothing here touches the terminal.

use crate::agent::{self, ANTIGRAVITY, CLAUDE, CODEX, CURSOR};
use crate::events::CommandInfo;
use crate::skills::SkillInfo;

/// The terminal's own commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Own {
    Help,
    Model,
    Mode,
    New,
    Chats,
    Rename,
    Login,
    Quit,
}

/// One of the terminal's own commands as listed: its name, other names,
/// what it takes, and what it does.
struct OwnCommand {
    own: Own,
    name: &'static str,
    aliases: &'static [&'static str],
    hint: Option<&'static str>,
    description: &'static str,
}

const OWN: [OwnCommand; 8] = [
    OwnCommand { own: Own::Chats, name: "chats", aliases: &["resume"], hint: None, description: "Open another of this project's chats" },
    OwnCommand { own: Own::Help, name: "help", aliases: &[], hint: None, description: "What can be typed here" },
    OwnCommand { own: Own::Login, name: "login", aliases: &[], hint: None, description: "Sign the agent in" },
    OwnCommand { own: Own::Mode, name: "mode", aliases: &[], hint: Some("[mode]"), description: "Permission mode" },
    OwnCommand { own: Own::Model, name: "model", aliases: &[], hint: Some("[model]"), description: "Agent, model and effort" },
    OwnCommand { own: Own::New, name: "new", aliases: &["clear"], hint: None, description: "Start a new chat in this folder" },
    OwnCommand { own: Own::Quit, name: "quit", aliases: &["exit"], hint: None, description: "Leave Tilde" },
    OwnCommand { own: Own::Rename, name: "rename", aliases: &[], hint: Some("<title>"), description: "Name this chat" },
];

/// Commands each agent lists that aren't offered.
fn hidden(agent: &str) -> &'static [&'static str] {
    match agent {
        CLAUDE => &[
            "model",                // Tilde's own `/model` picks the model instead
            "effort",               // `/model` sets effort
            "fast",                 // "not available in the Agent SDK"
            "clear",                // starts a new session under the chat
            "rename",               // renames Claude's session, not the chat
            "color",                // colors Claude Code's own prompt bar
            "focus",                // Claude Code's own view
            "heapdump",             // a debugging dump of Claude Code's memory
            "agents",               // listed as removed
            "extra-usage",          // renamed to /usage-credits
            "workflow-launch-exec", // server-launched sessions only
        ],
        CURSOR => &[
            "rename-chat",     // Tilde names the chat
            "copy-request-id", // copies to the clipboard of Cursor's own screen
            "statusline",      // the status line of Cursor's own screen
        ],
        _ => &[],
    }
}

const USAGE: &str = "The Tilde app's Settings show the usage limits.";
const CONTEXT: &str = "The line under the message box shows how full the context is.";
const MODE: &str = "Pick a mode with /mode.";

/// The agent's own commands that only work in its own program: through
/// Tilde they would reach the model as words and spend a turn, so they are
/// caught and the chat says so instead. Each may name what to use instead.
/// A command the agent lists (a skill or custom command of that name) is
/// never caught, and Claude Code turns these down itself, for free. The
/// window's list also holds `rename` and `resume`; here those are the
/// terminal's own commands.
fn screen_only_of(agent: &str) -> &'static [(&'static str, &'static str)] {
    match agent {
        CODEX => &[
            ("status", USAGE),
            ("usage", USAGE),
            ("skills", "Type $ to pick a skill."),
            ("plan", MODE),
            ("permissions", MODE),
            ("approvals", MODE),
            ("title", "Name the chat with /rename."),
            ("fast", ""),
            ("diff", ""),
            ("fork", ""),
            ("undo", ""),
            ("side", ""),
            ("ps", ""),
            ("stop", ""),
            ("copy", ""),
            ("memory", ""),
            ("hooks", ""),
            ("plugins", ""),
            ("apps", ""),
            ("agent", ""),
            ("recap", ""),
            ("theme", ""),
            ("statusline", ""),
            ("settings", ""),
            ("experimental", ""),
            ("feedback", ""),
            ("archive", ""),
            ("logout", ""),
        ],
        ANTIGRAVITY => &[
            ("context", CONTEXT),
            ("diff", ""),
            ("mcp", ""),
            ("tasks", ""),
            ("rewind", ""),
            ("fork", ""),
            ("copy", ""),
            ("add-dir", ""),
        ],
        CURSOR => &[
            ("usage", USAGE),
            ("context", CONTEXT),
            ("ask", MODE),
            ("plan", MODE),
            ("fork", ""),
            ("rewind", ""),
            ("mcp", ""),
            ("commit", ""),
            ("changes", ""),
            ("about", ""),
            ("add-dir", ""),
        ],
        _ => &[],
    }
}

/// A command in the menu.
#[derive(Debug, Clone, PartialEq)]
pub struct Command {
    pub name: String,
    pub description: String,
    /// What it takes after the name, e.g. "<title>".
    pub hint: Option<String>,
    /// Other names that run it.
    pub aliases: Vec<String>,
    /// One of the terminal's own. Any other goes to the agent as typed.
    pub own: Option<Own>,
}

impl Command {
    /// The terminal's own commands that can't run without something after
    /// the name: picked from the menu they are filled in, not run.
    pub fn needs_more(&self) -> bool {
        self.own.is_some() && self.hint.as_deref().is_some_and(|hint| hint.starts_with('<'))
    }
}

fn own_commands() -> Vec<Command> {
    OWN.iter()
        .map(|c| Command {
            name: c.name.to_string(),
            description: c.description.to_string(),
            hint: c.hint.map(str::to_string),
            aliases: c.aliases.iter().map(|alias| alias.to_string()).collect(),
            own: Some(c.own),
        })
        .collect()
}

fn of_skill(skill: &SkillInfo) -> Command {
    Command {
        name: skill.name.clone(),
        description: skill.description.clone(),
        hint: None,
        aliases: Vec::new(),
        own: None,
    }
}

fn of_info(info: &CommandInfo) -> Command {
    Command {
        name: info.name.clone(),
        description: info.description.clone(),
        hint: info.hint.clone(),
        aliases: info.aliases.clone(),
        own: None,
    }
}

/// The terminal's own command a name (or one of its other names) stands for.
pub fn own(name: &str) -> Option<Own> {
    OWN.iter().find(|c| c.name == name || c.aliases.contains(&name)).map(|c| c.own)
}

/// Adds to `out` each of `more` whose name isn't taken yet.
fn add(out: &mut Vec<Command>, more: impl Iterator<Item = Command>) {
    for command in more {
        if !out.iter().any(|c| c.name == command.name) {
            out.push(command);
        }
    }
}

/// What `/` offers: the terminal's own commands, Tilde's skills (except on
/// Codex, which picks skills with `$`), the agent's commands as it listed
/// them (`listed`), and the skills found on disk (`installed`). In name order.
pub fn slash_commands(agent: &str, skills: &[SkillInfo], listed: &[CommandInfo], installed: &[CommandInfo]) -> Vec<Command> {
    let mut out = own_commands();
    // The agent's command of the same name as one of the terminal's own,
    // under any of its names, would never run: it isn't offered.
    let offered = |info: &&CommandInfo| !hidden(agent).contains(&info.name.as_str()) && !info.name.starts_with("__") && own(&info.name).is_none();
    if agent != CODEX {
        add(&mut out, skills.iter().filter(|skill| own(&skill.name).is_none()).map(of_skill));
    }
    add(&mut out, listed.iter().filter(|info| !(agent == CODEX && info.skill)).filter(offered).map(of_info));
    if agent != CODEX {
        add(&mut out, installed.iter().filter(offered).map(of_info));
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Codex's skills, picked with `$`: Tilde's, Codex's own and the ones on
/// disk. None for other agents.
pub fn dollar_skills(agent: &str, skills: &[SkillInfo], listed: &[CommandInfo], installed: &[CommandInfo]) -> Vec<Command> {
    if agent != CODEX {
        return Vec::new();
    }
    let mut out = Vec::new();
    add(&mut out, skills.iter().map(of_skill));
    add(&mut out, listed.iter().filter(|info| info.skill).map(of_info));
    add(&mut out, installed.iter().map(of_info));
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The commands for what is typed after `/`, best first: names (or other
/// names) that start with it, then names that hold it, then descriptions
/// that do. Each group stays in name order, but for the first: Enter runs
/// the top one, so there the command typed whole leads, then the
/// terminal's own (`/mo` is `/mode` before it is a skill named "mock…").
pub fn matching<'a>(list: &'a [Command], typed: &str) -> Vec<&'a Command> {
    let typed = typed.to_lowercase();
    if typed.is_empty() {
        return list.iter().collect();
    }
    let (mut starts, mut holds, mut describes) = (Vec::new(), Vec::new(), Vec::new());
    for command in list {
        let name = command.name.to_lowercase();
        if starts_with(command, &typed) {
            starts.push(command);
        } else if name.contains(&typed) {
            holds.push(command);
        } else if command.description.to_lowercase().contains(&typed) {
            describes.push(command);
        }
    }
    let whole = |command: &Command| command.name.to_lowercase() == typed || command.aliases.iter().any(|alias| alias.to_lowercase() == typed);
    starts.sort_by_key(|command| (!whole(command), command.own.is_none()));
    starts.into_iter().chain(holds).chain(describes).collect()
}

/// Whether what is typed after `/` is the start of the command's name, or
/// of another of its names: a match Enter can run without the user having
/// picked it out. A match by a word in the middle or in the description is
/// only offered.
pub fn starts_with(command: &Command, typed: &str) -> bool {
    let typed = typed.to_lowercase();
    command.name.to_lowercase().starts_with(&typed) || command.aliases.iter().any(|alias| alias.to_lowercase().starts_with(&typed))
}

/// The command a name (or one of its other names) stands for, if any.
pub fn find<'a>(list: &'a [Command], name: &str) -> Option<&'a Command> {
    list.iter().find(|c| c.name == name || c.aliases.iter().any(|alias| alias == name))
}

/// A message that is a command: its name and what follows it. A path
/// (`/usr/bin`) is not one.
pub fn typed(text: &str) -> Option<(&str, &str)> {
    let text = text.trim();
    let after = text.strip_prefix('/')?;
    let (name, rest) = after.split_once(char::is_whitespace).unwrap_or((after, ""));
    (!name.is_empty() && !name.contains('/')).then_some((name, rest.trim()))
}

/// What is being completed, when the message so far is the start of a
/// command and nothing else: the mark it starts with (`/`, or `$` for
/// Codex's skills) and the letters after it.
pub fn completing<'a>(agent: &str, text: &'a str) -> Option<(char, &'a str)> {
    let mark = text.chars().next()?;
    if mark != '/' && !(mark == '$' && agent == CODEX) {
        return None;
    }
    let rest = &text[1..];
    (!rest.contains(char::is_whitespace) && !rest.contains('/')).then_some((mark, rest))
}

/// What the chat says instead of sending a message that is one of the
/// agent's screen-only commands, or None to send it. `listed` is what `/`
/// offers for the agent.
pub fn screen_only(agent: &str, listed: &[Command], text: &str) -> Option<String> {
    let (name, _) = typed(text)?;
    let (_, instead) = screen_only_of(agent).iter().find(|(command, _)| *command == name)?;
    if find(listed, name).is_some() {
        return None;
    }
    let space = if instead.is_empty() { "" } else { " " };
    Some(format!("/{name} only works in {}'s own program.{space}{instead}", agent::label(agent)))
}

/// What `/help` prints: the terminal's own commands and the keys.
pub fn help() -> String {
    let mut out = String::from("Commands\n");
    for c in &OWN {
        let name = match c.hint {
            Some(hint) => format!("/{} {hint}", c.name),
            None => format!("/{}", c.name),
        };
        out.push_str(&format!("  {name:<18}{}\n", c.description));
    }
    out.push_str("  Any other /command goes to the agent. Type / to see them all.\n");
    out.push_str("Keys\n");
    for (key, does) in [
        ("enter", "Send"),
        ("ctrl+j", "New line"),
        ("tab", "Fill in the command picked"),
        ("esc", "Stop the agent"),
        ("shift+tab", "Next permission mode"),
        ("ctrl+c", "Clear what is typed, stop the agent, or (twice) quit"),
        ("ctrl+d", "Quit"),
    ] {
        out.push_str(&format!("  {key:<18}{does}\n"));
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(name: &str, description: &str) -> CommandInfo {
        CommandInfo {
            name: name.into(),
            description: description.into(),
            hint: None,
            aliases: Vec::new(),
            skill: false,
        }
    }

    fn skill(name: &str) -> CommandInfo {
        CommandInfo { skill: true, ..info(name, "") }
    }

    fn names(list: &[Command]) -> Vec<&str> {
        list.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn the_menu_holds_own_commands_skills_and_the_agents_in_name_order() {
        let skills = [SkillInfo { name: "tidy".into(), description: "Tidy up".into() }];
        let listed = [info("compact", "Free up context"), info("model", "Pick a model"), info("__internal", ""), info("review", "Review")];
        let installed = [skill("deploy"), skill("review")];
        let list = slash_commands(CLAUDE, &skills, &listed, &installed);
        assert_eq!(names(&list), ["chats", "compact", "deploy", "help", "login", "mode", "model", "new", "quit", "rename", "review", "tidy"]);
        // `/model` is the terminal's own, not the agent's.
        assert_eq!(find(&list, "model").unwrap().own, Some(Own::Model));
        assert_eq!(find(&list, "compact").unwrap().own, None);
    }

    #[test]
    fn an_agents_command_named_as_one_of_the_terminals_own_is_left_out() {
        // Under the name or another name of an own command, it could never run.
        let listed = [info("clear", "Clear"), info("exit", "Exit"), info("resume", "Resume"), info("help", "Help"), info("init", "Init")];
        let list = slash_commands(CODEX, &[], &listed, &[]);
        assert_eq!(names(&list), ["chats", "help", "init", "login", "mode", "model", "new", "quit", "rename"]);
        assert_eq!(find(&list, "exit").unwrap().own, Some(Own::Quit));
    }

    #[test]
    fn what_an_agent_lists_but_tilde_hides_is_not_offered() {
        let listed = [info("fast", ""), info("effort", ""), info("heapdump", ""), info("cost", "")];
        let list = slash_commands(CLAUDE, &[], &listed, &[]);
        assert!(find(&list, "cost").is_some());
        for hidden in ["fast", "effort", "heapdump"] {
            assert!(find(&list, hidden).is_none(), "{hidden}");
        }
        // Another agent's command of the same name is its own business.
        assert!(find(&slash_commands(CODEX, &[], &listed, &[]), "fast").is_some());
    }

    #[test]
    fn codex_picks_skills_with_a_dollar_and_the_others_with_a_slash() {
        let skills = [SkillInfo { name: "tidy".into(), description: String::new() }];
        let listed = [info("init", ""), skill("lint")];
        let installed = [skill("deploy")];
        let slash = slash_commands(CODEX, &skills, &listed, &installed);
        assert_eq!(names(&slash.iter().filter(|c| c.own.is_none()).cloned().collect::<Vec<_>>()), ["init"]);
        assert_eq!(names(&dollar_skills(CODEX, &skills, &listed, &installed)), ["deploy", "lint", "tidy"]);
        assert!(dollar_skills(CLAUDE, &skills, &listed, &installed).is_empty());
        assert!(find(&slash_commands(CLAUDE, &skills, &listed, &installed), "tidy").is_some());
    }

    #[test]
    fn matches_come_names_first_then_names_that_hold_it_then_descriptions() {
        let list = slash_commands(CLAUDE, &[], &[info("compact", "Free up context"), info("recompile", "Build again"), info("init", "Write a command file")], &[]);
        let found: Vec<&str> = matching(&list, "com").iter().map(|c| c.name.as_str()).collect();
        assert_eq!(found, ["compact", "recompile", "init"]);
        // Another name counts as a name.
        assert_eq!(matching(&list, "cl")[0].name, "new");
        assert_eq!(matching(&list, "ex")[0].name, "quit");
        assert_eq!(matching(&list, "").len(), list.len());
        assert!(matching(&list, "zzz").is_empty());
    }

    #[test]
    fn enter_runs_the_top_match_so_the_command_typed_whole_and_the_terminals_own_lead() {
        let listed = [info("mock-interview", "Practice"), info("mod", "Moderate"), info("modern", "Modernize"), info("cost-report", "Costs")];
        let list = slash_commands(CLAUDE, &[], &listed, &[]);
        let found = |typed: &str| matching(&list, typed).iter().map(|c| c.name.as_str()).collect::<Vec<_>>();
        // The terminal's own before the agent's, each in name order.
        assert_eq!(found("mo"), ["mode", "model", "mock-interview", "mod", "modern"]);
        // The one typed whole before all.
        assert_eq!(found("mod"), ["mod", "mode", "model", "modern"]);
        assert_eq!(found("model"), ["model"]);
        // Only a match by the start of a name is one Enter runs unasked.
        let top = |typed: &str| starts_with(matching(&list, typed)[0], typed);
        assert!(top("mo") && top("cost") && top("ex"));
        assert!(!top("report") && !top("practice"));
    }

    #[test]
    fn a_message_is_a_command_when_it_starts_with_a_slash_and_a_name() {
        assert_eq!(typed("/rename  My chat "), Some(("rename", "My chat")));
        assert_eq!(typed("  /new"), Some(("new", "")));
        assert_eq!(typed("/usr/bin/env is missing"), None);
        assert_eq!(typed("/"), None);
        assert_eq!(typed("not /one"), None);
    }

    #[test]
    fn a_command_is_completed_only_while_nothing_else_is_typed() {
        assert_eq!(completing(CLAUDE, "/"), Some(('/', "")));
        assert_eq!(completing(CLAUDE, "/mo"), Some(('/', "mo")));
        assert_eq!(completing(CLAUDE, "/mode plan"), None);
        assert_eq!(completing(CLAUDE, "/usr/bin"), None);
        assert_eq!(completing(CLAUDE, "hello /mo"), None);
        assert_eq!(completing(CLAUDE, "$li"), None);
        assert_eq!(completing(CODEX, "$li"), Some(('$', "li")));
        assert_eq!(completing(CLAUDE, ""), None);
    }

    #[test]
    fn a_screen_only_command_is_caught_unless_the_agent_lists_one_of_that_name() {
        let list = slash_commands(CODEX, &[], &[info("init", "")], &[]);
        assert_eq!(screen_only(CODEX, &list, "/diff").as_deref(), Some("/diff only works in Codex's own program."));
        assert_eq!(
            screen_only(CODEX, &list, "/plan the next step").as_deref(),
            Some("/plan only works in Codex's own program. Pick a mode with /mode.")
        );
        assert_eq!(screen_only(CODEX, &list, "/init"), None);
        assert_eq!(screen_only(CODEX, &list, "diff"), None);
        assert_eq!(screen_only(CLAUDE, &list, "/diff"), None);
        // A custom command of the name is the user's own: it is sent.
        let custom = slash_commands(CODEX, &[], &[info("diff", "My diff")], &[]);
        assert_eq!(screen_only(CODEX, &custom, "/diff"), None);
    }

    #[test]
    fn no_screen_only_command_is_shadowed_by_one_of_the_terminals_own() {
        for agent in agent::ALL {
            for (name, _) in screen_only_of(agent) {
                assert!(own(name).is_none(), "{agent}: /{name} never reaches the list");
            }
        }
    }

    #[test]
    fn only_a_command_that_cant_run_bare_is_filled_in() {
        let list = slash_commands(CLAUDE, &[], &[CommandInfo { hint: Some("<issue>".into()), ..info("fix", "") }], &[]);
        assert!(find(&list, "rename").unwrap().needs_more());
        assert!(!find(&list, "model").unwrap().needs_more());
        assert!(!find(&list, "fix").unwrap().needs_more());
    }

    #[test]
    fn help_lists_every_own_command() {
        let help = help();
        for c in &OWN {
            assert!(help.contains(&format!("/{}", c.name)), "{}", c.name);
        }
    }
}
