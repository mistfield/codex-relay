use super::*;

#[test]
fn clean_home_leaves_policy_to_codex() {
    let l = Lab::new();
    fs::remove_file(l.home.join(SETTINGS)).unwrap();
    l.put(".codex/config.toml", "private settings");
    l.run(&["2", "a request"], 0);
    assert_eq!(l.argv("2"), [l.web.to_str().unwrap(), "a request"]);
    assert!(!l.profile(2).join("config.toml").exists());
    assert_eq!(l.count(), 0);
}
#[test]
fn config_is_home_scoped_and_explicit_flags_win() {
    let l = Lab::new();
    l.settings(json!({"sandbox":"workspace-write","approval":"on-request"}));
    fs::write(l.web.join("config.json"), r#"{"approval":"never"}"#).unwrap();
    l.run(&["1", "one"], 0);
    assert_eq!(
        &l.argv("1")[1..],
        ["-a", "on-request", "-s", "workspace-write", "one"]
    );
    for args in [
        &["--sandbox", "read-only", "-a", "on-request"][..],
        &["-p", "dev"],
        &["--approve-for-me"],
    ] {
        l.run(args, 0);
        assert_eq!(&l.argv("1")[1..], args);
    }
}
#[test]
fn excluded_default_is_never_probed_selected_or_used_for_admin() {
    let l = Lab::new();
    l.run(&["acc", "ls"], 0);
    fs::remove_file(l.home.join("probes")).unwrap();
    l.settings(json!({"exclude_default":true}));
    let table = l.run(&["acc", "ls"], 0);
    let ids: Vec<_> = table
        .lines()
        .skip(1)
        .filter_map(|row| row.split_whitespace().next())
        .collect();
    assert_eq!(ids, ["2", "3"]);
    let mut legacy = l.command(RELAY);
    assert!(run(legacy.args(["--account", "1", "--"]), 2).contains("excluded from Relay"));
    for args in [
        &["1"][..],
        &["default"],
        &["acc", "login", "1"],
        &["logout"],
    ] {
        assert!(l.run(args, 2).contains("excluded from Relay"));
    }
    l.run(&[], 0);
    assert!(!l.activity("probes").iter().any(|id| id == "1"));
    assert!(!l.home.join("args-1").exists());
    assert!(l.home.join("args-2").exists() || l.home.join("args-3").exists());
    l.run(&["2", "login", "status"], 0);
    assert_eq!(&l.argv("2")[1..], ["login", "status"]);
    l.run(&["--version"], 0);
}

#[test]
fn invalid_settings_stop_before_probe() {
    let l = Lab::new();
    for input in ["{", "[]", r#"{"share_history":1}"#, r#"{"sandbox":"true"}"#] {
        l.put(SETTINGS, input);
        l.run(&[], 2);
    }
    assert!(l.activity("probes").is_empty());
}
#[test]
fn admin_commands_do_not_need_probes() {
    let l = Lab::new();
    for args in [
        &["--version"][..],
        &["resume", "--help"],
        &["login", "status"],
        &["mcp", "list"],
        &["doctor"],
    ] {
        l.run(args, 0);
        assert_eq!(&l.argv("1")[1..], args);
    }
    assert!(l.activity("probes").is_empty());
}
#[test]
fn account_listing_uses_ls_in_help_and_errors() {
    let l = Lab::new();
    let help = l.run(&["acc", "help"], 0);
    assert!(help.contains("codex acc ls"));
    assert!(!help.contains("codex acc list"));
    assert!(
        l.run(&["acc", "list"], 2)
            .contains("Unknown account command")
    );
    let usage = "usage: codex acc ls [-h]";
    assert!(l.run(&["acc", "ls", "--help"], 0).starts_with(usage));
    assert_eq!(l.run(&["acc", "ls", "--bad"], 2).trim(), usage);
    assert!(l.run(&["99"], 2).contains("Run codex acc ls."));
    assert!(l.activity("probes").is_empty());
}

#[test]
fn profile_help_never_changes_accounts_or_starts_codex() {
    let l = Lab::new();
    for (action, name) in [("add", "work"), ("login", "2"), ("rm", "2")] {
        for flag in ["--help", "-h"] {
            for args in [&["acc", action, name, flag][..], &["acc", action, flag]] {
                assert!(l.run(args, 0).contains(&format!("codex acc {action}")));
            }
        }
    }
    assert!(!l.base.join("work").exists() && l.profile(2).exists());
    assert!(!l.base.join(".relay-cache").exists());
    assert!(l.activity("launches").is_empty());
    assert!(l.activity("probes").is_empty());
    assert!(l.activity("browser").is_empty());
}

#[test]
fn a_login_status_check_does_not_restart_the_daemon() {
    let l = Lab::new();
    l.run(&["acc", "login", "2", "status"], 0);
    assert_eq!(l.activity("launches"), ["2"]);
    assert_eq!(&l.argv("2")[1..], ["login", "status"]);
    assert!(!l.base.join(".relay-cache").exists());
}

#[test]
fn add_requires_an_explicit_sign_in_method_for_native_login() {
    let l = Lab::new();
    for option in ["--", "status", "--unexpected"] {
        l.run(&["acc", "add", "work", option], 2);
        assert!(!l.base.join("work").exists());
    }
    assert!(l.activity("launches").is_empty());
    assert!(l.activity("browser").is_empty());
}

#[test]
fn a_closed_output_pipe_exits_cleanly() {
    let l = Lab::new();
    for args in [
        &["acc", "help"][..],
        &["acc", "ls"],
        &["nosleep", "status"],
        &["--demo"],
        &["--demo", "queue"],
        &["--relay-version"],
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = l.cmd(args).stdout(writer).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        assert!(output.stderr.is_empty());
    }
}
#[test]
fn numeric_names_and_reserved_words() {
    let l = Lab::new();
    fs::create_dir(l.base.join("01")).unwrap();
    assert_eq!(l.run(&["acc", "ls"], 0).lines().count(), 4);
    for name in ["01", "00", "0", "99", "free"] {
        l.run(&[name, "web"], 2);
    }
    for name in [
        "web",
        "../../other",
        "app-server",
        "acc",
        "resume",
        "1",
        "0",
    ] {
        l.run(&["acc", "add", name], 2);
    }
    assert!(l.activity("launches").is_empty());
}
#[test]
fn named_profile_and_project_in_either_order() {
    let l = Lab::new();
    fs::create_dir(l.base.join("work")).unwrap();
    for args in [["work", "api"], ["api", "work"]] {
        l.run(&args, 0);
        assert_eq!(
            l.argv("work"),
            [l.home.join("Projects/service").to_str().unwrap()]
        );
    }
}
#[test]
fn relative_working_directory_and_spaces() {
    let l = Lab::new();
    let folder = l.web.join("a b");
    fs::create_dir(&folder).unwrap();
    for args in [
        &["web", "--cd=a b"][..],
        &["web", "-C", "a b"],
        &["web", "-Ca b"],
    ] {
        l.run(args, 0);
        let argv = l.argv("1");
        assert_eq!(Path::new(&argv[0]), folder);
        assert!(
            argv[1..]
                .iter()
                .any(|s| s.ends_with(folder.to_str().unwrap()))
        );
    }
    assert!(l.run(&["-C", "nowhere"], 2).contains("Folder not found"));
    l.run(&["-C"], 2);
}
#[test]
fn manual_profile_and_status_propagate() {
    let l = Lab::new();
    run(
        l.cmd(&["2", "web", "exec", "say hello"])
            .env("CLIENT_EXIT", "7"),
        7,
    );
    assert_eq!(&l.argv("2")[1..], ["exec", "say hello"]);
    assert_eq!(l.activity("probes"), ["2"]);
    assert_eq!(l.count(), 0);
}
#[test]
fn pipe_has_no_email_color_or_error_details() {
    let l = Lab::new();
    l.status(["ok", "error", "weekly"]);
    l.lock("2", json!({"session_id":SID2}));
    let text = run(l.cmd(&["acc", "ls"]).env("CODEX_THREAD_ID", SID2), 0);
    assert_eq!(text.lines().count(), 4);
    for expected in ["*2", "BUSY", "web", "READY", "WEEK LIMIT"] {
        assert!(text.contains(expected), "{text}");
    }
    for hidden in ["@example", "offline", "plus", "\x1b", "ERR"] {
        assert!(!text.contains(hidden));
    }
}
#[test]
fn a_large_profile_list_is_probed_once_per_row_and_rendered_in_order() {
    let l = Lab::new();
    for id in 4..=18 {
        fs::create_dir(l.profile(id)).unwrap();
    }
    l.put("probe-11", "five");
    l.put("probe-15", "weekly");
    l.lock("18", json!({}));
    let out = run(l.cmd(&["acc", "ls"]).env("PROBE_DELAY", "0.07"), 0);
    let rows: Vec<_> = out.lines().skip(1).collect();
    let mut probed: Vec<_> = l
        .activity("probes")
        .iter()
        .map(|s| s.parse::<u8>().unwrap())
        .collect();
    probed.sort_unstable();
    assert_eq!(probed, (1..=18).collect::<Vec<_>>());
    assert_eq!(rows.len(), 18);
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row.split_whitespace().next().unwrap(), (i + 1).to_string());
    }
    assert!(rows[10].contains("5H LIMIT") && rows[14].contains("WEEK LIMIT"));
    assert!(rows[17].contains("BUSY"));
    assert_eq!(out.matches("READY").count(), 15);
    assert!(l.activity("launches").is_empty());
}

