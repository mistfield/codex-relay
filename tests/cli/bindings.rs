use super::*;

fn bind(lab: &Lab, dir: &Path) -> Value {
    serde_json::from_str(&run(lab.cmd(&["account", "bind"]).current_dir(dir), 0)).unwrap()
}

fn bound(lab: &Lab, account: &str, args: &[&str]) -> Command {
    let mut cmd = lab.command(RELAY);
    cmd.args(["--bound", account, "--", "exec", "--json"])
        .args(args);
    cmd
}

fn exec_meta(id: &str, cwd: &Path) -> Value {
    let mut row = meta(id, cwd);
    row["payload"]["source"] = json!("exec");
    row
}

#[test]
fn existing_workspace_clients_can_use_their_original_json_protocol() {
    let lab = Lab::new();
    let call = |args: &[&str]| -> Value { serde_json::from_str(&lab.run(args, 0)).unwrap() };
    let first = call(&["acc", "bind"]);
    assert_eq!(first["status"], "ready");
    let id = first["account"].as_str().unwrap();
    assert_eq!(call(&["account", "bindings"]), call(&["acc", "bindings"]));
    assert!(run(&mut bound(&lab, id, &["-"]), 0).contains("relay.ready"));
    assert_eq!(call(&["acc", "unbind"])["status"], "released");
    assert_eq!(call(&["acc", "bind", "--released", id])["status"], "ready");
    assert_eq!(call(&["account", "unbind"])["status"], "released");
}

#[test]
fn reservation_survives_exit_and_excludes_normal_launches() {
    let lab = Lab::new();
    let other = lab.home.join("Projects/service");
    let first = bind(&lab, &lab.web);
    assert_eq!(first["account"], "1");
    assert!(run(&mut bound(&lab, "1", &["-"]), 0).contains("relay.ready"));
    lab.status(["usage:99:99:0", "ok", "ok"]);
    assert_eq!(bind(&lab, &lab.web)["account"], "1");
    assert_eq!(bind(&lab, &other)["account"], "2");
    assert!(run(bound(&lab, "1", &["-"]).current_dir(&other), 1).contains("reservation"));
    lab.run(&["exec", "-"], 0);
    assert_eq!(lab.activity("launches"), ["1", "3"]);
    let held = lab.lock("1", json!({}));
    assert_eq!(bind(&lab, &lab.web)["status"], "busy");
    assert!(lab.run(&["account", "unbind"], 1).contains("running"));
    fs::remove_file(held).unwrap();
    lab.run(&["account", "unbind"], 0);
    let after: Value = serde_json::from_str(&lab.run(&["account", "bindings"], 0)).unwrap();
    assert_eq!(after.as_object().unwrap().len(), 1);
    assert_eq!(after[other.to_str().unwrap()]["account"], "2");
}

#[test]
fn busy_offline_and_policy_errors_are_not_limits() {
    let lab = Lab::new();
    lab.shared();
    assert_eq!(bind(&lab, &lab.web)["account"], "1");
    for failure in ["error", "missing", "deny", "guest", "api"] {
        lab.status([failure, "ok", "ok"]);
        let response = bind(&lab, &lab.web);
        assert_eq!(response["status"], "unknown");
        assert_eq!(response["account"], "1");
    }
    lab.status(["five", "ok", "ok"]);
    let lease = lab.lock("1", json!({}));
    assert_eq!(bind(&lab, &lab.web)["status"], "busy");
    fs::remove_file(lease).unwrap();
    let _occupied = lab.lock("2", json!({}));
    let waiting = lab.lock("", json!({"pinned_account":"3","queued_at":1}));
    assert_eq!(bind(&lab, &lab.web)["status"], "no_free");
    fs::remove_file(waiting).unwrap();
    let moved = bind(&lab, &lab.web);
    assert_eq!(moved["previous"], "1");
    assert_eq!(moved["account"], "3");
    lab.status(["ok", "ok", "weekly"]);
    assert_eq!(bind(&lab, &lab.web)["account"], "1");
    lab.status(["weekly", "ok", "ok"]);
    lab.settings(json!({"share_history":false}));
    assert_eq!(bind(&lab, &lab.web)["status"], "private");
    assert!(lab.activity("launches").is_empty());
}

#[test]
fn retry_a_transient_probe_on_the_reserved_account_only() {
    let lab = Lab::new();
    lab.shared();
    assert_eq!(bind(&lab, &lab.web)["account"], "1");
    let count = lab.activity("probes").len();
    lab.status(["transient", "ok", "ok"]);
    let response = bind(&lab, &lab.web);
    assert_eq!(response["status"], "ready");
    assert_eq!(response["account"], "1");
    assert_eq!(lab.activity("probes")[count..], ["1", "1"]);
    assert!(lab.activity("launches").is_empty());
}

#[test]
fn manual_release_without_sharing_only_allows_the_original_account() {
    let lab = Lab::new();
    lab.settings(json!({"share_history":false}));
    assert_eq!(bind(&lab, &lab.web)["account"], "1");
    lab.run(&["account", "unbind"], 0);
    let reclaim = || -> Value {
        serde_json::from_str(&lab.run(&["account", "bind", "--released", "1"], 0)).unwrap()
    };
    lab.status(["weekly", "ok", "ok"]);
    assert_eq!(reclaim()["status"], "no_free");
    lab.status(["ok", "ok", "ok"]);
    let held = lab.lock("1", json!({}));
    assert_eq!(reclaim()["status"], "no_free");
    fs::remove_file(held).unwrap();
    assert_eq!(reclaim()["account"], "1");
    assert_eq!(reclaim()["status"], "ready");
}

