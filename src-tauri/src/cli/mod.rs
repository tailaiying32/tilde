//! Tilde in a terminal. The same program is the app and the command: started
//! with `cli` as its first argument (which the `tilde` launcher script does,
//! see `Home::write_cli_command`) it runs a chat in the terminal it was
//! started from, on the same chats, agents and settings as the window, and
//! never opens one.

mod agents;
mod app;
mod commands;
mod core;
mod input;
#[cfg(unix)]
pub mod install;
mod logo;
mod markdown;
mod menu;
mod print;
mod prompt;
mod render;
mod text;
mod tools;
mod view;

use agents::Asked;

/// The first argument that asks for the terminal. A marker of our own,
/// since the system can hand a windowed app arguments of its own.
const MARKER: &str = "cli";

const HELP: &str = "\
Tilde in the terminal.

Usage:
  tilde [message]           Start a chat in this folder. A message is sent at once.
  tilde -c [message]        Go on with this folder's latest chat.
  tilde resume [id]         Open a saved chat: pick one, or name it by its ID.
  tilde list [--all]        List this folder's chats, or every project's.
  tilde -p <message>        Send one message, print the reply, and leave.

Options:
  -c, --continue            This folder's latest chat
  -p, --print               Not interactive: the reply goes to standard output
                            and what the agent did to standard error. Nobody
                            can be asked, so what needs approval is refused:
                            pick a mode that allows it. Works with -c and
                            resume, and reads the message from a pipe.
      --agent <name>        claude-code, codex, antigravity or cursor
      --model <name>        A model of that agent, as /model lists them
      --effort <level>      An effort level of that model
      --mode <mode>         A permission mode of that agent, as /mode lists them
  -h, --help                Show this
  -V, --version             Show the version

A message that starts with a dash, or with the word resume or list, goes
after two dashes: tilde -- list the files here

In a chat:
  enter                     Send
  ctrl+j                    New line
  /                         Commands: /help lists Tilde's own
  esc                       Stop the agent
  shift+tab                 Next permission mode
  ctrl+c                    Clear what is typed, stop the agent, or (twice) quit
  ctrl+d                    Quit
";

/// Which chat a run opens.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum Which {
    #[default]
    New,
    /// The latest chat of this folder's project.
    Latest,
    /// The chat whose ID starts with this. None: the user picks from a list.
    Saved(Option<String>),
}

/// A chat to run, as the arguments ask for it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Start {
    pub which: Which,
    /// Sent at once.
    pub message: Option<String>,
    /// `-p`: send the message, print the reply, and leave.
    pub print: bool,
    /// The agent, model, effort and mode named.
    pub asked: Asked,
}

/// What the arguments after the marker ask for.
#[derive(Debug, PartialEq)]
enum Command {
    Chat(Start),
    List { all: bool },
    Help,
    Version,
}

/// Runs in the terminal when the program was started for it, and returns
/// the exit code. `None` means it wasn't: the window should open as usual.
pub fn maybe_run() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()? != MARKER {
        return None;
    }
    let args: Vec<String> = args.map(|arg| arg.to_string_lossy().into_owned()).collect();
    Some(match parse(&args) {
        Ok(Command::Help) => {
            print!("{HELP}");
            0
        }
        Ok(Command::Version) => {
            println!("tilde {}", env!("CARGO_PKG_VERSION"));
            0
        }
        Ok(Command::List { all }) => print::list(all),
        Ok(Command::Chat(start)) => {
            // The log's lines would land in the middle of the chat.
            crate::log::file_only();
            if start.print { tauri::async_runtime::block_on(print::run(start)) } else { tauri::async_runtime::block_on(app::run(start)) }
        }
        Err(e) => {
            eprintln!("tilde: {e}\nTry `tilde --help`.");
            2
        }
    })
}

