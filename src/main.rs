#![forbid(unsafe_op_in_unsafe_fn)]

use anyhow::{Context, Result};
use std::os::unix::process::CommandExt;
use std::{
    env, fmt,
    io::{self, Write},
    process::{Command, ExitCode},
};

// Separate invalid user input (exit 2) from failed operations (exit 1).
#[derive(Debug)]
struct Usage(String);
impl fmt::Display for Usage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Usage {}

macro_rules! invalid {
    ($($arg:tt)*) => {return Err(crate::Usage(format!($($arg)*)).into())};
}

mod activity;
mod app_server;
mod args;
mod bindings;
mod config;
mod history;
mod login;
mod operations;
mod power;
mod probe;
mod profiles;
mod runtime;
mod selection;
mod sessions;
mod supervisor;
mod ui;
use config::App;

const HELP: &str = "Codex Relay

  codex-relay                     Start with an available account
  codex-relay \"Prompt\"            Start with a message
  codex-relay -C <folder>         Start in another folder
  codex-relay --account 2         Start with account 2

Chats across profiles
  codex-relay resume              Browse this folder and its subfolders
  codex-relay resume --all        Browse every folder
  codex-relay resume --last       Continue the latest chat
  codex-relay resume <ID|name>    Open a chat or the latest part of a chain

Relay tools
  codex-relay account list        Show limits and open windows
  codex-relay account add <name>  Add an account
  codex-relay account --help      Show all account commands
  codex-relay nosleep             Show sleep protection status
  codex-relay demo                Preview an account switch offline
  codex-relay demo start          Preview startup
  codex-relay demo queue          Preview the queue
  codex-relay --help              Show this summary
  codex-relay help <command>      Show help for a command
  codex-relay --version           Show the Relay version

Run codex directly to use the original CLI with its own profile.";

const DEMO_USAGE: &str = "Usage: codex-relay demo [start | queue]";

fn demo_help() -> Result<i32> {
    writeln!(
        io::stdout(),
        "{DEMO_USAGE}

  codex-relay demo        Preview a switch
  codex-relay demo start  Preview startup
  codex-relay demo queue  Preview the queue

All previews use sample accounts offline."
    )?;
    Ok(0)
}

// Previously opened zsh tabs can still have a codex() function in memory.
// These two old forwarding forms must reach Codex without reading Relay
// settings, claiming a profile, interpreting arguments or changing CODEX_HOME.
fn legacy_codex_args(args: &[std::ffi::OsString]) -> Option<&[std::ffi::OsString]> {
    match args {
        [sep, rest @ ..] if sep == "--" => Some(rest),
        [flag, dir, sep, rest @ ..]
            if flag == "--accounts-dir"
                && sep == "--"
                && dir == args::accounts_dir().as_os_str() =>
        {
            Some(rest)
        }
        _ => None,
    }
}

fn run() -> Result<i32> {
    let raw: Vec<_> = env::args_os().skip(1).collect();
    if let Some(native) = legacy_codex_args(&raw) {
        return Err(Command::new("codex").args(native).exec()).context("Could not launch Codex");
    }
    runtime::listen();
    let mut args = raw
        .into_iter()
        .map(|word| {
            word.into_string()
                .map_err(|_| Usage("Expected UTF-8 arguments.".into()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    // Dispatch only the original first word. A prompt or command behind
    // --account N -- or --bound N -- always belongs to the selected client.
    match args.first().map(String::as_str) {
        Some("-h" | "--help" | "help") if args.len() == 1 => {
            writeln!(io::stdout(), "{HELP}")?;
            return Ok(0);
        }
        // Keep native help topics with Codex. Relay help never starts a client.
        Some("help") => match args[1].as_str() {
            "account" | "acc" => return profiles::help(&args[2..]),
            "demo" => return demo_help(),
            "nosleep" => return power::help(),
            _ => {}
        },
        Some("-V" | "--version" | "--relay-version") if args.len() == 1 => {
            writeln!(io::stdout(), "codex-relay {}", env!("CARGO_PKG_VERSION"))?;
            return Ok(0);
        }
        Some("demo") => {
            return match &args[1..] {
                [] => ui::status::demo(false),
                [mode] if mode == "start" => ui::status::demo_start(),
                [mode] if mode == "queue" => ui::status::demo(true),
                [mode] if matches!(mode.as_str(), "-h" | "--help" | "help") => demo_help(),
                _ => invalid!("{DEMO_USAGE}"),
            };
        }
        // Keep the old spelling from ever starting a real session.
        Some("--demo") => invalid!("{DEMO_USAGE}"),
        Some("--all") if args.len() == 1 => {
            invalid!("Use codex-relay resume --all to browse chats in every folder.")
        }
        Some("nosleep") => return power::manage(&args::accounts_dir(), &args[1..]),
        Some("account") => return profiles::manage(&args[1..]),
        // Existing workspace clients use this JSON interface. Retired
        // interactive spellings should never reach Codex as prompts.
        Some("acc") => match args.get(1).map(String::as_str) {
            None | Some("bind" | "unbind" | "bindings" | "help" | "--help" | "-h") => {
                return profiles::manage(&args[1..]);
            }
            Some("ls" | "list") => invalid!("Use codex-relay account list."),
            Some("rm" | "archive") => invalid!("Use codex-relay account archive <name>."),
            Some("add") => invalid!("Use codex-relay account add <name>."),
            Some("login") => invalid!("Use codex-relay account login <name>."),
            _ => invalid!("Run codex-relay account --help."),
        },
        _ => {}
    }
    let mut local = args::Local::parse(&mut args)?;
    let app = App::new(local.base.clone())?;
    local.validate_pin(&app)?;
    let cli = args::Client::parse(&args, &local.folder)?;
    if local.bound
        && (cli.command != "exec"
            || cli.passthrough
            || cli.remote()
            || !cli.keys.contains("--json")
            || cli.has_any(&["--ephemeral", "--last"])
            || cli.argv.last().map(String::as_str) != Some("-"))
    {
        invalid!("A workspace binding needs local exec --json with a prompt on stdin.")
    }
    let folder = cli.cd.as_ref().unwrap_or(&local.folder);
    if !folder.is_dir() {
        invalid!("Folder not found: {}", folder.display())
    }
    if cli.passthrough {
        // Updating the CLI needs no Relay account. Preserve explicit pins
        // and never select a fallback profile for commands such as logout.
        let mut client = Command::new(&app.binary);
        let account_free =
            cli.command == "update" || cli.has_any(&["-h", "--help", "-V", "--version"]);
        if !app.config.exclude_default || !local.pin.is_empty() || !account_free {
            app.resolve(&local.pin)?.configure(&mut client);
        }
        if matches!(cli.command.as_str(), "login" | "logout") && !cli.has_any(&["--help", "-h"]) {
            probe::invalidate(&app)?;
        }
        return Err(client.current_dir(folder).args(&cli.argv).exec())
            .context("Could not launch Codex");
    }
    supervisor::launch(&app, local, &cli)
}

fn main() -> ExitCode {
    match run() {
        _ if runtime::signal() != 0 => {
            if runtime::signal() == libc::SIGINT {
                eprintln!("\nCancelled.")
            }
            ExitCode::from((128 + runtime::signal()) as u8)
        }
        Ok(code) => ExitCode::from(code as u8),
        Err(e)
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe) =>
        {
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{}", ui::clean(&format!("{e:#}")));
            ExitCode::from(if e.is::<Usage>() { 2 } else { 1 })
        }
    }
}
