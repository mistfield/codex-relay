#![forbid(unsafe_op_in_unsafe_fn)]

use anyhow::{Context, Result};
use std::os::unix::process::CommandExt;
use std::{
    env, fmt,
    io::{self, Write},
    path::Path,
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

fn run() -> Result<i32> {
    let mut args = env::args();
    let exe = args.next().unwrap_or_default();
    let mut args: Vec<_> = args.collect();
    let name = Path::new(&exe).file_name().and_then(|n| n.to_str());
    match name {
        Some("codex-acc-ls") => {
            args.splice(..0, ["acc".into(), "ls".into()]);
        }
        Some("codex-nosleep") => args.insert(0, "nosleep".into()),
        _ => {}
    }
    let mut local = args::Local::parse(&mut args)?;
    if args.first().is_some_and(|a| a == "--demo") {
        return match &args[1..] {
            [] => ui::status::demo(false),
            [mode] if mode == "start" => ui::status::demo_start(),
            [mode] if mode == "queue" => ui::status::demo(true),
            _ => invalid!("Usage: codex --demo [start | queue]"),
        };
    }
    if args == ["--relay-version"] {
        writeln!(io::stdout(), "codex-relay {}", env!("CARGO_PKG_VERSION"))?;
        return Ok(0);
    }
    if args.first().is_some_and(|a| a == "nosleep") {
        return power::manage(&local.base, &args[1..]);
    }
    let mut app = App::new(local.base.clone())?;
    if args.first().is_some_and(|a| a == "acc") {
        return profiles::manage(&mut app, &args[1..]);
    }
    local.shortcuts(&mut args, &app)?;
    let cli = args::Client::parse(&args, &local.folder)?;
    let folder = cli.cd.as_ref().unwrap_or(&local.folder);
    if !folder.is_dir() {
        invalid!("Folder not found: {}", folder.display())
    }
    if cli.passthrough {
        let profile = app.resolve(&local.pin)?;
        if matches!(cli.command.as_str(), "login" | "logout") && !cli.has_any(&["--help", "-h"]) {
            probe::invalidate(&app)?;
        }
        let mut client = Command::new(&app.binary);
        profile.configure(&mut client);
        return Err(client.current_dir(folder).args(&cli.argv).exec())
            .context("Could not launch Codex");
    }
    supervisor::launch(&app, local, &cli)
}

fn main() -> ExitCode {
    runtime::listen();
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
