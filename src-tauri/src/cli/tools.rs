//! How tool calls are worded in the terminal: "read a.rs" for a call that is
//! done, "Reading a.rs" for one that is running, "waiting to read a.rs" for
//! one that waits to be allowed, and the lines an edit takes out and puts in.
//!
//! This is the Rust copy of `src/lib/tools.ts`, which words the same calls in
//! the window. The two must be kept in step: a change to the wording in one
//! belongs in the other. Tool names and input fields are Claude Code's; an
//! unknown tool falls back to its own name, so a new tool never breaks the
//! view.

use serde_json::Value;

/// The side panel's browser, driven by the agent (see browser.rs).
const BROWSER: &str = "mcp__tilde_browser__";
/// The project's terminal in the side panel, which the agent can read (see terminal.rs).
const TERMINAL: &str = "mcp__tilde_terminal__";
/// The project's earlier chats, which an agent can search and read (see chats.rs).
const CHATS: &str = "mcp__tilde_chats__";
/// The app's worktree tool, how every agent asks for a worktree (see sessions/worktrees.rs).
const WORKTREE: &str = "mcp__tilde_worktree__ask";
/// How an agent asks for a chat for each part of a piece of work (see sessions/new_chats.rs).
const NEW_CHATS: &str = "mcp__tilde_new_chats__start";
/// How a side chat's agent asks to become a chat of its own (see side_chat.rs).
const SIDE_MOVE: &str = "mcp__tilde_side__move";

/// One line of an edit: '+' or '-' and the line's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub sign: char,
    pub text: String,
}

/// A text field of a call's input, or "" when it is missing or isn't text.
fn field<'a>(input: &'a Value, key: &str) -> &'a str {
    input.get(key).and_then(Value::as_str).unwrap_or("")
}

/// The first of these fields that holds any text, or "".
fn first_field<'a>(input: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter().map(|key| field(input, key)).find(|text| !text.is_empty()).unwrap_or("")
}

/// A file's name without its folders, whichever way its slashes lean.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or(path)
}

/// Text cut to `max` characters, the last of them "…".
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(max - 1).collect();
    cut.push('…');
    cut
}

fn first_line(text: &str) -> &str {
    text.split('\n').next().unwrap_or(text)
}

/// A web address's host as JS `new URL(url).host` gives it: in lower case,
/// with its port unless that is the scheme's own. Text that isn't an address
/// comes back whole.
fn host(url: &str) -> String {
    url_host(url).unwrap_or_else(|| url.to_string())
}

/// Only as much of URL parsing as an address an agent fetches needs: a host
/// with letters outside ASCII is kept as written, where JS gives its punycode.
/// None where JS would refuse the address.
fn url_host(url: &str) -> Option<String> {
    let (scheme, rest) = url.trim_matches(|c: char| c <= ' ').split_once(':')?;
    let named = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !named {
        return None;
    }
    let own_port: Option<u16> = match scheme.to_ascii_lowercase().as_str() {
        "http" | "ws" => Some(80),
        "https" | "wss" => Some(443),
        "ftp" => Some(21),
        _ => None,
    };
    let web = own_port.is_some();
    let authority = if web {
        // A web address may have any number of slashes before its host, leaning either way.
        rest.trim_start_matches(['/', '\\']).split(['/', '\\', '?', '#']).next()?
    } else {
        // "mailto:someone" and the like have no host.
        match rest.strip_prefix("//") {
            Some(rest) => rest.split(['/', '?', '#']).next()?,
            None => return Some(String::new()),
        }
    };
    // What comes before an "@" is a user name and password.
    let address = authority.rsplit('@').next()?;
    // An IPv6 host has colons of its own, inside brackets.
    let colon = match address.find(']') {
        Some(end) if address.starts_with('[') => address[end..].find(':').map(|at| end + at),
        _ => address.find(':'),
    };
    let (name, port) = match colon {
        Some(at) => (&address[..at], &address[at + 1..]),
        None => (address, ""),
    };
    let port = match port {
        "" => None,
        digits if digits.bytes().all(|b| b.is_ascii_digit()) => Some(digits.parse::<u16>().ok()?),
        _ => return None,
    };
    if web && (name.is_empty() || name.contains(char::is_whitespace)) {
        return None;
    }
    let name = if web { name.to_lowercase() } else { name.to_string() };
    Some(match port.filter(|port| Some(*port) != own_port) {
        Some(port) => format!("{name}:{port}"),
        None => name,
    })
}

