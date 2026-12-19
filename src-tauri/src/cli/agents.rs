//! Each agent's permission modes, as the terminal offers them. The Rust
//! copy of `agentModes` and `defaultMode` in `src/lib/models.ts`: keep the
//! two in step.

use crate::agent::{ANTIGRAVITY, CODEX, CURSOR};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{ALL, CLAUDE};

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
