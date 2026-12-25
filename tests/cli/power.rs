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
    simulated(l, l.cmd(args))
}
pub(super) fn simulated(l: &Lab, mut cmd: Command) -> Command {
    cmd.env("CODEX_NOSLEEP_FAKE_STATE", l.home.join("state"))
        .env("CODEX_NOSLEEP_PMSET_MOCK", l.home.join("toggle"));
    cmd
}
fn automatic(l: &Lab) {
    run(&mut command(l, &[]), 0);
}
#[test]
fn status_works_even_with_broken_json() {
    let l = setup();
    l.put(SETTINGS, "{");
    assert!(run(&mut command(&l, &["nosleep", "status"]), 0).contains("SleepDisabled = No"));
    assert!(l.activity("transitions").is_empty());
}
#[test]
fn bare_nosleep_only_reports_status_even_when_manual_protection_is_active() {
    let l = setup();
    for state in ["0", "1"] {
        l.put("state", state);
        if state == "1" {
            l.lock("1", json!({"power_active":true}));
            l.put(
                ".codex-accounts/.relay-locks/.disablesleep-manual",
                "manual",
            );
        }
        assert_eq!(
            run(&mut command(&l, &["nosleep"]), 0),
            run(&mut command(&l, &["nosleep", "status"]), 0)
        );
        assert!(l.activity("transitions").is_empty());
        assert_eq!(l.locks.join(MANUAL).exists(), state == "1");
        assert!(!l.locks.join(AUTO).exists());
    }
}
#[test]
fn automatic_restores_after_last_client() {
    let l = setup();
    automatic(&l);
    assert_eq!(l.activity("transitions"), ["1", "0"]);
    assert!(!l.locks.join(AUTO).exists());
}
#[test]
fn deferred_restore_without_an_available_ticket_preserves_manual_sleep_and_falls_back() {
    let l = setup();
    l.settings(json!({"auto_no_sleep":true,"preauthorize_sleep_restore":true}));
    automatic(&l);
    assert_eq!(l.activity("transitions"), ["1", "0"]);
    assert!(!l.locks.join(".nosleep-restore.pid").exists());
    run(&mut command(&l, &["nosleep", "on"]), 0);
    automatic(&l);
    assert_eq!(l.activity("transitions"), ["1", "0", "1"]);
    assert!(l.locks.join(MANUAL).exists());
    assert!(!l.locks.join(".nosleep-restore.pid").exists());
    run(&mut command(&l, &["nosleep", "off"]), 0);
    assert_eq!(l.activity("transitions"), ["1", "0", "1", "0"]);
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
    run(&mut command(&l, &["nosleep", "on"]), 0);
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
    assert!(run(&mut command(&l, &[]), 0).contains("codex-relay nosleep off"));
    assert!(l.locks.join(AUTO).exists());
    assert_eq!(l.activity("transitions"), ["1"]);
}
#[test]
fn keep_manual_marker_when_off_fails() {
    let l = setup();
    run(&mut command(&l, &["nosleep", "on"]), 0);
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

fn close_tabs(first_protected: bool, second_protected: bool) -> (Vec<String>, bool) {
    let l = setup();
    let fixture = l.bin.join("codex");
    let code = read(&fixture).replace("$HOME/release", "$HOME/release-$id");
    executable(&fixture, &code);
    l.settings(json!({"auto_no_sleep":first_protected}));
    let mut first = command(&l, &[]).env("HOLD", "1").spawn().unwrap();
    wait_for(|| l.activity("launches") == ["1"]);
    l.settings(json!({"auto_no_sleep":second_protected}));
    let mut second = simulated(&l, l.pinned("2", &[]))
        .env("HOLD", "1")
        .spawn()
        .unwrap();
    wait_for(|| l.activity("launches") == ["1", "2"]);
    assert_eq!(l.count(), 2);
    assert_eq!(
        l.locks.join(AUTO).exists(),
        first_protected || second_protected
    );
    l.put("release-1", "");
    assert!(first.wait().unwrap().success());
    assert_eq!(l.count(), 1);
    assert_eq!(l.locks.join(AUTO).exists(), second_protected);
    assert_eq!(
        read(l.home.join("state")).trim(),
        if second_protected { "1" } else { "0" }
    );
    l.put("release-2", "");
    assert!(second.wait().unwrap().success());
    assert_eq!(l.count(), 0);
    (l.activity("transitions"), l.locks.join(AUTO).exists())
}

#[test]
fn disabling_auto_sleep_while_another_tab_exists_restores_sleep_on_last_exit() {
    let (transitions, marker) = close_tabs(true, false);
    assert_eq!(transitions, ["1", "0"], "auto marker remains: {marker}");
    assert!(!marker);
}

#[test]
fn control_two_auto_tabs_restore_sleep_on_last_exit() {
    let (transitions, marker) = close_tabs(true, true);
    assert_eq!(transitions, ["1", "0"]);
    assert!(!marker);
}

#[test]
fn control_enabling_auto_sleep_after_launch_also_restores_sleep() {
    let (transitions, marker) = close_tabs(false, true);
    assert_eq!(transitions, ["1", "0"]);
    assert!(!marker);
}

#[test]
fn two_unprotected_windows_never_toggle_sleep() {
    let (transitions, marker) = close_tabs(false, false);
    assert!(transitions.is_empty() && !marker);
}

#[test]
fn manual_takeover_survives_the_last_protected_exit() {
    let l = setup();
    let mut child = command(&l, &[]).env("HOLD", "1").spawn().unwrap();
    wait_for(|| l.activity("launches") == ["1"]);
    assert!(l.locks.join(AUTO).exists());
    run(&mut command(&l, &["nosleep", "on"]), 0);
    l.put("release", "");
    assert!(child.wait().unwrap().success());
    assert!(l.locks.join(MANUAL).exists());
    assert!(!l.locks.join(AUTO).exists());
    assert_eq!(l.activity("transitions"), ["1"]);
    run(&mut command(&l, &["nosleep", "off"]), 0);
    assert_eq!(l.activity("transitions"), ["1", "0"]);
}

#[test]
fn skip_power_does_not_hold_another_windows_protection() {
    let l = setup();
    let mut child = simulated(&l, l.pinned("2", &[]))
        .env("HOLD", "1")
        .env("CODEX_RELAY_SKIP_POWER", "1")
        .spawn()
        .unwrap();
    wait_for(|| l.activity("launches") == ["2"]);
    assert!(l.activity("transitions").is_empty());
    automatic(&l);
    assert_eq!(l.activity("transitions"), ["1", "0"]);
    assert!(!l.locks.join(AUTO).exists());
    l.put("release", "");
    assert!(child.wait().unwrap().success());
    assert_eq!(l.activity("transitions"), ["1", "0"]);
}

#[test]
fn a_legacy_window_already_running_with_sleep_on_cannot_keep_a_new_assertion() {
    let l = setup();
    // Relay 1.3.2 published the active client after its power decision.
    let lock = l.lock(
        "2",
        json!({"updated_at": 100., "rollout_path": null, "profile_dir": l.profile(2)}),
    );
    automatic(&l);
    assert_eq!(l.activity("transitions"), ["1", "0"]);
    assert!(!l.locks.join(AUTO).exists());
    fs::remove_file(lock).unwrap();
}

#[test]
fn a_new_tab_can_finish_restoration_for_an_older_relay() {
    let l = setup();
    l.put("state", "1");
    fs::write(l.locks.join(AUTO), "auto\n").unwrap();
    let lock = l.lock(
        "2",
        json!({"updated_at":100., "rollout_path":null, "profile_dir":l.profile(2)}),
    );
    l.settings(json!({"auto_no_sleep":false}));
    let mut child = command(&l, &[]).env("HOLD", "1").spawn().unwrap();
    wait_for(|| l.activity("launches") == ["1"]);
    assert!(l.activity("transitions").is_empty());
    fs::remove_file(lock).unwrap();
    l.put("release", "");
    assert!(child.wait().unwrap().success());
    assert_eq!(l.activity("transitions"), ["0"]);
    assert!(!l.locks.join(AUTO).exists());
}