/// A tool's name as the app calls it today. The app's own tool groups were
/// `harness_*` before it was renamed (2026-11-21), and chats saved then hold
/// those names: read as the new ones, their lines keep their wording. The
/// other functions here expect a name that has been through this.
pub fn current_tool_name(name: &str) -> String {
    match name.strip_prefix("mcp__harness_") {
        Some(rest) => format!("mcp__tilde_{rest}"),
        None => name.to_string(),
    }
}

/// Which of the earlier-chats tools a call is ("search", "recent", "read"),
/// or None for another tool.
fn chats_tool(name: &str) -> Option<&str> {
    name.strip_prefix(CHATS).filter(|tool| !tool.is_empty())
}

/// One call three ways: past tense, present tense, and the form after "to".
type Wording = [String; 3];

/// Wording that is the same whatever the call's input.
fn phrase(past: &str, present: &str, to: &str) -> Wording {
    [past.to_string(), present.to_string(), to.to_string()]
}

/// Three forms of a verb, each followed by what the call acted on.
fn verb(past: &str, present: &str, to: &str, target: &str) -> Wording {
    [format!("{past} {target}"), format!("{present} {target}"), format!("{to} {target}")]
}

fn browser_wording(tool: &str, input: &Value) -> Wording {
    match tool {
        "open" => {
            let url = field(input, "url");
            let url = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url);
            let place = if input.get("new_tab") == Some(&Value::Bool(true)) { " in a new tab" } else { "" };
            verb("opened", "Opening", "open", &format!("{url}{place}"))
        }
        "tabs" => phrase("listed the browser's tabs", "Listing the browser's tabs", "list the browser's tabs"),
        "close" => verb("closed browser tab", "Closing browser tab", "close browser tab", field(input, "tab")),
        "read" => phrase("read the page", "Reading the page", "read the page"),
        "click" => verb("clicked", "Clicking", "click", &clip(first_field(input, &["text", "selector"]), 30)),
        "type" => phrase("typed into the page", "Typing into the page", "type into the page"),
        "console" => phrase("checked the page's console", "Checking the page's console", "check the page's console"),
        "run" => phrase("ran a script in the page", "Running a script in the page", "run a script in the page"),
        "screenshot" => phrase("looked at the page", "Looking at the page", "look at the page"),
        "resize" => {
            let size = match input.get("width").and_then(Value::as_f64).filter(|width| *width > 0.0) {
                Some(width) => format!("{} px wide", width.round()),
                None => "the panel's width".to_string(),
            };
            verb("set the page to", "Setting the page to", "set the page to", &size)
        }
        _ => phrase("used the browser", "Using the browser", "use the browser"),
    }
}

fn terminal_wording(tool: &str, input: &Value) -> Wording {
    if tool == "tabs" {
        return phrase("looked at the terminal tabs", "Looking at the terminal tabs", "look at the terminal tabs");
    }
    let tab = clip(field(input, "tab"), 30);
    let terminal = if tab.is_empty() { "the terminal".to_string() } else { format!("terminal {tab}") };
    verb("read", "Reading", "read", &terminal)
}

fn chats_wording(tool: &str, input: &Value) -> Wording {
    match tool {
        "search" => {
            let chats = format!("chats for “{}”", clip(field(input, "query"), 40));
            verb("searched", "Searching", "search", &chats)
        }
        "recent" => phrase("listed recent chats", "Listing recent chats", "list recent chats"),
        "read" => {
            // The window names the chat by its title once the read is back
            // (`chatTitle`). The terminal keeps no title, so it is "a chat".
            let doc = field(input, "doc");
            let read = if doc.is_empty() { "a chat".to_string() } else { format!("{} from a chat", clip(doc, 40)) };
            verb("read", "Reading", "read", &read)
        }
        _ => phrase("looked at earlier chats", "Looking at earlier chats", "look at earlier chats"),
    }
}

