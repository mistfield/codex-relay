//! Keep native arguments intact. Only a small, known set is safe to carry to a new chat.
use crate::{
    config::{self, App, Settings},
    runtime::{home, resolve},
    sessions::is_id,
};
use anyhow::Result;
use std::{
    collections::HashSet,
    env,
    path::{Path, PathBuf},
};

pub fn accounts_dir() -> PathBuf {
    home().join(".codex-accounts")
}

pub struct Local {
    pub base: PathBuf,
    pub folder: PathBuf,
    pub pin: String,
    pub bound: bool,
    pub explicit: bool,
}
impl Local {
    pub fn parse(args: &mut Vec<String>) -> Result<Self> {
        let cwd = env::current_dir()?;
        let mut local = Self {
            base: accounts_dir(),
            folder: cwd.clone(),
            pin: String::new(),
            bound: false,
            explicit: false,
        };
        // Consume only the Relay prefix. A later -- may separate Codex
        // images from the prompt and must stay in the native arguments.
        let mut end = 0;
        let mut needs_separator = false;
        while let Some(option) = args.get(end) {
            let (key, inline) = match option.strip_prefix("--account=") {
                Some(value) => ("--account", Some(value)),
                None => (option.as_str(), None),
            };
            if !matches!(
                key,
                "--account" | "--bound" | "--project-label" | "--accounts-dir" | "--cwd"
            ) {
                break;
            }
            let Some(value) = inline.or_else(|| args.get(end + 1).map(String::as_str)) else {
                invalid!("Missing value for {key}.")
            };
            match key {
                "--account" | "--bound" => {
                    if value.is_empty() || value.starts_with('-') {
                        invalid!("Missing value for {key}.")
                    }
                    if !local.pin.is_empty() {
                        invalid!("Specify the account once.")
                    }
                    local.bound = key == "--bound";
                    local.pin = value.to_owned();
                }
                "--cwd" => {
                    local.folder = resolve(Path::new(value), &cwd);
                    local.explicit = true;
                }
                "--accounts-dir" => local.base = resolve(Path::new(value), &cwd),
                _ => {}
            }
            needs_separator |= key != "--account";
            end += if inline.is_some() { 1 } else { 2 };
        }
        if end > 0 && args.get(end).is_some_and(|s| s == "--") {
            end += 1;
        } else if needs_separator {
            invalid!("Separate local launch options from Codex with --.")
        } else if end > 0
            && let Some(action) = args.get(end)
        {
            // A launch option must not turn an offline preview or a local
            // management command into an actual message to the model.
            match action.as_str() {
                "demo" | "--demo" => invalid!("Run codex-relay demo without --account."),
                "account" | "acc" => invalid!("Run codex-relay account --help."),
                "nosleep" => invalid!("Run codex-relay nosleep without --account."),
                "--all" => invalid!("Use codex-relay --account {} resume --all.", local.pin),
                _ => {}
            }
        }
        args.drain(..end);
        Ok(local)
    }

    // Only the direct Relay interface can supply a pin in the launch prefix.
    // A Codex positional argument is always a prompt or a native subcommand.
    pub fn validate_pin(&mut self, app: &App) -> Result<()> {
        if !self.pin.is_empty() {
            let p = app.resolve(&self.pin)?;
            if !p.exists() {
                invalid!(
                    "Account {} not found. Run codex-relay account list.",
                    p.name
                )
            }
            self.pin = p.name;
        }
        Ok(())
    }
}

