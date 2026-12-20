//! Let the running chat choose a topic once. A handoff with a known topic
//! needs neither another model request nor interpolation of a title into a prompt.
use super::{Launch, Watch};
use crate::{
    App,
    app_server::AppServer,
    args::Client,
    profiles::Profile,
    sessions::{self, Chain, Conversation},
};
use anyhow::{Result, ensure};
use serde_json::json;
use std::{
    fs, io,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

const FIRST: &str = "For a new interactive chat, once the actual subject is clear, use the Codex TUI set_thread_title tool once for this chat only. Give it a concise English name ending in ' #1'. Lead with the specific project, film, feature or subject and distinguish the task or version. Avoid generic verbs, session IDs and 'continue session'. If the user has chosen a title, respect it. Do not change the language of your replies. If the tool is unavailable, proceed without it.";

pub(super) enum Plan {
    None,
    Suggest(usize),
    Fixed {
        name: String,
        root: String,
        part: usize,
        since: Option<Instant>,
    },
}

impl Plan {
    pub fn choose(app: &App, cli: &Client, source: Option<&Conversation>, native: bool) -> Self {
        if native
            || cli.remote()
            || !matches!(cli.command.as_str(), "" | "resume")
            || (!app.config.english_titles && cli.title.is_none())
        {
            return Self::None;
        }
        let Some(item) = source else {
            return match &cli.title {
                Some(title) => {
                    Self::fixed(title.strip_suffix(" #1").unwrap_or(title), 1, String::new())
                }
                None => Self::Suggest(1),
            };
        };
        // An ID lookup or a live limit event skips the picker. Resolve the
        // current chain now, including any name changed in a second terminal.
        let chain = sessions::browse(app, Some(&item.cwd), "")
            .ok()
            .and_then(|rows| {
                rows.into_iter()
                    .find(|r| r.id == item.id && r.cwd == item.cwd)
            })
            .map(|r| r.chain)
            .unwrap_or_else(|| item.chain.clone());
        let part = chain.last.max(1) + 1;
        if chain.reusable() {
            Self::fixed(&chain.name, part, chain.root)
        } else if let Some(name) = &cli.title {
            Self::fixed(name, part, chain.root)
        } else {
            Self::Suggest(part)
        }
    }

    fn fixed(name: &str, part: usize, root: String) -> Self {
        Self::Fixed {
            name: name.into(),
            root,
            part,
            since: None,
        }
    }

    pub fn suggestion(&self) -> Option<usize> {
        match self {
            Self::Suggest(n) => Some(*n),
            _ => None,
        }
    }

    pub fn configure(&self, argv: &mut Vec<String>, cli: &Client, profile: &Profile, cwd: &Path) {
        // Only the fresh interactive launch receives the static hint. Never
        // substitute a user's title into developer instructions or replace
        // instructions already provided on the command line or in config.
        if matches!(self, Self::Suggest(1))
            && !cli.has_any(&[
                "-p",
                "--profile",
                "--ignore-user-config",
                "config:developer_instructions",
            ])
            && !has_instructions(profile, cwd)
        {
            // Codex cannot share the server with a per-chat instruction override.
            // Select embedded mode up front so startup doesn't warn about fallback.
            if !cli.keys.contains("--no-daemon") {
                argv.insert(0, "--no-daemon".into());
            }
            argv.splice(
                ..0,
                [
                    "-c".into(),
                    format!("developer_instructions={}", json!(FIRST)),
                ],
            );
        }
    }

    pub fn apply(&mut self, launch: &Launch<'_>, watch: &Watch<'_>, finished: bool) {
        let Self::Fixed {
            name,
            root,
            part,
            since,
        } = self
        else {
            return;
        };
        let Some(row) = &watch.tracked else { return };
        if !watch.fresh
            || !watch.saw_user
            || watch.switched
            || row.parent.as_deref() != launch.source.map(|s| s.id.as_str())
        {
            return;
        }
        // Wait for Codex's initial auto-title so it cannot race our rename.
        if !finished
            && since.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(12)
            && !sessions::has_title(&launch.profile.dir, &row.id)
        {
            return;
        }
        let title = format!("{name} #{part}");
        // Save an explicit --title locally too. Inherited names are already
        // recoverable from the chain even if the CLI lacks thread/name/set.
        if *part == 1 {
            let chain = Chain {
                root: row.id.clone(),
                part: 1,
                ..Chain::default()
            };
            if chain.rename(&launch.app.base, name).is_err() {
                eprintln!("Relay could not save the local chat name.");
            }
        } else if !root.is_empty()
            && Chain::remember(&launch.app.base, &row.id, root, *part).is_err()
        {
            eprintln!("Relay could not save the continuation number.");
        }
        if set_native(launch.app, launch.profile, &row.id, &title).is_err() {
            eprintln!("Codex could not save the native name. Check the Relay resume menu.");
        }
        *self = Self::None;
    }
}

fn has_instructions(profile: &Profile, cwd: &Path) -> bool {
    let files = [
        profile.dir.join("config.toml"),
        "/etc/codex/config.toml".into(),
    ];
    files
        .into_iter()
        .chain(cwd.ancestors().map(|p| p.join(".codex/config.toml")))
        .any(|path| match fs::metadata(&path) {
            Ok(m) if m.is_file() && m.len() <= 1024 * 1024 => fs::read_to_string(path)
                .map_or(true, |text| text.contains("developer_instructions")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            _ => true,
        })
}

fn set_native(app: &App, profile: &Profile, id: &str, title: &str) -> Result<()> {
    let _guard = profile.lock_home(false)?;
    let mut cmd = Command::new(&app.binary);
    profile.configure(&mut cmd);
    let mut server = AppServer::connect(&mut cmd, "relay_titles", Duration::from_secs(3), None)?;
    server.send(json!({
        "jsonrpc": "2.0", "id": 2, "method": "thread/name/set",
        "params": {"threadId": id, "name": title}
    }))?;
    loop {
        let msg = server.recv()?;
        if msg["id"] == 2 {
            ensure!(
                msg["error"].is_null() && msg["result"].is_object(),
                "Rename failed"
            );
            return Ok(());
        }
    }
}
