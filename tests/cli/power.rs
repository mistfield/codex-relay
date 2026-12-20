use super::*;
const AUTO: &str = ".disablesleep-managed";
const MANUAL: &str = ".disablesleep-manual";

pub(super) fn setup() -> Lab {
    let l = Lab::new();
    l.settings(json!({"auto_no_sleep":true}));
    l.put("state", "0");
    executable(
        &l.home.join("toggle"),
        "#!/bin/zsh -f\n[[ ! -e \"$HOME/fail-$1\" ]] || exit 1\nprint \"$1\" > \"$HOME/state\"\nprint \"$1\" >> \"$HOME/transitions\"\n",
    );
    l
}
pub(super) fn command(l: &Lab, args: &[&str]) -> Command {
    let mut cmd = l.cmd(args);
    cmd.env("CODEX_NOSLEEP_FAKE_STATE", l.home.join("state"))
        .env("CODEX_NOSLEEP_PMSET_MOCK", l.home.join("toggle"));
    cmd
}
fn automatic(l: &Lab) {
    run(&mut command(l, &["1"]), 0);
}
#[test]
fn status_works_even_with_broken_json() {
    let l = setup();
    l.put(SETTINGS, "{");
    assert!(run(&mut command(&l, &["nosleep", "status"]), 0).contains("SleepDisabled = No"));
    assert!(l.activity("transitions").is_empty());
}
#[test]
fn automatic_restores_after_last_client() {
    let l = setup();
    automatic(&l);
    assert_eq!(l.activity("transitions"), ["1", "0"]);
    assert!(!l.locks.join(AUTO).exists());
}
#[test]
fn preserve_externally_enabled_setting() {
    let l = setup();
    l.put("state", "1");
    automatic(&l);
    assert!(l.activity("transitions").is_empty());
    assert!(!l.locks.join(AUTO).exists());
}
#[test]
fn manual_takes_precedence() {
    let l = setup();
    run(&mut command(&l, &["nosleep"]), 0);
    automatic(&l);
    assert!(l.locks.join(MANUAL).exists());
    assert!(!l.locks.join(AUTO).exists());
    assert_eq!(l.activity("transitions"), ["1"]);
    run(&mut command(&l, &["nosleep", "off"]), 0);
    assert_eq!(l.activity("transitions"), ["1", "0"]);
}
#[test]
fn preserve_state_on_restore_failure() {
    let l = setup();
    l.put("fail-0", "");
    assert!(run(&mut command(&l, &["1"]), 0).contains("codex nosleep off"));
    assert!(l.locks.join(AUTO).exists());
    assert_eq!(l.activity("transitions"), ["1"]);
}
#[test]
fn keep_manual_marker_when_off_fails() {
    let l = setup();
    run(&mut command(&l, &["nosleep"]), 0);
    l.put("fail-0", "");
    run(&mut command(&l, &["nosleep", "off"]), 1);
    assert!(l.locks.join(MANUAL).exists());
}
#[test]
fn other_active_window_keeps_protection() {
    let l = setup();
    let lock = l.lock("2", json!({}));
    automatic(&l);
    assert_eq!(l.activity("transitions"), ["1"]);
    assert!(l.locks.join(AUTO).exists());
    fs::remove_file(lock).unwrap();
    automatic(&l);
    assert_eq!(l.activity("transitions"), ["1", "0"]);
}
#[test]
fn active_waiter_and_passive_waiter_are_distinct() {
    let l = setup();
    let lock = l.lock("", json!({"power_active":true,"pinned_account":"2"}));
    automatic(&l);
    assert_eq!(l.activity("transitions"), ["1"]);
    fs::remove_file(lock).unwrap();
    l.lock("", json!({"power_active":false,"pinned_account":"2"}));
    automatic(&l);
    assert_eq!(l.activity("transitions"), ["1", "0"]);
}
#[test]
fn cancelled_before_launch_never_prompts() {
    let l = setup();
    l.status(["five", "five", "five"]);
    run(&mut command(&l, &[]), 1);
    assert!(l.activity("transitions").is_empty());
}
#[test]
fn administrative_operation_is_not_a_live_window() {
    let l = setup();
    l.lock("3", json!({"operation":"login"}));
    automatic(&l);
    assert_eq!(l.activity("transitions"), ["1", "0"]);
}