#[test]
fn no_duplicate_bindings_when_probes_overlap() {
    let lab = Lab::new();
    lab.status(["ok", "five", "weekly"]);
    let other = lab.home.join("Projects/service");
    let start = |cwd: &Path| {
        lab.cmd(&["account", "bind"])
            .current_dir(cwd)
            .env("PROBE_DELAY", "0.2")
            .spawn()
            .unwrap()
    };
    let jobs = [start(&lab.web), start(&other)];
    let mut ready = 0;
    for job in jobs {
        let output = job.wait_with_output().unwrap();
        assert!(output.status.success(), "{:?}", output.stderr);
        let row: Value = serde_json::from_slice(&output.stdout).unwrap();
        if row["status"] == "ready" {
            assert_eq!(row["account"], "1");
            ready += 1;
        } else {
            assert!(row["status"] == "no_free" || row["status"] == "busy");
        }
    }
    assert_eq!(ready, 1);
    let entries: Value = serde_json::from_str(&lab.run(&["account", "bindings"], 0)).unwrap();
    assert_eq!(entries.as_object().unwrap().len(), 1);
}

#[test]
fn bound_resume_needs_one_matching_exec_log() {
    let lab = Lab::new();
    bind(&lab, &lab.web);
    for args in [
        &["--last", "-"][..],
        &["--ephemeral", "-"],
        &["resume", "other", "-"],
    ] {
        run(&mut bound(&lab, "1", args), 2);
    }
    let args = ["resume", SID1, "-"];
    let path = lab.rollout(1, SID1);
    for bad in [
        None,
        Some(meta(SID1, &lab.web)),
        Some(exec_meta(SID1, &lab.home)),
        Some(exec_meta(SID2, &lab.web)),
    ] {
        if let Some(row) = bad {
            fs::write(&path, records(&[row])).unwrap();
        }
        assert!(run(&mut bound(&lab, "1", &args), 1).contains("relay.session_missing"));
    }
    fs::write(path, records(&[exec_meta(SID1, &lab.web)])).unwrap();
    run(&mut bound(&lab, "1", &args), 0);
    assert_eq!(lab.activity("launches"), ["1"]);
    assert_eq!(&lab.argv("1")[1..], ["exec", "--json", "resume", SID1, "-"]);
}

#[test]
fn only_current_structured_limit_allows_batch_handoff() {
    let lab = Lab::new();
    lab.shared();
    bind(&lab, &lab.web);
    lab.emit(
        1,
        SID1,
        &[exec_meta(SID1, &lab.web), user("usage_limit_exceeded")],
    );
    let first = run(bound(&lab, "1", &["-"]).env("CLIENT_EXIT", "1"), 1);
    assert!(!first.contains("relay.usage_limit"));
    assert_eq!(bind(&lab, &lab.web)["account"], "1");
    lab.emit(1, SID1, &[user("message"), denial()]);
    let retry = run(
        bound(&lab, "1", &["resume", SID1, "-"]).env("CLIENT_EXIT", "1"),
        1,
    );
    assert!(retry.contains("relay.usage_limit"), "{retry}");
    assert_eq!(lab.activity("launches"), ["1", "1"]);
    assert_eq!(bind(&lab, &lab.web)["account"], "2");
}

#[test]
fn interrupted_checkpoint_keeps_the_previous_account_receipt() {
    let lab = Lab::new();
    lab.shared();
    let bind_expected = |old: &str| -> Value {
        serde_json::from_str(&lab.run(&["account", "bind", old], 0)).unwrap()
    };
    assert_eq!(bind_expected("1")["status"], "unbound");
    assert_eq!(bind(&lab, &lab.web)["account"], "1");
    lab.status(["weekly", "ok", "ok"]);
    let next = bind_expected("1");
    assert_eq!(next["account"], "2");
    assert_eq!(bind_expected("1"), next);
    assert_eq!(bind_expected("3")["status"], "conflict");
    lab.run(&["account", "unbind"], 0);
    assert_eq!(bind_expected("1")["status"], "unbound");
}

#[test]
fn a_lagging_endpoint_cannot_return_the_just_exhausted_account() {
    let lab = Lab::new();
    lab.shared();
    let other = lab.home.join("Projects/service");
    bind(&lab, &lab.web);
    lab.emit(
        1,
        SID1,
        &[exec_meta(SID1, &lab.web), user("current request"), denial()],
    );
    let result = run(bound(&lab, "1", &["-"]).env("CLIENT_EXIT", "1"), 1);
    assert!(result.contains("relay.usage_limit"));
    assert_eq!(bind(&lab, &lab.web)["account"], "2");
    assert_eq!(bind(&lab, &other)["account"], "3");
    let _other = lab.lock("", json!({"queued_at":1}));
    run(&mut bound(&lab, "2", &["-"]), 0);
    assert_eq!(lab.activity("launches"), ["1", "2"]);
}

#[test]
fn reserves_neither_the_excluded_default_nor_a_bound_profile() {
    let lab = Lab::new();
    lab.settings(json!({"exclude_default":true,"share_history":true}));
    let other = lab.home.join("Projects/service");
    assert_eq!(bind(&lab, &lab.web)["account"], "2");
    assert_eq!(bind(&lab, &other)["account"], "3");
    assert!(
        lab.run(&["account", "archive", "--force", "2"], 2)
            .contains("busy")
    );
    assert!(lab.profile(2).is_dir());
    assert!(!lab.activity("probes").iter().any(|n| n == "1"));
}
