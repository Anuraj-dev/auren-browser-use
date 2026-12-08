mod config;
mod host;
mod identity;
mod proto;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "abu", version, about = "Drive your real Chromium browsers from Auren and other local agents")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// The native messaging host (the browser starts this; you don't need to).
    Host,
}

fn main() {
    // Chrome starts the host with the caller origin as its only argument.
    let from_browser = std::env::args().nth(1).is_some_and(|a| a.starts_with("chrome-extension://"));
    let command = if from_browser { Some(Command::Host) } else { Cli::parse().command };
    let result = match command {
        Some(Command::Host) => host::run(),
        None => Err("the TUI isn't built yet".into()),
    };
    if let Err(e) = result {
        eprintln!("abu: {e}");
        std::process::exit(1);
    }
}