fn wording(name: &str, input: &Value) -> Wording {
    if let Some(tool) = name.strip_prefix(BROWSER) {
        return browser_wording(tool, input);
    }
    if let Some(tool) = name.strip_prefix(TERMINAL) {
        return terminal_wording(tool, input);
    }
    if let Some(tool) = name.strip_prefix(CHATS) {
        return chats_wording(tool, input);
    }
    let file = || file_name(first_field(input, &["file_path", "notebook_path"]));
    match name {
        "Read" => verb("read", "Reading", "read", file()),
        "Edit" | "MultiEdit" | "NotebookEdit" => verb("edited", "Editing", "edit", file()),
        "Write" => verb("wrote", "Writing", "write", file()),
        "Delete" => verb("deleted", "Deleting", "delete", file()),
        "Move" => verb("moved", "Moving", "move", file()),
        "Bash" => verb("ran", "Running", "run", &clip(first_line(field(input, "command")), 40)),
        "Grep" => verb("searched for", "Searching for", "search for", &clip(field(input, "pattern"), 30)),
        "Glob" => verb("listed", "Listing", "list", field(input, "pattern")),
        "WebFetch" => verb("fetched", "Fetching", "fetch", &host(field(input, "url"))),
        "WebSearch" => {
            let query = clip(field(input, "query"), 30);
            [format!("searched the web for {query}"), "Searching the web".to_string(), format!("search the web for {query}")]
        }
        "Task" | "Agent" => phrase("ran a subagent", "Running a subagent", "run a subagent"),
        "TodoWrite" | "TaskUpdate" => phrase("updated its task list", "Updating its task list", "update its task list"),
        // Claude Code 2.1.3xx keeps its task list with these instead of TodoWrite.
        "TaskCreate" => phrase("added a task", "Adding a task", "add a task"),
        "TaskList" | "TaskGet" => phrase("checked its task list", "Checking its task list", "check its task list"),
        "ExitPlanMode" => phrase("presented a plan", "Presenting a plan", "present a plan"),
        "AskUserQuestion" => phrase("asked a question", "Asking a question", "ask a question"),
        "ToolSearch" => phrase("looked up a tool", "Looking up a tool", "look up a tool"),
        // The app's worktree tool, and Claude Code's own one in older chats.
        WORKTREE | "EnterWorktree" => phrase("asked for a worktree", "Asking for a worktree", "ask for a worktree"),
        NEW_CHATS => phrase("asked to start chats", "Asking to start chats", "ask to start chats"),
        SIDE_MOVE => phrase("asked to move to the sidebar", "Asking to move to the sidebar", "ask to move to the sidebar"),
        _ => verb("used", "Using", "use", name),
    }
}

/// A call that ran, in the past tense: "read a.rs". The window's
/// "skipped ..." for a call the user declined is left to the caller.
pub fn past(name: &str, input: &Value) -> String {
    let [past, _, _] = wording(name, input);
    past
}

/// A call that is running: "Reading a.rs".
pub fn present(name: &str, input: &Value) -> String {
    let [_, present, _] = wording(name, input);
    present
}

/// A call that hasn't been allowed yet: "waiting to read a.rs".
pub fn pending(name: &str, input: &Value) -> String {
    let [_, _, to] = wording(name, input);
    format!("waiting to {to}")
}

/// A path as seen from the project folder, when it is inside it.
fn relative<'a>(path: &'a str, root: &str) -> &'a str {
    let base = root.strip_suffix(['/', '\\']).unwrap_or(root);
    match path.strip_prefix(base) {
        Some(rest) if !base.is_empty() && rest.starts_with(['/', '\\']) => &rest[1..],
        _ => path,
    }
}

/// One line naming the call in full, as (verb, target): ("Read", "src/a.rs").
/// `root` is the project folder, or "" to leave paths whole.
pub fn title(name: &str, input: &Value, root: &str) -> (String, String) {
    if let Some(tool) = chats_tool(name) {
        let target = if tool == "read" {
            // The chat by its ID: the window puts its title here once it has one.
            let parts = [field(input, "id"), field(input, "doc")];
            parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
        } else {
            field(input, "query").to_string()
        };
        return (format!("chats {tool}"), target);
    }
    let target = [
        relative(first_field(input, &["file_path", "notebook_path"]), root),
        first_line(field(input, "command")),
        first_field(input, &["pattern", "url", "query", "description"]),
    ]
    .into_iter()
    .find(|text| !text.is_empty())
    .unwrap_or("");
    (name.to_string(), target.to_string())
}

/// Tools whose output is worth showing under the call. This goes by the tool
/// alone: the caller also shows the output of any call that failed, and none
/// for a call the user declined.
pub fn shows_output(name: &str, _input: &Value) -> bool {
    // The chats a search found are its output.
    matches!(name, "Bash" | "Grep" | "Glob" | "WebSearch") || matches!(chats_tool(name), Some("search" | "recent"))
}

/// Removed and added lines of an edit, or None if this call isn't one.
pub fn diff_lines(name: &str, input: &Value) -> Option<Vec<DiffLine>> {
    // A final newline is not an extra line.
    fn lines(text: &str, sign: char) -> Vec<DiffLine> {
        if text.is_empty() {
            return Vec::new();
        }
        let text = text.strip_suffix('\n').unwrap_or(text);
        text.split('\n').map(|line| DiffLine { sign, text: line.to_string() }).collect()
    }
    /// What one edit takes out, then what it puts in.
    fn swap(edit: &Value) -> Vec<DiffLine> {
        let mut both = lines(field(edit, "old_string"), '-');
        both.extend(lines(field(edit, "new_string"), '+'));
        both
    }
    match name {
        "Edit" => Some(swap(input)),
        "MultiEdit" => Some(input.get("edits")?.as_array()?.iter().flat_map(swap).collect()),
        "Write" => Some(lines(field(input, "content"), '+')),
        _ => None,
    }
}

