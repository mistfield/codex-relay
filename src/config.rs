//! Local configuration is always resolved from HOME, never a checkout.
use crate::runtime::{home, resolve};
use anyhow::Result;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
};

const ADMIN: &[&str] = &[
    "login",
    "logout",
    "mcp",
    "plugin",
    "app-server",
    "remote-control",
    "app",
    "completion",
    "update",
    "doctor",
    "sandbox",
    "debug",
    "queue",
    "archive",
    "delete",
    "migrate-rollouts",
    "migrate-nfs-db",
    "unarchive",
    "exec-server",
    "features",
    "help",
];
pub fn admin(word: &str) -> bool {
    ADMIN.contains(&word)
}
pub fn subcommand(word: &str) -> bool {
    admin(word) || matches!(word, "exec" | "e" | "resume" | "fork" | "review" | "agents")
}
pub fn reserved(word: &str) -> bool {
    subcommand(word) || matches!(word, "free" | "acc" | "default" | "nosleep")
}
pub fn digits(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|c| c.is_ascii_digit())
}
pub fn name(word: &str) -> bool {
    word.len() <= 100
        && word
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub projects: BTreeMap<String, PathBuf>,
    pub auto_no_sleep: bool,
    pub exclude_default: bool,
    pub share_config: bool,
    pub share_history: bool,
    pub english_titles: bool,
    pub sandbox: String,
    pub approval: String,
}
impl Settings {
    fn parse(bytes: &[u8], file: &Path) -> Result<Self> {
        let mut raw: serde_json::Value = match serde_json::from_slice(bytes) {
            Ok(value) => value,
            Err(_) => invalid!("Invalid JSON in {}.", file.display()),
        };
        let Some(object) = raw.as_object_mut() else {
            invalid!("Expected an object in {}.", file.display())
        };
        // Old configs can be used unchanged. Window positioning was retired.
        object.remove("auto_tile");
        for (key, allowed) in [
            (
                "sandbox",
                &["read-only", "workspace-write", "danger-full-access"][..],
            ),
            ("approval", &["on-request", "never"][..]),
        ] {
            if let Some(value) = object.get(key)
                && !value.as_str().is_some_and(|s| allowed.contains(&s))
            {
                invalid!(
                    "Invalid {key} setting in {}. Choose {} or omit the setting.",
                    file.display(),
                    allowed.join(" or ")
                )
            }
        }
        let Ok(mut config) = serde_json::from_value::<Settings>(raw) else {
            invalid!(
                "Unexpected settings in {}. Check the example config.",
                file.display()
            )
        };
        for (label, folder) in &mut config.projects {
            if !name(label) || digits(label) || reserved(label) {
                invalid!("Invalid or reserved project name in {}.", file.display())
            }
            let path = folder.to_string_lossy();
            if !path.starts_with('/') && !path.starts_with("~/")
                || path.chars().any(char::is_control)
            {
                invalid!(
                    "Expected an absolute path or ~/… for {label} in {}.",
                    file.display()
                )
            }
            *folder = resolve(folder, &home());
        }
        Ok(config)
    }
    fn load() -> Result<Self> {
        let file = home().join(".config/codex-relay/config.json");
        match fs::read(&file) {
            Ok(data) => Self::parse(&data, &file),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub fn label(&self, dir: &Path) -> String {
        if let Some((label, _)) = self
            .projects
            .iter()
            .filter(|(_, folder)| dir.starts_with(folder))
            .max_by_key(|(_, folder)| folder.components().count())
        {
            return label.clone();
        }
        if dir == home() {
            "~".into()
        } else {
            dir.file_name()
                .unwrap_or(dir.as_os_str())
                .to_string_lossy()
                .into_owned()
        }
    }
}

#[derive(Debug)]
pub struct App {
    pub config: Settings,
    pub base: PathBuf,
    pub locks: PathBuf,
    pub binary: PathBuf,
}
impl App {
    pub fn new(base: PathBuf) -> Result<Self> {
        let binary = env::var_os("CODEX_RELAY_CODEX_BIN")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                [
                    home().join(".codex/packages/standalone/current/bin/codex"),
                    home().join(".local/bin/codex"),
                ]
                .into_iter()
                .find(|p| p.is_file())
            })
            .unwrap_or_else(|| PathBuf::from("codex"));
        Ok(App {
            config: Settings::load()?,
            locks: base.join(".relay-locks"),
            base,
            binary,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_defaults_and_strict_values() {
        let parse = |s: &str| Settings::parse(s.as_bytes(), Path::new("config.json"));
        let config = parse(r#"{"auto_tile":true}"#).unwrap();
        assert!(!config.auto_no_sleep && !config.share_config && !config.share_history);
        assert!(config.sandbox.is_empty() && config.approval.is_empty());
        for s in [
            "null",
            "[]",
            r#"{"projects":{"app":"/tmp"}}"#,
            r#"{"projects":{"web":"."}}"#,
            r#"{"approval":"xyz"}"#,
            r#"{"approval":"on-failure"}"#,
            r#"{"approval":"untrusted"}"#,
            r#"{"share_history":1}"#,
            r#"{"auto_no_sleep":"true"}"#,
            r#"{"unknown":false}"#,
        ] {
            assert!(parse(s).is_err(), "{s}");
        }
        let config = parse(r#"{"projects":{"a":"/work","b":"/work/sub"}}"#).unwrap();
        assert_eq!(config.label(Path::new("/work/sub/dir")), "b");
    }
}
