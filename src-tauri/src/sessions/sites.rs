//! The side panel's browser asking the user about a site: the agent's
//! browser tools may use localhost and the project's allowed sites; any
//! other site puts a question in the chat (allow once, always allow, deny).
//! Like the worktree question, the tool returns at once and the answer comes
//! as the agent's next message, so it works the same for every agent. The
//! rules for sites are in `crate::sites`.

use std::sync::Arc;

use super::SessionManager;
use crate::browser::Gate;
use crate::events::{AgentEvent, Decision};
use crate::sites;

/// The agent tried a site it may not use yet; the question waits for the user.
pub(super) struct SiteAsk {
    /// The ID naming the question on screen.
    card: String,
    site: String,
}

/// What the tool returns once the question is on screen.
fn waiting(site: &str) -> String {
    format!(
        "{site} isn't one of the sites this project allows. The user is being asked whether you may \
         use it. End your turn now. Their answer comes as your next message."
    )
}

/// Asked about another site while one question is open.
fn asked_already(site: &str) -> String {
    format!(
        "The user is already being asked about {site}. End your turn now. Their answer comes as your \
         next message."
    )
}

/// Put before the user's message when they write instead of answering.
const REPLIED: &str = "The user sent the message below instead of answering whether you may use \
that site in the browser. Go by it, and don't use that site unless they say so.";

impl SessionManager {
    /// The gate for one chat's browser tools (see `crate::browser::Gate`).
    /// `project`: the chat's project's main folder.
    pub fn site_gate(&self, session_id: &str, project: &str) -> Gate {
        let manager = self.clone();
        let id = session_id.to_string();
        let project = project.to_string();
        Arc::new(move |url| manager.check_site(&id, &project, url))
    }

    /// None when the agent may use the page; else the question goes on
    /// screen and this says what the agent is told.
    fn check_site(&self, session_id: &str, project: &str, url: &tauri::Url) -> Option<String> {
        if self.is_yolo(session_id) || sites::is_local(url) {
            return None;
        }
        let Some(site) = sites::site_of(url) else {
            return Some(format!("The browser can't use {url}."));
        };
        let list = self.0.store.browser_sites(project).unwrap_or_default();
        let once: Vec<String> = {
            let sessions = self.0.sessions.lock().unwrap();
            sessions
                .get(session_id)
                .map(|s| {
                    s.once_sites
                        .iter()
                        .filter(|(_, until)| s.turns_ended < *until)
                        .map(|(site, _)| site.clone())
                        .collect()
                })
                .unwrap_or_default()
        };
        if sites::allowed(url, &list, &once) {
            return None;
        }
        Some(self.ask_site(session_id, &site, url.as_str()))
    }

    /// Puts the question about `site` on screen, unless one is open already.
    fn ask_site(&self, session_id: &str, site: &str, url: &str) -> String {
        self.load_open_site_ask(session_id);
        let card = {
            let mut sessions = self.0.sessions.lock().unwrap();
            let Some(session) = sessions.get_mut(session_id) else {
                return "This chat isn't running.".to_string();
            };
            if let Some(open) = &session.site_ask {
                return asked_already(&open.site);
            }
            let card = uuid::Uuid::new_v4().to_string();
            session.site_ask = Some(SiteAsk {
                card: card.clone(),
                site: site.to_string(),
            });
            card
        };
        self.record(
            session_id,
            AgentEvent::SiteAsk {
                request_id: card,
                site: site.to_string(),
                url: url.to_string(),
            },
        );
        waiting(site)
    }

    /// Brings back a site question left open when the app last quit.
    /// Checked once per chat per run.
    fn load_open_site_ask(&self, session_id: &str) {
        {
            let mut sessions = self.0.sessions.lock().unwrap();
            let session = sessions.entry(session_id.to_string()).or_default();
            if std::mem::replace(&mut session.site_ask_checked, true) || session.site_ask.is_some() {
                return;
            }
        }
        let Ok(events) = self.0.store.events(session_id) else {
            return;
        };
        let mut open: Option<SiteAsk> = None;
        for event in events {
            match event {
                AgentEvent::SiteAsk { request_id, site, .. } => open = Some(SiteAsk { card: request_id, site }),
                AgentEvent::SiteChosen { request_id, .. }
                | AgentEvent::ApprovalAnswered { request_id, .. }
                | AgentEvent::ApprovalCancelled { request_id }
                    if open.as_ref().is_some_and(|a| a.card == request_id) =>
                {
                    open = None
                }
                _ => {}
            }
        }
        if let Some(session) = self.0.sessions.lock().unwrap().get_mut(session_id) {
            if session.site_ask.is_none() {
                session.site_ask = open;
            }
        }
    }

    /// The user wrote instead of answering: the question closes as a no.
    /// Returns the note to put before their message; None when none was open.
    pub(super) fn reply_closes_site_ask(&self, session_id: &str) -> Option<&'static str> {
        self.load_open_site_ask(session_id);
        let ask = self.0.sessions.lock().unwrap().get_mut(session_id).and_then(|s| s.site_ask.take())?;
        self.record(
            session_id,
            AgentEvent::ApprovalAnswered {
                request_id: ask.card,
                decision: Decision::Deny,
                answers: None,
            },
        );
        Some(REPLIED)
    }

    /// A turn ended: one-turn grants given before it count it.
    pub(super) fn site_turn_ended(&self, session_id: &str) {
        if let Some(session) = self.0.sessions.lock().unwrap().get_mut(session_id) {
            session.turns_ended += 1;
            let ended = session.turns_ended;
            session.once_sites.retain(|(_, until)| ended < *until);
        }
    }

    /// The user's answer about a site. Allow: the agent may use it for its
    /// next turn. Always allow: it joins the project's list. Deny: no. The
    /// agent is sent a note either way.
    pub async fn choose_site(&self, session_id: &str, request_id: &str, decision: Decision) -> Result<(), String> {
        self.load_open_site_ask(session_id);
        let (ask, busy, ended) = {
            let mut sessions = self.0.sessions.lock().unwrap();
            let session = sessions
                .get_mut(session_id)
                .filter(|s| s.site_ask.as_ref().is_some_and(|a| a.card == request_id))
                .ok_or("This question is no longer waiting for an answer")?;
            (session.site_ask.take().unwrap(), session.busy, session.turns_ended)
        };
        let site = ask.site;
        let note = match decision {
            Decision::Allow => {
                // Its next turn: the one the note starts, after the asking
                // turn's own end if that hasn't come yet.
                let until = ended + if busy { 2 } else { 1 };
                if let Some(session) = self.0.sessions.lock().unwrap().get_mut(session_id) {
                    session.once_sites.push((site.clone(), until));
                }
                format!("The user allowed {site} in the browser for this turn. Carry on.")
            }
            Decision::AlwaysAllow | Decision::AllowForever => {
                let saved = self.0.store.session(session_id)?.ok_or("That chat no longer exists")?;
                self.0.store.add_browser_site(&saved.project_path, &site)?;
                format!("The user added {site} to this project's allowed sites. Carry on.")
            }
            Decision::Deny => {
                format!("The user said no to using {site} in the browser. Don't open it again unless they ask.")
            }
        };
        self.record(
            session_id,
            AgentEvent::SiteChosen {
                request_id: request_id.to_string(),
                decision,
            },
        );
        self.send_note(session_id, &note).await
    }
}
