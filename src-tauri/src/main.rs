// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `tilde cli ...`: the app in a terminal, with no window (see cli/).
    if let Some(code) = tilde_lib::cli::maybe_run() {
        std::process::exit(code);
    }
    tilde_lib::run()
}