const VALUES: &[&str] = &[
    "-m",
    "--model",
    "-p",
    "--profile",
    "-s",
    "--sandbox",
    "-a",
    "--ask-for-approval",
    "-C",
    "--cd",
    "--add-dir",
    "--enable",
    "--disable",
    "--local-provider",
    "-c",
    "--config",
    "-i",
    "--image",
];
const SPECIAL: &[&str] = &[
    "--remote",
    "--remote-auth-token-env",
    "--env",
    "--output-schema",
    "--color",
    "-o",
    "--output-last-message",
    "--thread-source",
    "--cyber-access-program",
];
const SWITCHES: &[&str] = &[
    "--search",
    "--no-alt-screen",
    "--no-daemon",
    "--oss",
    "--strict-config",
    "--approve-for-me",
    "--dangerously-bypass-approvals-and-sandbox",
    "--dangerously-bypass-hook-trust",
    "--ignore-user-config",
    "--ignore-rules",
    "--trust",
];
const PICKER: &[&str] = &["--last", "--all", "--include-non-interactive"];

#[derive(Default, Debug)]
pub struct Client {
    pub argv: Vec<String>,
    pub command: String,
    pub keys: HashSet<String>,
    pub cd: Option<PathBuf>,
    pub passthrough: bool,
    pub flags: Vec<String>,
    // Indices in flags, never in native argv or in an image/prompt.
    model_flags: Vec<std::ops::Range<usize>>,
    effort_flags: Vec<std::ops::Range<usize>>,
    pub image_flags: Vec<String>,
    pub requests: Vec<String>,
    exec_args: Vec<usize>,
    unsupported: Vec<String>,
    command_index: Option<usize>,
    identity_index: Option<usize>,
    picker_indices: Vec<usize>,
}
impl Client {
    pub fn parse(args: &[String], base: &Path) -> Result<Self> {
        let mut c = Self::default();
        let mut positional = vec![];
        let mut literal = false;
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            if !literal && arg == "--" {
                literal = true;
                c.argv.push(arg.clone());
                continue;
            }
            if !literal && arg.starts_with('-') && arg != "-" {
                let (mut key, mut inline) = arg
                    .split_once('=')
                    .map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
                if !key.starts_with("--")
                    && key.len() > 2
                    && let Some(short) = arg.get(..2)
                    && VALUES.contains(&short)
                {
                    key = short;
                    inline = Some(&arg[2..]);
                }
                let fresh = c.keys.insert(key.to_owned());
                if matches!(key, "-h" | "--help" | "-V" | "--version") {
                    c.passthrough = true;
                }
                if VALUES.contains(&key) || SPECIAL.contains(&key) {
                    let Some(raw) = inline.or_else(|| iter.next().map(String::as_str)) else {
                        invalid!("Missing value for {key}.")
                    };
                    let mut value = raw.to_owned();
                    if matches!(key, "-C" | "--cd") {
                        if raw.is_empty() || c.cd.is_some() {
                            invalid!("Specify the working folder once.")
                        }
                        let dir = resolve(Path::new(raw), base);
                        value = dir.to_string_lossy().into_owned();
                        c.cd = Some(dir);
                    }
                    if matches!(key, "-c" | "--config") {
                        c.keys
                            .insert(format!("config:{}", raw.split('=').next().unwrap().trim()));
                    }
                    let mut pair = if inline.is_some() && key == "-i" {
                        // "-ifile" and "-i=file" take exactly one value. Splitting
                        // them would make Codex consume the prompt as a second file.
                        vec![arg.clone()]
                    } else if inline.is_some() && key.starts_with("--") {
                        vec![format!("{key}={value}")]
                    } else {
                        vec![key.to_owned(), value]
                    };
                    if matches!(key, "-i" | "--image") {
                        // Like Codex, take the entire list through the next
                        // option, --, or the end of argv. Paths can contain spaces.
                        if inline.is_none() {
                            let is_value = |s: &str| !s.starts_with('-') || s == "-";
                            if !is_value(raw) {
                                invalid!("Missing value for {key}.")
                            }
                            let count = iter.as_slice().iter().take_while(|s| is_value(s)).count();
                            pair.extend(iter.by_ref().take(count).cloned());
                        }
                        c.image_flags.extend_from_slice(&pair)
                    } else if VALUES.contains(&key) {
                        let span = c.flags.len()..c.flags.len() + pair.len();
                        let setting = matches!(key, "-c" | "--config")
                            .then(|| raw.split('=').next().unwrap().trim());
                        if matches!(key, "-m" | "--model") || setting == Some("model") {
                            c.model_flags.push(span);
                        } else if setting == Some("model_reasoning_effort") {
                            c.effort_flags.push(span);
                        }
                        c.flags.extend_from_slice(&pair)
                    } else {
                        c.unsupported.push(key.to_owned())
                    }
                    c.argv.extend(pair);
                } else {
                    if PICKER.contains(&key) {
                        if !fresh || inline.is_some() {
                            invalid!("Use {key} once, without a value.")
                        }
                        c.picker_indices.push(c.argv.len());
                    } else if SWITCHES.contains(&key) {
                        c.flags.push(arg.clone());
                    } else {
                        c.unsupported.push(key.to_owned());
                    }
                    c.argv.push(arg.clone());
                }
                continue;
            }
            if !literal && c.command.is_empty() && positional.is_empty() && config::subcommand(arg)
            {
                c.command = arg.clone();
                c.command_index = Some(c.argv.len());
            } else {
                positional.push(c.argv.len());
            }
            c.argv.push(arg.clone());
        }
        c.passthrough |= config::admin(&c.command);
        if c.command == "resume" {
            let mut values = positional.into_iter();
            if !c.keys.contains("--last") {
                c.identity_index = values.next();
            }
            c.requests = values.map(|i| c.argv[i].clone()).collect();
        } else if c.command == "exec" {
            c.exec_args = positional;
        } else if c.command.is_empty() && positional.len() == 1 {
            // A brand new CLI chat can run out of quota before logging its
            // very first positional prompt, just like a native resume.
            c.requests.push(c.argv[positional[0]].clone());
        }
        Ok(c)
    }
    pub fn bound_session(&self) -> Result<Option<&str>> {
        match self.exec_args.as_slice() {
            [input] if self.argv[*input] == "-" => Ok(None),
            [sub, id, input]
                if self.argv[*sub] == "resume"
                    && is_id(&self.argv[*id])
                    && self.argv[*input] == "-" =>
            {
                Ok(Some(&self.argv[*id]))
            }
            _ => invalid!("A bound turn needs exec - or exec resume <UUID> -."),
        }
    }
    pub fn has_any(&self, keys: &[&str]) -> bool {
        keys.iter().any(|k| self.keys.contains(*k))
    }
    pub fn identity(&self) -> Option<&str> {
        self.identity_index.map(|i| self.argv[i].as_str())
    }
    pub fn id(&self) -> Option<String> {
        self.identity()
            .filter(|s| is_id(s))
            .map(str::to_ascii_lowercase)
    }
    pub fn remote(&self) -> bool {
        self.has_any(&["--cloud", "--remote"])
    }
    pub fn native_resume(&self, id: &str) -> Vec<String> {
        let mut out = vec![];
        for (i, arg) in self.argv.iter().enumerate() {
            if self.picker_indices.contains(&i) {
                continue;
            }
            out.push(if Some(i) == self.identity_index {
                id.to_owned()
            } else {
                arg.clone()
            });
            if Some(i) == self.command_index && self.identity_index.is_none() {
                out.push(id.to_owned());
            }
        }
        out
    }
    pub fn with_defaults(&self, argv: Vec<String>, config: &Settings) -> Vec<String> {
        let mut prefix = vec![];
        if self.remote()
            || self.has_any(&[
                "--dangerously-bypass-approvals-and-sandbox",
                "--approve-for-me",
                "--profile",
                "-p",
            ])
        {
            return argv;
        }
        if !config.approval.is_empty()
            && !self.has_any(&["-a", "--ask-for-approval", "config:approval_policy"])
        {
            prefix.extend(["-a".into(), config.approval.clone()]);
        }
        if !config.sandbox.is_empty() && !self.has_any(&["-s", "--sandbox", "config:sandbox_mode"])
        {
            prefix.extend(["-s".into(), config.sandbox.clone()]);
        }
        prefix.extend(argv);
        prefix
    }
    // A later /model selection can supersede even explicit startup options.
    pub fn transfer_flags(&self, replace_model: bool, replace_effort: bool) -> Vec<String> {
        let mut flags = self.flags.clone();
        let mut remove = vec![];
        if replace_model {
            remove.extend_from_slice(&self.model_flags);
        }
        if replace_effort {
            remove.extend_from_slice(&self.effort_flags);
        }
        remove.sort_by_key(|range| range.start);
        for range in remove.into_iter().rev() {
            flags.drain(range);
        }
        flags
    }
    pub fn check_transfer(&self) -> Result<()> {
        if !matches!(self.command.as_str(), "" | "resume") || !self.unsupported.is_empty() {
            let mode = if self.unsupported.is_empty() {
                self.command.clone()
            } else {
                self.unsupported.join(", ")
            };
            invalid!(
                "Cannot preserve {mode} in a new chat. The original conversation is unchanged."
            )
        }
        if self.requests.len() > 1 {
            invalid!("Quote the extra resume request as one message.")
        }
        if self.remote() || self.keys.contains("--worktree") {
            invalid!("Open the original workspace to continue this conversation.")
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(words: &[&str]) -> Client {
        Client::parse(
            &words.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            Path::new("/work"),
        )
        .unwrap()
    }
    #[test]
    fn literal_is_not_a_picker_flag() {
        let cli = parse(&["-m", "--last", "resume", "--all", "--last", "--", "--last"]);
        assert_eq!(
            cli.native_resume("id"),
            ["-m", "--last", "resume", "id", "--", "--last"]
        );
        assert_eq!(cli.requests, ["--last"]);
        assert_eq!(parse(&["--", "login"]).command, "");
    }
    #[test]
    fn images_follow_native_list_and_inline_boundaries() {
        for flag in ["-i", "--image"] {
            let cli = parse(&["resume", "topic", flag, "one", "a b", "three"]);
            assert_eq!(cli.image_flags, [flag, "one", "a b", "three"]);
            assert!(cli.requests.is_empty());
            let cli = parse(&["resume", "topic", flag, "one", "a b", "--", "new prompt"]);
            assert_eq!(cli.image_flags, [flag, "one", "a b"]);
            assert_eq!(cli.requests, ["new prompt"]);
            let cli = parse(&["resume", "topic", flag, "one", "two", "--search", "look"]);
            assert_eq!(cli.image_flags, [flag, "one", "two"]);
            assert_eq!(cli.flags, ["--search"]);
            assert_eq!(cli.requests, ["look"]);
        }
        for flag in ["-ifile", "-i=file", "--image=file"] {
            let cli = parse(&["resume", "topic", flag, "look"]);
            assert_eq!(cli.image_flags, [flag]);
            assert_eq!(cli.requests, ["look"]);
            assert_eq!(cli.native_resume("id"), ["resume", "id", flag, "look"]);
        }
    }
    #[test]
    fn guard_policies() {
        let cfg = Settings {
            sandbox: "workspace-write".into(),
            approval: "on-request".into(),
            ..Default::default()
        };
        for argv in [
            &["-pwork"][..],
            &[
                "--sandbox",
                "read-only",
                "-c",
                "approval_policy=\"untrusted\"",
            ],
            &["--remote", "address"],
            &["--approve-for-me"],
        ] {
            let cli = parse(argv);
            assert_eq!(cli.with_defaults(cli.argv.clone(), &cfg), cli.argv)
        }
        for arg in [
            "exec",
            "e",
            "fork",
            "review",
            "--mystery",
            "--worktree",
            "--cloud",
        ] {
            assert!(parse(&[arg]).check_transfer().is_err());
        }
    }
}
