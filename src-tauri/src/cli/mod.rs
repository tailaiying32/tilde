//! Tilde in a terminal. The same program is the app and the command: started
//! with `cli` as its first argument (which the `tilde` launcher script does,
//! see `Home::write_cli_command`) it runs a chat in the terminal it was
//! started from, on the same chats, agents and settings as the window, and
//! never opens one.

mod agents;
mod app;
mod core;
mod input;
mod markdown;
mod prompt;
mod render;
mod text;
mod tools;
mod view;

/// The first argument that asks for the terminal. A marker of our own,
/// since the system can hand a windowed app arguments of its own.
const MARKER: &str = "cli";

const HELP: &str = "\
Tilde in the terminal.

Usage:
  tilde [message]    Start a chat in this folder. A message is sent at once.

Options:
  -h, --help         Show this
  -V, --version      Show the version

In a chat:
  enter              Send
  ctrl+j             New line
  esc                Stop the agent
  shift+tab          Next permission mode
  ctrl+c             Clear what is typed, stop the agent, or (twice) quit
  ctrl+d             Quit
";

/// What the arguments after the marker ask for.
#[derive(Debug, PartialEq)]
enum Command {
    Chat { message: Option<String> },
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
        Ok(Command::Chat { message }) => {
            // The log's lines would land in the middle of the chat.
            crate::log::file_only();
            tauri::async_runtime::block_on(app::run(message))
        }
        Err(e) => {
            eprintln!("tilde: {e}\nTry `tilde --help`.");
            2
        }
    })
}

/// Reads the arguments. Everything that isn't an option is the message, so
/// it needs no quotes; `--` ends the options for a message that starts with
/// a dash.
fn parse(args: &[String]) -> Result<Command, String> {
    let mut words: Vec<&str> = Vec::new();
    let mut options = true;
    for arg in args {
        match arg.as_str() {
            "--" if options => options = false,
            "-h" | "--help" if options => return Ok(Command::Help),
            "-V" | "--version" if options => return Ok(Command::Version),
            other if options && other.starts_with('-') && other.len() > 1 => {
                return Err(format!("there is no option {other}"));
            }
            word => words.push(word),
        }
    }
    let message = words.join(" ");
    Ok(Command::Chat {
        message: (!message.trim().is_empty()).then_some(message),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Command, String> {
        parse(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn no_arguments_start_an_empty_chat() {
        assert_eq!(parsed(&[]), Ok(Command::Chat { message: None }));
    }

    #[test]
    fn the_words_given_are_the_first_message() {
        let message = Some("fix the failing test".to_string());
        assert_eq!(parsed(&["fix the failing test"]), Ok(Command::Chat { message: message.clone() }));
        assert_eq!(parsed(&["fix", "the", "failing", "test"]), Ok(Command::Chat { message }));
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
        let message = Some("--help me read this flag".to_string());
        assert_eq!(parsed(&["--", "--help", "me read this flag"]), Ok(Command::Chat { message }));
        // A dash alone is a word, not an option.
        assert_eq!(parsed(&["-"]), Ok(Command::Chat { message: Some("-".to_string()) }));
    }
}