/// Reads the arguments. Everything that isn't an option is the message, so
/// it needs no quotes; `--` ends the options for a message that starts with
/// a dash. `resume` and `list` are commands only as the first word.
fn parse(args: &[String]) -> Result<Command, String> {
    let mut words: Vec<&str> = Vec::new();
    let mut options = true;
    // Before `--`, the first word may be a command; after it, words are only words.
    let mut plain_from: Option<usize> = None;
    let mut start = Start::default();
    let mut latest = false;
    let mut all = false;
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        if !options || arg == "-" || !arg.starts_with('-') {
            words.push(arg);
            continue;
        }
        // `--name=value` and `--name value` are the same.
        let (name, mut given) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (arg, None),
        };
        match name {
            "--" => {
                options = false;
                plain_from = Some(words.len());
            }
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "-c" | "--continue" => latest = true,
            "-p" | "--print" => start.print = true,
            "--all" => all = true,
            "--agent" => start.asked.agent = Some(value(name, &mut given, &mut args)?),
            "--model" => start.asked.model = Some(value(name, &mut given, &mut args)?),
            "--effort" => start.asked.effort = Some(value(name, &mut given, &mut args)?),
            "--mode" => start.asked.mode = Some(value(name, &mut given, &mut args)?),
            other => return Err(format!("there is no option {other}")),
        }
        if given.is_some() {
            return Err(format!("{name} takes no value"));
        }
    }

    let command = words.first().copied().filter(|_| plain_from != Some(0));
    let as_message = |word: &str| format!("To send a message that starts with that word: tilde -- {word} …");
    if command == Some("list") {
        if words.len() > 1 {
            return Err(format!("list takes no words. {}", as_message("list")));
        }
        if latest || start.print || start.asked != Asked::default() {
            return Err("list takes only --all".to_string());
        }
        return Ok(Command::List { all });
    }
    if all {
        return Err("--all goes with list".to_string());
    }
    if command == Some("resume") {
        if latest {
            return Err("-c and resume both name a chat. Use one.".to_string());
        }
        words.remove(0);
        let id = match words.first() {
            // What follows two dashes is the message.
            Some(_) if plain_from == Some(1) => None,
            // An ID is the start of a UUID; anything else was meant as words.
            Some(word) if word.chars().all(|c| c.is_ascii_hexdigit() || c == '-') => Some(words.remove(0).to_string()),
            Some(_) => return Err(format!("resume takes a chat's ID, as `tilde list` shows them. {}", as_message("resume"))),
            None => None,
        };
        if start.print && id.is_none() {
            return Err("with -p, resume needs the chat's ID, as `tilde list` shows them".to_string());
        }
        start.which = Which::Saved(id);
    } else if latest {
        start.which = Which::Latest;
    }
    let message = words.join(" ");
    start.message = (!message.trim().is_empty()).then_some(message);
    Ok(Command::Chat(start))
}