/// Lines (added, removed) by one call, from its `diff_lines`. A call the
/// user declined wrote nothing, so the caller leaves it out of any total.
pub fn edit_counts(lines: &[DiffLine]) -> (usize, usize) {
    let added = lines.iter().filter(|line| line.sign == '+').count();
    (added, lines.len() - added)
}

/// A plan request's (text, file): the file is where Claude Code keeps the plan.
pub fn plan_of(input: &Value) -> (String, String) {
    (field(input, "plan").to_string(), field(input, "planFilePath").to_string())
}

/// A tool result's content as text: the text itself, or its text parts one
/// per line, or anything else as JSON. The copy of `resultText` in
/// `src/lib/state/chat.svelte.ts`.
pub fn result_text(content: &Value) -> String {
    let part_text = |part: &Value| match part.get("text") {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => String::new(),
    };
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts.iter().map(part_text).collect::<Vec<_>>().join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A call's three lines: done, running, and waiting to be allowed.
    fn worded(name: &str, input: Value) -> [String; 3] {
        [past(name, &input), present(name, &input), pending(name, &input)]
    }

    fn diff(lines: &[(char, &str)]) -> Vec<DiffLine> {
        lines.iter().map(|&(sign, text)| DiffLine { sign, text: text.to_string() }).collect()
    }

    #[test]
    fn a_read_names_its_file() {
        assert_eq!(
            worded("Read", json!({ "file_path": "/p/src/a.rs" })),
            ["read a.rs", "Reading a.rs", "waiting to read a.rs"]
        );
        assert_eq!(past("Read", &json!({ "file_path": "C:\\p\\src\\a.rs" })), "read a.rs");
        // A path that ends in a slash has no last part, so it is kept whole.
        assert_eq!(past("Read", &json!({ "file_path": "/p/src/" })), "read /p/src/");
        assert_eq!(past("Read", &json!({})), "read ");
        assert_eq!(past("Read", &Value::Null), "read ");
    }

    #[test]
    fn file_tools_say_what_was_done_to_the_file() {
        let file = json!({ "file_path": "/p/src/a.rs" });
        for name in ["Edit", "MultiEdit"] {
            assert_eq!(worded(name, file.clone()), ["edited a.rs", "Editing a.rs", "waiting to edit a.rs"]);
        }
        assert_eq!(
            worded("NotebookEdit", json!({ "notebook_path": "C:\\p\\plots.ipynb" })),
            ["edited plots.ipynb", "Editing plots.ipynb", "waiting to edit plots.ipynb"]
        );
        assert_eq!(worded("Write", file.clone()), ["wrote a.rs", "Writing a.rs", "waiting to write a.rs"]);
        assert_eq!(worded("Delete", file.clone()), ["deleted a.rs", "Deleting a.rs", "waiting to delete a.rs"]);
        assert_eq!(worded("Move", file), ["moved a.rs", "Moving a.rs", "waiting to move a.rs"]);
    }

    #[test]
    fn a_command_is_worded_by_its_first_line() {
        assert_eq!(
            worded("Bash", json!({ "command": "npm test\nnpm run build", "description": "Run the tests" })),
            ["ran npm test", "Running npm test", "waiting to run npm test"]
        );
        // 40 characters at most, the last of them "…".
        let long = past("Bash", &json!({ "command": "x".repeat(41) }));
        assert_eq!(long, format!("ran {}…", "x".repeat(39)));
        assert_eq!(past("Bash", &json!({ "command": "x".repeat(40) })), format!("ran {}", "x".repeat(40)));
    }

    #[test]
    fn long_text_is_cut_by_characters_not_bytes() {
        assert_eq!(clip("héllo wörld", 6), "héllo…");
        assert_eq!(clip("héllo", 5), "héllo");
        assert_eq!(clip("日本語のテキスト", 4), "日本語…");
    }

    #[test]
    fn searches_name_what_they_looked_for() {
        assert_eq!(
            worded("Grep", json!({ "pattern": "fn main", "path": "/p" })),
            ["searched for fn main", "Searching for fn main", "waiting to search for fn main"]
        );
        assert_eq!(
            past("Grep", &json!({ "pattern": "a".repeat(31) })),
            format!("searched for {}…", "a".repeat(29))
        );
        // A glob is never cut short.
        let glob = format!("src/**/{}.svelte", "a".repeat(40));
        assert_eq!(
            worded("Glob", json!({ "pattern": glob })),
            [format!("listed {glob}"), format!("Listing {glob}"), format!("waiting to list {glob}")]
        );
    }

    #[test]
    fn a_fetch_names_the_site_and_a_web_search_its_query() {
        assert_eq!(
            worded("WebFetch", json!({ "url": "https://docs.rs/serde_json/latest/", "prompt": "What changed?" })),
            ["fetched docs.rs", "Fetching docs.rs", "waiting to fetch docs.rs"]
        );
        // A running web search doesn't say what for.
        assert_eq!(
            worded("WebSearch", json!({ "query": "rust url host" })),
            ["searched the web for rust url host", "Searching the web", "waiting to search the web for rust url host"]
        );
        assert_eq!(
            past("WebSearch", &json!({ "query": "q".repeat(31) })),
            format!("searched the web for {}…", "q".repeat(29))
        );
    }

    #[test]
    fn a_site_is_the_host_of_its_address() {
        assert_eq!(host("https://Example.COM/a/b?c#d"), "example.com");
        assert_eq!(host("http://localhost:1420/chat"), "localhost:1420");
        // A scheme's own port is left out.
        assert_eq!(host("https://example.com:443/"), "example.com");
        assert_eq!(host("http://example.com:80"), "example.com");
        assert_eq!(host("https://example.com:80"), "example.com:80");
        assert_eq!(host("https://user:secret@example.com:8443/a"), "example.com:8443");
        assert_eq!(host("http://[::1]:3000/"), "[::1]:3000");
        assert_eq!(host("https:\\\\example.com\\a"), "example.com");
        assert_eq!(host("mailto:someone@example.com"), "");
        // Not an address: the text comes back whole.
        assert_eq!(host("example.com/a"), "example.com/a");
        assert_eq!(host("https://"), "https://");
        assert_eq!(host("http://example.com:port/"), "http://example.com:port/");
        assert_eq!(host(""), "");
    }

    #[test]
    fn tasks_agents_plans_and_questions_have_set_wording() {
        let input = json!({ "description": "Look around", "prompt": "Find the tests" });
        for name in ["Task", "Agent"] {
            assert_eq!(worded(name, input.clone()), ["ran a subagent", "Running a subagent", "waiting to run a subagent"]);
        }
        for name in ["TodoWrite", "TaskUpdate"] {
            assert_eq!(
                worded(name, json!({})),
                ["updated its task list", "Updating its task list", "waiting to update its task list"]
            );
        }
        assert_eq!(worded("TaskCreate", json!({})), ["added a task", "Adding a task", "waiting to add a task"]);
        for name in ["TaskList", "TaskGet"] {
            assert_eq!(
                worded(name, json!({})),
                ["checked its task list", "Checking its task list", "waiting to check its task list"]
            );
        }
        assert_eq!(
            worded("ExitPlanMode", json!({ "plan": "1. Do it" })),
            ["presented a plan", "Presenting a plan", "waiting to present a plan"]
        );
        assert_eq!(
            worded("AskUserQuestion", json!({ "questions": [] })),
            ["asked a question", "Asking a question", "waiting to ask a question"]
        );
        assert_eq!(
            worded("ToolSearch", json!({ "query": "select:WebFetch" })),
            ["looked up a tool", "Looking up a tool", "waiting to look up a tool"]
        );
    }

    #[test]
    fn browser_calls_say_what_was_done_to_the_page() {
        let browser = |tool: &str, input: Value| worded(&format!("mcp__tilde_browser__{tool}"), input);
        assert_eq!(
            browser("open", json!({ "url": "http://localhost:1420/chat" })),
            ["opened localhost:1420/chat", "Opening localhost:1420/chat", "waiting to open localhost:1420/chat"]
        );
        assert_eq!(
            browser("open", json!({ "url": "https://docs.rs", "new_tab": true }))[0],
            "opened docs.rs in a new tab"
        );
        assert_eq!(browser("open", json!({ "url": "https://docs.rs", "new_tab": "yes" }))[0], "opened docs.rs");
        assert_eq!(
            browser("tabs", json!({})),
            ["listed the browser's tabs", "Listing the browser's tabs", "waiting to list the browser's tabs"]
        );
        assert_eq!(
            browser("close", json!({ "tab": "t2" })),
            ["closed browser tab t2", "Closing browser tab t2", "waiting to close browser tab t2"]
        );
        assert_eq!(browser("read", json!({})), ["read the page", "Reading the page", "waiting to read the page"]);
        assert_eq!(
            browser("click", json!({ "text": "Sign in", "selector": "button.go" })),
            ["clicked Sign in", "Clicking Sign in", "waiting to click Sign in"]
        );
        assert_eq!(browser("click", json!({ "selector": "button.go" }))[0], "clicked button.go");
        assert_eq!(browser("click", json!({ "selector": "s".repeat(31) }))[0], format!("clicked {}…", "s".repeat(29)));
        assert_eq!(
            browser("type", json!({ "text": "hello" })),
            ["typed into the page", "Typing into the page", "waiting to type into the page"]
        );
        assert_eq!(
            browser("console", json!({})),
            ["checked the page's console", "Checking the page's console", "waiting to check the page's console"]
        );
        assert_eq!(
            browser("run", json!({ "script": "1 + 1" })),
            ["ran a script in the page", "Running a script in the page", "waiting to run a script in the page"]
        );
        assert_eq!(
            browser("screenshot", json!({})),
            ["looked at the page", "Looking at the page", "waiting to look at the page"]
        );
        assert_eq!(
            browser("resize", json!({ "width": 390.4 })),
            ["set the page to 390 px wide", "Setting the page to 390 px wide", "waiting to set the page to 390 px wide"]
        );
        for input in [json!({ "width": 0 }), json!({ "width": "390" }), json!({})] {
            assert_eq!(browser("resize", input)[0], "set the page to the panel's width");
        }
        assert_eq!(
            browser("zoom", json!({})),
            ["used the browser", "Using the browser", "waiting to use the browser"]
        );
    }

    #[test]
    fn terminal_calls_name_the_tab_they_read() {
        assert_eq!(
            worded("mcp__tilde_terminal__tabs", json!({})),
            ["looked at the terminal tabs", "Looking at the terminal tabs", "waiting to look at the terminal tabs"]
        );
        assert_eq!(
            worded("mcp__tilde_terminal__read", json!({ "tab": "dev server" })),
            ["read terminal dev server", "Reading terminal dev server", "waiting to read terminal dev server"]
        );
        assert_eq!(
            worded("mcp__tilde_terminal__read", json!({})),
            ["read the terminal", "Reading the terminal", "waiting to read the terminal"]
        );
        assert_eq!(
            past("mcp__tilde_terminal__read", &json!({ "tab": "t".repeat(31) })),
            format!("read terminal {}…", "t".repeat(29))
        );
    }

    #[test]
    fn chats_calls_name_the_search_or_the_chat_they_read() {
        assert_eq!(
            worded("mcp__tilde_chats__search", json!({ "query": "sidebar padding" })),
            [
                "searched chats for “sidebar padding”",
                "Searching chats for “sidebar padding”",
                "waiting to search chats for “sidebar padding”"
            ]
        );
        assert_eq!(
            past("mcp__tilde_chats__search", &json!({ "query": "q".repeat(41) })),
            format!("searched chats for “{}…”", "q".repeat(39))
        );
        assert_eq!(
            worded("mcp__tilde_chats__recent", json!({})),
            ["listed recent chats", "Listing recent chats", "waiting to list recent chats"]
        );
        assert_eq!(
            worded("mcp__tilde_chats__read", json!({ "id": "4a98a9ed" })),
            ["read a chat", "Reading a chat", "waiting to read a chat"]
        );
        let doc = json!({ "id": "4a98a9ed", "doc": "plan.md" });
        assert_eq!(past("mcp__tilde_chats__read", &doc), "read plan.md from a chat");
        assert_eq!(
            past("mcp__tilde_chats__read", &json!({ "doc": "d".repeat(41) })),
            format!("read {}… from a chat", "d".repeat(39))
        );
        assert_eq!(
            worded("mcp__tilde_chats__forget", json!({})),
            ["looked at earlier chats", "Looking at earlier chats", "waiting to look at earlier chats"]
        );
    }

    #[test]
    fn requests_for_a_worktree_or_new_chats_say_what_was_asked() {
        for name in ["mcp__tilde_worktree__ask", "EnterWorktree"] {
            assert_eq!(
                worded(name, json!({ "name": "bump dependencies" })),
                ["asked for a worktree", "Asking for a worktree", "waiting to ask for a worktree"]
            );
        }
        assert_eq!(
            worded("mcp__tilde_new_chats__start", json!({ "parts": [] })),
            ["asked to start chats", "Asking to start chats", "waiting to ask to start chats"]
        );
        assert_eq!(
            worded("mcp__tilde_side__move", json!({})),
            ["asked to move to the sidebar", "Asking to move to the sidebar", "waiting to ask to move to the sidebar"]
        );
    }

    #[test]
    fn an_unknown_tool_goes_by_its_own_name() {
        assert_eq!(
            worded("Frobnicate", json!({ "file_path": "/p/a.rs" })),
            ["used Frobnicate", "Using Frobnicate", "waiting to use Frobnicate"]
        );
        // So does a tool of an MCP server the app doesn't word, its own included.
        assert_eq!(
            worded("mcp__github__create_issue", json!({ "title": "A bug" })),
            ["used mcp__github__create_issue", "Using mcp__github__create_issue", "waiting to use mcp__github__create_issue"]
        );
        assert_eq!(past("mcp__tilde_panel__show", &json!({})), "used mcp__tilde_panel__show");
    }

    #[test]
    fn old_harness_names_read_as_the_new_ones() {
        assert_eq!(current_tool_name("mcp__harness_browser__open"), "mcp__tilde_browser__open");
        assert_eq!(current_tool_name("mcp__harness_worktree__ask"), "mcp__tilde_worktree__ask");
        assert_eq!(current_tool_name("mcp__tilde_chats__read"), "mcp__tilde_chats__read");
        assert_eq!(current_tool_name("mcp__github__harness_check"), "mcp__github__harness_check");
        assert_eq!(current_tool_name("Read"), "Read");

        let name = current_tool_name("mcp__harness_terminal__read");
        assert_eq!(past(&name, &json!({ "tab": "dev" })), "read terminal dev");
        // An old name that hasn't been through it is one more unknown tool.
        assert_eq!(past("mcp__harness_terminal__read", &json!({})), "used mcp__harness_terminal__read");
    }

    #[test]
    fn a_title_names_the_call_in_full() {
        let title = |name: &str, input: Value, root: &str| {
            let (verb, target) = super::title(name, &input, root);
            format!("{verb} {target}")
        };
        // A file inside the project folder is seen from it.
        assert_eq!(title("Read", json!({ "file_path": "/p/src/a.rs" }), "/p"), "Read src/a.rs");
        assert_eq!(title("Read", json!({ "file_path": "/p/src/a.rs" }), "/p/"), "Read src/a.rs");
        assert_eq!(title("Edit", json!({ "file_path": "C:\\p\\src\\a.rs" }), "C:\\p"), "Edit src\\a.rs");
        assert_eq!(title("Edit", json!({ "file_path": "C:\\p\\src\\a.rs" }), "C:\\p\\"), "Edit src\\a.rs");
        assert_eq!(title("NotebookEdit", json!({ "notebook_path": "/p/n.ipynb" }), "/p"), "NotebookEdit n.ipynb");
        // One outside it, or beside it with a longer name, is kept whole.
        assert_eq!(title("Read", json!({ "file_path": "/q/a.rs" }), "/p"), "Read /q/a.rs");
        assert_eq!(title("Read", json!({ "file_path": "/project/a.rs" }), "/p"), "Read /project/a.rs");
        assert_eq!(title("Read", json!({ "file_path": "/p/src/a.rs" }), ""), "Read /p/src/a.rs");

        assert_eq!(title("Bash", json!({ "command": "npm test\nnpm run build", "description": "Test" }), "/p"), "Bash npm test");
        assert_eq!(title("Grep", json!({ "pattern": "fn main", "path": "/p" }), "/p"), "Grep fn main");
        assert_eq!(title("WebFetch", json!({ "url": "https://docs.rs/a" }), "/p"), "WebFetch https://docs.rs/a");
        assert_eq!(title("WebSearch", json!({ "query": "rust url host" }), "/p"), "WebSearch rust url host");
        assert_eq!(title("Agent", json!({ "description": "Look around", "prompt": "..." }), "/p"), "Agent Look around");
        assert_eq!(title("TaskList", json!({}), "/p"), "TaskList ");
    }

    #[test]
    fn a_chats_call_is_titled_by_its_search_or_its_chat() {
        let title = |name: &str, input: Value| super::title(name, &input, "/p");
        let pair = |verb: &str, target: &str| (verb.to_string(), target.to_string());
        assert_eq!(
            title("mcp__tilde_chats__search", json!({ "query": "sidebar padding" })),
            pair("chats search", "sidebar padding")
        );
        assert_eq!(title("mcp__tilde_chats__recent", json!({})), pair("chats recent", ""));
        assert_eq!(
            title("mcp__tilde_chats__read", json!({ "id": "4a98a9ed", "doc": "plan.md" })),
            pair("chats read", "4a98a9ed · plan.md")
        );
        assert_eq!(title("mcp__tilde_chats__read", json!({ "id": "4a98a9ed" })), pair("chats read", "4a98a9ed"));
        assert_eq!(title("mcp__tilde_chats__read", json!({ "doc": "plan.md" })), pair("chats read", "plan.md"));
    }

    #[test]
    fn only_some_tools_show_their_output() {
        for name in ["Bash", "Grep", "Glob", "WebSearch", "mcp__tilde_chats__search", "mcp__tilde_chats__recent"] {
            assert!(shows_output(name, &json!({})), "{name}");
        }
        for name in ["Read", "Edit", "WebFetch", "Agent", "mcp__tilde_chats__read", "mcp__tilde_browser__read", "Frobnicate"] {
            assert!(!shows_output(name, &json!({})), "{name}");
        }
    }

    #[test]
    fn an_edit_is_the_lines_it_takes_out_then_the_ones_it_puts_in() {
        let edit = json!({ "file_path": "/p/a.rs", "old_string": "let a = 1;\nlet b = 2;", "new_string": "let a = 3;" });
        assert_eq!(
            diff_lines("Edit", &edit),
            Some(diff(&[('-', "let a = 1;"), ('-', "let b = 2;"), ('+', "let a = 3;")]))
        );
        // A final newline is not an extra line, but a blank line is a line.
        assert_eq!(
            diff_lines("Edit", &json!({ "old_string": "a\n", "new_string": "a\n\nb\n" })),
            Some(diff(&[('-', "a"), ('+', "a"), ('+', ""), ('+', "b")]))
        );
        assert_eq!(diff_lines("Edit", &json!({ "old_string": "\n", "new_string": "" })), Some(diff(&[('-', "")])));
        assert_eq!(diff_lines("Edit", &json!({})), Some(vec![]));
    }

    #[test]
    fn a_write_adds_every_line_and_a_multi_edit_joins_its_edits() {
        assert_eq!(
            diff_lines("Write", &json!({ "file_path": "/p/a.md", "content": "# Title\n\nText\n" })),
            Some(diff(&[('+', "# Title"), ('+', ""), ('+', "Text")]))
        );
        assert_eq!(diff_lines("Write", &json!({ "content": "" })), Some(vec![]));

        let edits = json!({ "file_path": "/p/a.rs", "edits": [
            { "old_string": "a", "new_string": "b" },
            { "old_string": "", "new_string": "c\nd" },
            { "old_string": "e", "new_string": "" },
        ] });
        assert_eq!(
            diff_lines("MultiEdit", &edits),
            Some(diff(&[('-', "a"), ('+', "b"), ('+', "c"), ('+', "d"), ('-', "e")]))
        );
    }

    #[test]
    fn a_call_that_is_not_an_edit_has_no_diff() {
        assert_eq!(diff_lines("Read", &json!({ "file_path": "/p/a.rs" })), None);
        assert_eq!(diff_lines("NotebookEdit", &json!({ "new_source": "x" })), None);
        assert_eq!(diff_lines("Bash", &json!({ "old_string": "a", "new_string": "b" })), None);
        assert_eq!(diff_lines("MultiEdit", &json!({ "file_path": "/p/a.rs" })), None);
        assert_eq!(diff_lines("MultiEdit", &json!({ "edits": "none" })), None);
    }

    #[test]
    fn edit_counts_tell_added_lines_from_removed_ones() {
        let edit = json!({ "old_string": "a\nb", "new_string": "c\nd\ne" });
        assert_eq!(edit_counts(&diff_lines("Edit", &edit).unwrap()), (3, 2));
        assert_eq!(edit_counts(&diff_lines("Write", &json!({ "content": "a\nb\n" })).unwrap()), (2, 0));
        assert_eq!(edit_counts(&[]), (0, 0));
    }

    #[test]
    fn a_plan_is_its_text_and_the_file_it_is_kept_in() {
        let input = json!({ "plan": "1. Do it\n2. Check it", "planFilePath": "/home/.claude/plans/calm-river.md" });
        assert_eq!(plan_of(&input), ("1. Do it\n2. Check it".to_string(), "/home/.claude/plans/calm-river.md".to_string()));
        assert_eq!(plan_of(&json!({ "plan": 3 })), (String::new(), String::new()));
        assert_eq!(plan_of(&Value::Null), (String::new(), String::new()));
    }

    #[test]
    fn a_result_reads_as_text_whatever_its_shape() {
        assert_eq!(result_text(&json!("ok\nfine")), "ok\nfine");
        // Text parts go one per line; a part without text is an empty line.
        assert_eq!(
            result_text(&json!([
                { "type": "text", "text": "one" },
                { "type": "image", "source": {} },
                { "type": "text", "text": "two" },
            ])),
            "one\n\ntwo"
        );
        assert_eq!(result_text(&json!([])), "");
        assert_eq!(result_text(&Value::Null), "");
        assert_eq!(result_text(&json!({ "code": 1 })), "{\"code\":1}");
        assert_eq!(result_text(&json!(42)), "42");
        assert_eq!(result_text(&json!(false)), "false");
    }
}