#[test]
fn manual_profile_is_not_substituted() {
    let l = Lab::new();
    l.lock("2", json!({}));
    assert!(l.run(&["2"], 1).contains("unavailable"));
    assert!(l.activity("launches").is_empty() && l.activity("probes").is_empty());
}
#[test]
fn automatic_selection_skips_busy_profiles() {
    let l = Lab::new();
    l.lock("1", json!({}));
    l.status(["ok", "five", "ok"]);
    l.run(&["web", "-m", "example", "мой текст"], 0);
    assert_eq!(&l.argv("3")[1..], ["-m", "example", "мой текст"]);
    assert!(!l.activity("probes").contains(&"1".into()));
    assert_eq!(l.count(), 1);
}
#[test]
fn busy_or_unverified_profiles_cannot_start() {
    let l = Lab::new();
    for cases in [
        ["guest", "api", "missing"],
        ["five", "deny", "weekly"],
        ["missing", "error", "five"],
    ] {
        l.status(cases);
        assert!(l.run(&[], 1).contains("codex acc ls"));
    }
    assert!(l.activity("launches").is_empty());
    assert_eq!(l.count(), 0);
}
#[test]
fn transient_failure_gets_one_retry_when_all_other_checks_fail() {
    let l = Lab::new();
    l.status(["five", "transient", "weekly"]);
    l.run(&[], 0);
    let mut probes = l.activity("probes");
    probes.sort();
    assert_eq!(probes, ["1", "2", "2", "3"]);
    assert_eq!(l.activity("launches"), ["2"]);
}
#[test]
fn cache_contains_no_identity_and_is_only_a_hint() {
    let l = Lab::new();
    l.run(&["acc", "ls"], 0);
    let path = l.base.join(".relay-cache/profiles.json");
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(
        path.parent()
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let data = read(&path);
    for private in ["email", "@example.org", "plus"] {
        assert!(!data.contains(private));
    }
    l.put("probes", "");
    l.run(&[], 0);
    assert_eq!(l.activity("probes"), ["1"]);
    l.status(["weekly", "five", "ok"]);
    l.run(&[], 0);
    assert_eq!(l.activity("launches"), ["1", "3"]);
}
#[test]
fn replacing_a_profile_invalidates_the_cache() {
    let l = Lab::new();
    l.run(&["acc", "ls"], 0);
    fs::rename(l.profile(2), l.base.join(".older")).unwrap();
    fs::create_dir(l.profile(2)).unwrap();
    l.put("probes", "");
    l.run(&[], 0);
    assert_eq!(l.activity("probes").len(), 3);
}
#[test]
fn queue_reserves_only_the_pinned_slot() {
    let l = Lab::new();
    l.lock("", json!({"pinned_account":"2","queued_at":1}));
    let rows = l.run(&["acc", "ls"], 0);
    assert!(rows.contains("RESERVED"));
    l.run(&["2"], 1);
    l.run(&["1"], 0);
    assert_eq!(l.activity("launches"), ["1"]);
}
#[test]
fn malformed_and_stale_locks_are_ignored() {
    let l = Lab::new();
    for (name, data) in [
        ("broken", "{"),
        ("list", "[]"),
        ("bad", r#"{"pid":true,"account":"1"}"#),
        ("2147483647", r#"{"pid":2147483647,"account":"1"}"#),
    ] {
        fs::write(l.locks.join(format!("{name}.json")), data).unwrap();
    }
    assert!(!l.run(&["acc", "ls"], 0).contains("BUSY"));
    assert_eq!(l.count(), 4);
    l.run(&[], 0);
    assert!(!l.locks.join("2147483647.json").exists());
    assert_eq!(l.activity("launches"), ["1"]);
}
#[test]
fn launch_is_blocked_if_a_reservation_cannot_be_published() {
    let l = Lab::new();
    fs::create_dir(l.locks.join(".select.lock")).unwrap();
    l.run(&[], 1);
    assert!(l.activity("launches").is_empty());
}
#[test]
fn three_launchers_choose_distinct_profiles() {
    let l = Lab::new();
    let jobs: Vec<_> = (0..3)
        .map(|_| l.cmd(&[]).env("HOLD", "yes").spawn().unwrap())
        .collect();
    wait_for(|| l.activity("launches").len() == 3);
    assert_eq!(l.run(&["acc", "ls"], 0).matches("BUSY").count(), 3);
    l.run(&[], 1);
    l.put("release", "");
    for job in jobs {
        assert!(job.wait_with_output().unwrap().status.success());
    }
    assert_eq!(l.count(), 0);
    let mut ids = l.activity("launches");
    ids.sort();
    assert_eq!(ids, ["1", "2", "3"]);
}
#[test]
fn login_clears_an_inherited_profile_and_invalidates_cache() {
    let l = Lab::new();
    l.run(&["acc", "ls"], 0);
    run(
        l.cmd(&["acc", "login", "1"])
            .env("CODEX_HOME", l.profile(3))
            .env("CLIENT_EXIT", "8"),
        8,
    );
    assert_eq!(l.activity("launches"), ["1"]);
    assert!(!l.base.join(".relay-cache/profiles.json").exists());
    assert_eq!(l.count(), 0);
}
#[test]
fn daemon_restart_failure_has_the_right_exit_code() {
    let l = Lab::new();
    assert!(
        run(l.cmd(&["acc", "login", "2"]).env("DAEMON_EXIT", "8"), 8)
            .contains("daemon restart failed")
    );
    assert_eq!(l.activity("launches"), ["2", "2"]);
    assert_eq!(&l.argv("2")[1..], ["app-server", "daemon", "restart"]);
}
#[test]
fn incomplete_signup_can_be_retried() {
    let l = Lab::new();
    l.settings(json!({"share_config":true}));
    l.put(".codex/config.toml", "settings");
    assert!(
        run(
            l.cmd(&["acc", "add", "work", "--device-auth"])
                .env("CLIENT_EXIT", "7"),
            7
        )
        .contains("retry")
    );
    assert!(!l.base.join("work").exists());
    assert_eq!(fs::read_dir(l.base.join(".archive")).unwrap().count(), 1);
    l.run(&["acc", "add", "work"], 0);
    assert_eq!(
        fs::read_link(l.base.join("work/config.toml")).unwrap(),
        l.profile(1).join("config.toml")
    );
    assert_eq!(l.count(), 0);
}
#[test]
fn add_opens_one_incognito_window_for_the_new_profile() {
    let l = Lab::new();
    let out = l.run(&["acc", "add", "4"], 0);
    assert!(out.contains("Signed in to account 4"));
    assert!(!out.contains("state=fixture"));
    assert_eq!(l.activity("signins"), ["4"]);
    assert!(l.profile(4).is_dir());
    assert!(l.activity("launches").is_empty());
    assert_eq!(
        l.activity("browser"),
        [
            "-n",
            "-b",
            "com.google.Chrome",
            "--args",
            "--incognito",
            "--new-window",
            "https://auth.openai.com/oauth/authorize?state=fixture&param=x%2By"
        ]
    );
    assert_eq!(l.count(), 0);
}
#[test]
fn failed_sign_in_does_not_launch_a_regular_browser_or_keep_a_profile() {
    for (key, value, attempts) in [
        ("LOGIN_MODE", "refused", 0),
        ("LOGIN_MODE", "bad-url", 0),
        ("LOGIN_MODE", "failed", 1),
        ("OPEN_EXIT", "1", 1),
    ] {
        let l = Lab::new();
        let out = run(l.cmd(&["acc", "add", "work"]).env(key, value), 1);
        assert!(!out.contains("private details") && !out.contains("https://"));
        let args = l.activity("browser");
        assert_eq!(args.len(), 7 * attempts);
        assert_eq!(
            args.iter().filter(|s| *s == "--incognito").count(),
            attempts
        );
        assert!(l.activity("launches").is_empty());
        assert!(!l.base.join("work").exists());
        assert_eq!(l.count(), 0);
    }
}
#[test]
fn explicit_login_methods_and_existing_profiles_use_the_native_cli() {
    let l = Lab::new();
    for (name, flag) in [
        ("work", "--device-auth"),
        ("test", "--with-api-key"),
        ("dev", "--with-access-token"),
    ] {
        l.run(&["acc", "add", name, flag], 0);
        assert_eq!(&l.argv(name)[1..], ["login", flag]);
    }
    run(l.cmd(&["acc", "login", "2"]).env("CLIENT_EXIT", "7"), 7);
    assert_eq!(&l.argv("2")[1..], ["login"]);
    assert!(l.activity("signins").is_empty());
    assert!(l.activity("browser").is_empty());
}
#[test]
fn keep_profile_specific_configuration() {
    let l = Lab::new();
    l.settings(json!({"share_config":true}));
    l.put(".codex/config.toml", "default");
    l.put(".codex-accounts/1/config.toml", "custom");
    l.run(&["2"], 0);
    assert_eq!(read(l.profile(2).join("config.toml")), "custom");
}
#[test]
fn archive_moves_the_entire_profile_only_when_idle() {
    let l = Lab::new();
    l.put(".codex-accounts/1/keep", "contents");
    let lock = l.lock("2", json!({}));
    for args in [&["acc", "rm", "--force", "2"][..], &["acc", "login", "2"]] {
        assert!(l.run(args, 2).contains("busy"));
    }
    fs::remove_file(lock).unwrap();
    assert!(l.run(&["acc", "rm", "2"], 0).contains("Cancelled"));
    assert!(l.profile(2).is_dir());
    l.run(&["acc", "rm", "-f", "2"], 0);
    let dir = fs::read_dir(l.base.join(".archive"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(!l.profile(2).exists());
    assert_eq!(read(dir.join("1/keep")), "contents");
}
#[test]
fn archive_rejects_profile_replaced_during_confirmation() {
    let l = Lab::new();
    let mut p = l
        .cmd(&["acc", "rm", "2"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = p.stdout.take().unwrap();
    let mut data = vec![0u8; "Archive profile 2".len()];
    stdout.read_exact(&mut data).unwrap();
    fs::rename(l.profile(2), l.base.join(".original")).unwrap();
    fs::create_dir(l.profile(2)).unwrap();
    p.stdin.take().unwrap().write_all(b"y\n").unwrap();
    let output = p.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("changed"));
    assert!(l.profile(2).exists());
}
#[test]
fn archive_does_not_follow_links() {
    let l = Lab::new();
    symlink(&l.web, l.base.join("linked")).unwrap();
    l.run(&["acc", "rm", "-f", "linked"], 2);
    assert!(l.base.join("linked").is_symlink() && l.web.is_dir());
}

#[test]
fn profile_case_cannot_hide_an_active_window() {
    let l = Lab::new();
    let dir = l.base.join("Work");
    fs::create_dir(&dir).unwrap();
    l.lock("Work", json!({}));
    for action in [&["login", "work"][..], &["rm", "-f", "work"]] {
        l.run(&[&["acc"][..], action].concat(), 2);
        assert!(dir.is_dir());
    }
    assert!(l.activity("launches").is_empty());
}
#[test]
fn busy_and_expired_waiters() {
    let l = Lab::new();
    l.lock(
        "",
        json!({"queued_at":1,"updated_at":1,"reserved_account":"1"}),
    );
    l.run(&[], 0);
    assert_eq!(l.activity("launches"), ["1"]);
}

#[test]
fn archive_stops_the_selected_daemon_only_after_confirming_idle() {
    let l = Lab::new();
    let daemon = l.profile(2).join("app-server-daemon");
    fs::create_dir(&daemon).unwrap();
    let lock = l.lock("2", json!({}));
    l.run(&["acc", "rm", "--force", "2"], 2);
    fs::remove_file(lock).unwrap();
    l.run(&["acc", "rm", "2"], 0);
    assert!(l.activity("launches").is_empty());
    let args = &["acc", "rm", "-f", "2"];
    assert!(run(l.cmd(args).env("DAEMON_EXIT", "1"), 1).contains("Profile kept"));
    assert!(daemon.exists() && !l.base.join(".archive").exists());
    fs::write(
        daemon.join("daemon-updater.pid"),
        json!({"pid":std::process::id(),"processStartTime":"stale"}).to_string(),
    )
    .unwrap();
    run(l.cmd(args).env("CODEX_HOME", l.profile(3)), 0);
    assert!(!l.profile(2).exists() && l.profile(3).exists());
    assert_eq!(l.activity("launches"), ["2", "2"]);
    assert_eq!(&l.argv("2")[1..], ["app-server", "daemon", "stop"]);
}

#[test]
fn archive_rejects_redirected_daemon_directory() {
    let l = Lab::new();
    symlink(l.profile(3), l.profile(2).join("app-server-daemon")).unwrap();
    assert!(l.run(&["acc", "rm", "-f", "2"], 1).contains("Profile kept"));
    assert!(l.profile(2).exists() && l.profile(3).exists());
    assert!(l.activity("launches").is_empty());
}

#[test]
fn demo_modes_are_offline_even_with_redirected_output_or_a_typo() {
    let l = Lab::new();
    l.put(SETTINGS, "invalid");
    let quick = l.run(&["--demo"], 0);
    let full = l.run(&["--demo", "queue"], 0);
    for text in [&quick, &full] {
        assert!(text.contains("checking accounts") && text.contains("switching  2 → 3"));
        assert!(!text.contains('\x1b'));
    }
    assert!(!quick.contains("in queue") && full.contains("in queue"));
    assert!(
        l.run(&["--demo", "wrong"], 2)
            .contains("--demo [start | queue]")
    );
    let start = l.run(&["--demo", "start"], 0);
    assert!(start.contains("account 12 selected") && !start.contains("switching"));
    assert!(l.activity("probes").is_empty() && l.activity("launches").is_empty());
}