/// An option's value: what follows `=`, or the next argument.
fn value<'a>(name: &str, given: &mut Option<&'a str>, args: &mut impl Iterator<Item = &'a str>) -> Result<String, String> {
    match given.take().or_else(|| args.next()) {
        Some(value) if !value.is_empty() => Ok(value.to_string()),
        _ => Err(format!("{name} needs a value")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Command, String> {
        parse(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
    }

    fn chat(args: &[&str]) -> Start {
        match parsed(args) {
            Ok(Command::Chat(start)) => start,
            other => panic!("{args:?} gave {other:?}"),
        }
    }

    #[test]
    fn no_arguments_start_an_empty_chat() {
        assert_eq!(chat(&[]), Start::default());
    }

    #[test]
    fn the_words_given_are_the_first_message() {
        let message = Some("fix the failing test".to_string());
        assert_eq!(chat(&["fix the failing test"]).message, message);
        assert_eq!(chat(&["fix", "the", "failing", "test"]).message, message);
    }

    #[test]
    fn help_and_version_are_asked_for_by_option() {
        assert_eq!(parsed(&["--help"]), Ok(Command::Help));
        assert_eq!(parsed(&["-h"]), Ok(Command::Help));
        assert_eq!(parsed(&["--version"]), Ok(Command::Version));
        assert_eq!(parsed(&["-V"]), Ok(Command::Version));
    }

    #[test]
    fn an_option_it_doesnt_know_is_refused() {
        assert!(parsed(&["--nope"]).unwrap_err().contains("--nope"));
    }

    #[test]
    fn a_message_can_start_with_a_dash_after_two_dashes() {
        assert_eq!(chat(&["--", "--help", "me read this flag"]).message.as_deref(), Some("--help me read this flag"));
        // A dash alone is a word, not an option.
        assert_eq!(chat(&["-"]).message.as_deref(), Some("-"));
    }

    #[test]
    fn continue_opens_the_latest_chat_with_or_without_a_message() {
        assert_eq!(chat(&["-c"]), Start { which: Which::Latest, ..Start::default() });
        let start = chat(&["--continue", "now", "the", "tests"]);
        assert_eq!((start.which, start.message.as_deref()), (Which::Latest, Some("now the tests")));
    }

    #[test]
    fn resume_takes_an_id_or_asks_which() {
        assert_eq!(chat(&["resume"]).which, Which::Saved(None));
        let start = chat(&["resume", "a1b2c3d4"]);
        assert_eq!((start.which, start.message), (Which::Saved(Some("a1b2c3d4".into())), None));
        let start = chat(&["resume", "a1b2c3d4", "go", "on"]);
        assert_eq!((start.which, start.message.as_deref()), (Which::Saved(Some("a1b2c3d4".into())), Some("go on")));
        // Words after it that are no ID were meant as a message: say how to send one.
        let why = parsed(&["resume", "the", "work"]).unwrap_err();
        assert!(why.contains("tilde -- resume"), "{why}");
        assert!(parsed(&["-c", "resume"]).unwrap_err().contains("Use one"));
    }

    #[test]
    fn resume_and_list_are_words_after_two_dashes_or_later_in_a_message() {
        assert_eq!(chat(&["--", "resume", "the", "work"]), Start { message: Some("resume the work".into()), ..Start::default() });
        assert_eq!(chat(&["--", "list", "the", "files"]).message.as_deref(), Some("list the files"));
        assert_eq!(chat(&["please", "list", "the", "files"]).message.as_deref(), Some("please list the files"));
        // After `resume`, two dashes start the message: no ID was given.
        let start = chat(&["resume", "--", "abc", "is", "odd"]);
        assert_eq!((start.which, start.message.as_deref()), (Which::Saved(None), Some("abc is odd")));
    }

    #[test]
    fn list_lists_and_takes_only_all() {
        assert_eq!(parsed(&["list"]), Ok(Command::List { all: false }));
        assert_eq!(parsed(&["list", "--all"]), Ok(Command::List { all: true }));
        assert_eq!(parsed(&["--all", "list"]), Ok(Command::List { all: true }));
        assert!(parsed(&["list", "the", "files"]).unwrap_err().contains("tilde -- list"));
        assert!(parsed(&["list", "-p"]).unwrap_err().contains("only --all"));
        assert!(parsed(&["--all"]).unwrap_err().contains("goes with list"));
    }

    #[test]
    fn print_takes_its_message_from_the_words_and_goes_with_a_saved_chat() {
        let start = chat(&["-p", "say", "hi"]);
        assert!(start.print);
        assert_eq!(start.message.as_deref(), Some("say hi"));
        let start = chat(&["-c", "-p", "and now?"]);
        assert_eq!((start.print, start.which), (true, Which::Latest));
        let start = chat(&["--print", "resume", "a1b2", "and now?"]);
        assert_eq!((start.print, start.which, start.message.as_deref()), (true, Which::Saved(Some("a1b2".into())), Some("and now?")));
        // Nobody is there to pick from a list.
        assert!(parsed(&["-p", "resume"]).unwrap_err().contains("needs the chat's ID"));
    }

    #[test]
    fn the_agent_model_effort_and_mode_can_be_named() {
        let start = chat(&["--agent", "codex", "--model=gpt-9", "--effort", "high", "--mode=plan", "sketch", "it"]);
        assert_eq!(
            start.asked,
            Asked {
                agent: Some("codex".into()),
                model: Some("gpt-9".into()),
                effort: Some("high".into()),
                mode: Some("plan".into()),
            }
        );
        assert_eq!(start.message.as_deref(), Some("sketch it"));
        assert!(parsed(&["--agent"]).unwrap_err().contains("--agent needs a value"));
        assert!(parsed(&["--model="]).unwrap_err().contains("--model needs a value"));
        assert!(parsed(&["--print=yes"]).unwrap_err().contains("--print takes no value"));
    }
}
