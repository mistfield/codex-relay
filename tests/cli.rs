//! Run the standalone launcher, installer and PTY screens in a fresh home.
//! The only client reachable in a test is the local fixture.
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

#[path = "cli/bindings.rs"]
mod bindings;
#[path = "cli/continuity.rs"]
mod continuity;
#[path = "cli/drain.rs"]
mod drain;
#[path = "cli/history.rs"]
mod history;
#[path = "cli/install.rs"]
mod install;
#[path = "cli/launch.rs"]
mod launch;
#[path = "cli/model.rs"]
mod model;
#[path = "cli/naming.rs"]
mod naming;
#[path = "cli/power.rs"]
mod power;
#[path = "cli/resume.rs"]
mod resume;
#[path = "cli/terminal.rs"]
mod terminal;

const RELAY: &str = env!("CARGO_BIN_EXE_codex-relay");
const ROOT: &str = env!("CARGO_MANIFEST_DIR");
const SID1: &str = "11111111-0000-1111-0000-111111111111";
const SID2: &str = "22222222-0000-2222-0000-222222222222";
const SID3: &str = "33333333-0000-3333-0000-333333333333";
const SETTINGS: &str = ".config/codex-relay/config.json";

fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}
fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).unwrap()
}
fn wait_for(mut condition: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < end, "condition timed out");
        thread::sleep(Duration::from_millis(20));
    }
}
fn run(cmd: &mut Command, code: i32) -> String {
    let Output {
        status,
        stdout,
        stderr,
    } = cmd.output().unwrap();
    let out = String::from_utf8(stdout).unwrap() + &String::from_utf8(stderr).unwrap();
    assert_eq!(status.code(), Some(code), "{out}");
    out
}
fn meta(id: &str, cwd: &Path) -> Value {
    json!({"type":"session_meta","payload":{"id":id,"thread_source":"user","source":"cli","cwd":cwd}})
}
fn user(text: &str) -> Value {
    json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"text":text}]}}})
}
fn denial() -> Value {
    json!({"type":"event_msg","payload":{"type":"task_complete","error":{"codex_error_info":"usage_limit_exceeded"}}})
}
fn records(items: &[Value]) -> String {
    items.iter().map(|v| format!("{v}\n")).collect()
}
struct Lab {
    _dir: TempDir,
    home: PathBuf,
    base: PathBuf,
    locks: PathBuf,
    web: PathBuf,
    bin: PathBuf,
}
impl Lab {
    fn new() -> Self {
        let dir = tempfile::Builder::new()
            .prefix("relay test ")
            .tempdir()
            .unwrap();
        let home = dir.path().canonicalize().unwrap();
        let base = home.join(".codex-accounts");
        let locks = base.join(".relay-locks");
        let web = home.join("Projects/website");
        let bin = home.join(".local/bin");
        for path in [
            &web,
            &locks,
            &bin,
            &home.join(".codex"),
            &home.join("Projects/service"),
            &home.join(".config/codex-relay"),
            &base.join("1"),
            &base.join("2"),
        ] {
            fs::create_dir_all(path).unwrap();
        }
        executable(&bin.join("codex"), include_str!("fixtures/client.zsh"));
        executable(
            &bin.join("open"),
            r#"#!/bin/zsh -f
print -rl -- "$@" >> "$HOME/browser"
exit "${OPEN_EXIT:-0}"
"#,
        );
        let lab = Self {
            _dir: dir,
            home,
            base,
            locks,
            web,
            bin,
        };
        lab.settings(json!({}));
        lab
    }
    fn settings(&self, settings: Value) {
        self.put(SETTINGS, settings.to_string());
    }
    fn shared(&self) {
        self.settings(json!({"share_history":true}));
    }
    fn put(&self, path: &str, value: impl AsRef<[u8]>) {
        fs::write(self.home.join(path), value).unwrap();
    }
    fn command(&self, program: impl AsRef<Path>) -> Command {
        let mut cmd = Command::new(program.as_ref());
        cmd.env_clear()
            .env("HOME", &self.home)
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", self.bin.display()),
            )
            .env("LANG", "en_US.UTF-8")
            .env("TERM", "xterm-256color")
            .env("NO_COLOR", "1")
            .env("CODEX_NOSLEEP_FAKE_STATE", "0")
            .env("CODEX_RELAY_CODEX_BIN", self.bin.join("codex"))
            .env("CODEX_RELAY_OPEN_BIN", self.bin.join("open"))
            .env("CODEX_RELAY_GRACE_SEC", "0")
            .env("CODEX_RELAY_DRAIN_SEC", "0")
            .current_dir(&self.web)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }
    // Invoke the standalone program exactly as it appears in the shell.
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = self.command(RELAY);
        cmd.args(args);
        cmd
    }
    fn pinned(&self, account: &str, args: &[&str]) -> Command {
        let mut cmd = self.cmd(&["--account", account, "--"]);
        cmd.args(args);
        cmd
    }
    fn run_pinned(&self, account: &str, args: &[&str], code: i32) -> String {
        run(&mut self.pinned(account, args), code)
    }
    fn run(&self, args: &[&str], code: i32) -> String {
        run(&mut self.cmd(args), code)
    }
    fn argv(&self, id: &str) -> Vec<String> {
        read(self.home.join(format!("args-{id}")))
            .split_terminator('\0')
            .map(str::to_owned)
            .collect()
    }
    fn activity(&self, log: &str) -> Vec<String> {
        fs::read_to_string(self.home.join(log))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
    fn status(&self, values: [&str; 3]) {
        for (i, v) in values.into_iter().enumerate() {
            self.put(&format!("probe-{}", i + 1), v);
        }
    }
    fn remaining(&self, id: usize, short: u8, week: u8, reset: i64) {
        self.put(
            &format!("probe-{id}"),
            format!("usage:{}:{}:{reset}", 100 - short, 100 - week),
        );
    }
    fn lock(&self, id: &str, extra: Value) -> PathBuf {
        let mut data = json!({"pid":std::process::id(),"account":id,"cwd":self.web});
        data.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let path = self.locks.join(format!("fixture-{id}.json"));
        fs::write(&path, data.to_string()).unwrap();
        path
    }
    fn count(&self) -> usize {
        fs::read_dir(&self.locks)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|s| s == "json"))
            .count()
    }
    fn profile(&self, id: usize) -> PathBuf {
        if id == 1 {
            self.home.join(".codex")
        } else {
            self.base.join((id - 1).to_string())
        }
    }
    fn rollout(&self, id: usize, sid: &str) -> PathBuf {
        let folder = self.profile(id).join("sessions/2020/01/02");
        fs::create_dir_all(&folder).unwrap();
        folder.join(format!("rollout-test-{sid}.jsonl"))
    }
    fn log(&self, id: usize, sid: &str, title: &str, cwd: &Path) -> PathBuf {
        let path = self.rollout(id, sid);
        fs::write(&path, records(&[meta(sid, cwd), user("Sample request")])).unwrap();
        let index = self.profile(id).join("session_index.jsonl");
        let mut out = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(index)
            .unwrap();
        writeln!(out, "{}", json!({"id":sid,"thread_name":title})).unwrap();
        path
    }
    fn emit(&self, id: usize, sid: &str, rows: &[Value]) {
        self.put(
            &format!("emit-{id}"),
            self.rollout(id, sid).to_str().unwrap(),
        );
        self.put(&format!("records-{id}"), records(rows));
    }
    fn limited(&self, id: usize, sid: &str) {
        self.emit(id, sid, &[meta(sid, &self.web), user("Question"), denial()]);
    }
    fn notes(&self) -> Vec<PathBuf> {
        fs::read_dir(self.base.join(".relay-history"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|f| f.path().join("conversation.md"))
            .collect()
    }
}
