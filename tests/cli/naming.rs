use super::*;

const SID4: &str = "44444444-0000-4444-0000-444444444444";

fn enable(l: &Lab) {
    l.settings(json!({"share_history":true,"english_titles":true}));
}

fn linked(l: &Lab, account: usize, id: &str, parent: &str, name: &str) -> PathBuf {
    let log = l.log(account, id, name, &l.web);
    fs::write(
        &log,
        records(&[meta(id, &l.web), user(&format!("Продолжи сессию {parent}"))]),
    )
    .unwrap();
    log
}

fn check_rename(l: &Lab, account: usize, id: &str, title: &str) {
    let calls = l.activity(&format!("names-{account}"));
    assert_eq!(calls.len(), 1);
    let call: Value = serde_json::from_str(&calls[0]).unwrap();
    assert_eq!(call["params"], json!({"name":title,"threadId":id}));
}

#[test]
fn a_new_chat_selects_embedded_mode_only_for_the_title_hint() {
    let l = Lab::new();
    l.run(&["Собери ролик"], 0);
    assert_eq!(&l.argv("1")[1..], ["Собери ролик"]);
    enable(&l);
    for args in [
        &[][..],
        &["Собери ролик"],
        &["--no-alt-screen", "--", "--no-daemon"],
    ] {
        l.run(args, 0);
        let argv = l.argv("1");
        assert_eq!(argv[1], "-c");
        assert!(argv[2].starts_with("developer_instructions="));
        assert!(
            argv[2].contains("set_thread_title")
                && argv[2].contains("English")
                && argv[2].contains("#1")
        );
        assert_eq!(argv[3], "--no-daemon");
        assert_eq!(argv[4..], *args);
    }
    assert!(l.activity("names-1").is_empty());
}

#[test]
fn title_hint_respects_an_explicit_no_daemon_flag() {
    let l = Lab::new();
    enable(&l);
    let args = ["--no-alt-screen", "--no-daemon", "Hello"];
    l.run(&args, 0);
    let argv = l.argv("1");
    assert_eq!(argv[1], "-c");
    assert!(argv[2].starts_with("developer_instructions="));
    assert_eq!(argv[3..], args);
}

#[test]
fn leave_existing_instructions_profiles_and_noninteractive_runs_alone() {
    let l = Lab::new();
    enable(&l);
    for args in [
        &["-c", "developer_instructions=\"keep\"", "test"][..],
        &["--profile", "custom"],
        &["exec", "test"],
        &["review"],
        &["--remote", "unix://server"],
    ] {
        l.run(args, 0);
        assert_eq!(&l.argv("1")[1..], args);
    }
    l.put(".codex/config.toml", "developer_instructions = 'keep'");
    l.run(&["request"], 0);
    assert_eq!(&l.argv("1")[1..], ["request"]);
}

#[test]
fn old_names_current_names_and_numbers_survive_a_native_rename() {
    let l = Lab::new();
    enable(&l);
    let original = l.log(1, SID1, "Coffee Noir #1", &l.web);
    let second = linked(&l, 2, SID2, SID1, "An unrelated summary");
    linked(&l, 3, SID3, SID2, "Coffee Noir #3");
    // Updating part 1 must not steal the name of part 3.
    fs::OpenOptions::new()
        .append(true)
        .open(&original)
        .unwrap()
        .write_all(b"\n")
        .unwrap();
    for (name, account, id) in [
        ("Coffee Noir", "3", SID3),
        ("Coffee Noir #3", "3", SID3),
        ("COFFEE NOIR #2", "2", SID2),
        ("Coffee Noir #1", "1", SID1),
        ("An unrelated summary", "2", SID2),
    ] {
        l.run(&["resume", name], 0);
        assert_eq!(&l.argv(account)[1..], ["resume", id]);
        assert!(l.activity(&format!("names-{account}")).is_empty());
    }
    l.run_pinned("2", &["resume", "Coffee Noir"], 0);
    assert_eq!(&l.argv("2")[1..], ["resume", SID2]);
    assert!(read(second).contains(SID1));
    assert!(l.notes().is_empty());
}

#[test]
fn sibling_continuations_do_not_share_a_number_or_depend_on_mtime() {
    let l = Lab::new();
    l.log(1, SID1, "Pilot", &l.web);
    linked(&l, 3, SID3, SID1, "Continue");
    linked(&l, 2, SID2, SID1, "Continue");
    l.run(&["resume", "Pilot #3"], 0);
    assert_eq!(l.argv("3")[2], SID3);
    l.run(&["resume", "Pilot #2"], 0);
    assert_eq!(l.argv("2")[2], SID2);
}

#[test]
fn first_message_finds_renamed_continuations_with_an_image_and_a_stale_index() {
    let l = Lab::new();
    l.log(1, SID1, "Snowfall #1", &l.web);
    l.log(2, SID2, "Snowfall #2", &l.web);
    let db = l.profile(2).join("state_5.sqlite");
    run(l.command("/usr/bin/sqlite3").arg(&db).arg(format!(
        "CREATE TABLE threads(id TEXT, first_user_message TEXT); INSERT INTO threads VALUES ('{SID2}','[Image #1] Продолжи сессию {SID1} (диалог: a, лог: b)');")),0);
    linked(&l, 2, SID3, SID2, "New native name");
    let before = fs::read(&db).unwrap();
    l.run(&["resume", "Snowfall #3"], 0);
    assert_eq!(l.argv("2")[2], SID3);
    assert_eq!(fs::read(db).unwrap(), before);
}

#[test]
fn automatic_name_and_three_switches_assign_native_names_on_the_right_profiles() {
    let l = Lab::new();
    enable(&l);
    for (account, id, parent) in [
        (1, SID1, ""),
        (2, SID2, SID1),
        (3, SID3, SID2),
        (4, SID4, SID3),
    ] {
        let text = if parent.is_empty() {
            "Initial".into()
        } else {
            format!("Продолжи сессию {parent}")
        };
        let mut rows = vec![meta(id, &l.web), user(&text)];
        if account < 4 {
            rows.push(denial());
        }
        l.emit(account, id, &rows);
    }
    // The first chat's own title tool normally writes this index entry.
    l.put(
        ".codex/session_index.jsonl",
        records(&[json!({"id":SID1,"thread_name":"Winter Noir #1"})]),
    );
    l.run(&["Initial"], 0);
    assert_eq!(l.activity("launches"), ["1", "2", "3", "4"]);
    assert_eq!(l.argv("1").last().unwrap(), "Initial");
    assert!(l.activity("names-1").is_empty());
    for (account, id) in [(2, SID2), (3, SID3), (4, SID4)] {
        check_rename(&l, account, id, &format!("Winter Noir #{account}"));
        let args = l.argv(&account.to_string());
        assert!(!args.last().unwrap().contains("Winter Noir"));
    }
    let label = l.base.join(format!(".relay-titles/{SID2}.json"));
    assert_eq!(
        label.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        label
            .parent()
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    l.run(&["resume", "Winter Noir"], 0);
    assert_eq!(l.argv("4")[2], SID4);
    check_rename(&l, 4, SID4, "Winter Noir #4");
}

#[test]
fn automatic_name_from_the_root_is_used_after_an_id_resume() {
    let l = Lab::new();
    enable(&l);
    l.log(1, SID1, "Western Pilot #1", &l.web);
    linked(&l, 2, SID2, SID1, "Продолжи сессию");
    l.emit(
        3,
        SID3,
        &[meta(SID3, &l.web), user(&format!("Продолжи сессию {SID2}"))],
    );
    l.run_pinned("3", &["resume", SID2, "Retain this."], 0);
    check_rename(&l, 3, SID3, "Western Pilot #3");
    assert!(l.argv("3").last().unwrap().ends_with("Retain this."));
    assert!(l.activity("names-1").is_empty() && l.activity("names-2").is_empty());
}

#[test]
fn suggestion_for_an_unknown_english_topic_stays_out_of_later_snapshots() {
    let l = Lab::new();
    enable(&l);
    l.log(1, SID1, "Начни работу", &l.web);
    l.run_pinned("2", &["resume", SID1, "Уточнение"], 0);
    let prompt = l.argv("2").pop().unwrap();
    assert!(
        prompt.contains("set_thread_title")
            && prompt.contains("#2")
            && prompt.ends_with("Уточнение")
    );
    fs::write(
        l.rollout(2, SID2),
        records(&[meta(SID2, &l.web), user(&prompt)]),
    )
    .unwrap();
    l.run_pinned("3", &["resume", SID2], 0);
    assert!(l.argv("3").last().unwrap().contains("#3"));
    assert!(
        l.notes()
            .iter()
            .all(|p| !read(p).contains("set_thread_title"))
    );
}

#[test]
fn no_name_is_applied_to_empty_unrelated_or_resumed_chats() {
    for text in ["", "An unrelated prompt"] {
        let l = Lab::new();
        enable(&l);
        l.log(1, SID1, "Pilot #1", &l.web);
        let mut messages = vec![meta(SID2, &l.web)];
        if !text.is_empty() {
            messages.push(user(text));
        }
        l.emit(2, SID2, &messages);
        l.run_pinned("2", &["resume", SID1], 0);
        assert!(l.activity("names-2").is_empty());
    }
}

#[test]
fn native_rename_failure_does_not_lose_an_inherited_name_or_abort_a_chat() {
    let l = Lab::new();
    enable(&l);
    l.put("reject-name", "");
    l.log(1, SID1, "Automatic Name #1", &l.web);
    l.emit(
        2,
        SID2,
        &[
            meta(SID2, &l.web),
            user(&format!("Continue session {SID1}")),
        ],
    );
    assert!(
        l.run_pinned("2", &["resume", SID1], 0)
            .contains("native name")
    );
    l.run(&["resume", "Automatic Name #2"], 0);
    assert_eq!(l.argv("2")[2], SID2);
}

#[test]
fn relay_never_consumes_a_title_flag_or_creates_a_manual_label() {
    let l = Lab::new();
    for args in [
        &["--title", "Manual Name"][..],
        &["--title=Test"],
        &["--no-alt-screen", "--", "--title"],
    ] {
        l.run(args, 0);
        assert_eq!(&l.argv("1")[1..], args);
    }
    assert!(l.activity("names-1").is_empty());
    assert!(!l.base.join(".relay-titles").exists());
}

#[test]
fn no_gap_for_a_destination_that_exits_before_recording_its_first_prompt() {
    let l = Lab::new();
    enable(&l);
    l.log(1, SID1, "Pilot #1", &l.web);
    l.emit(1, SID1, &[denial()]);
    l.emit(2, SID2, &[meta(SID2, &l.web), denial()]);
    l.emit(
        3,
        SID3,
        &[meta(SID3, &l.web), user(&format!("Продолжи сессию {SID1}"))],
    );
    l.run(&["resume", SID1], 0);
    assert!(l.activity("names-2").is_empty());
    check_rename(&l, 3, SID3, "Pilot #2");
}

#[test]
fn a_cycle_is_bounded_and_an_archived_parent_keeps_a_saved_number() {
    let l = Lab::new();
    linked(&l, 1, SID1, SID2, "Cycle");
    linked(&l, 2, SID2, SID1, "Cycle");
    linked(&l, 3, SID3, SID4, "Other Film #6");
    l.run(&["resume", "Other Film #6"], 0);
    assert_eq!(l.argv("3")[2], SID3);
}

#[test]
fn later_user_messages_cannot_make_a_separate_task_a_continuation() {
    let l = Lab::new();
    l.log(1, SID1, "Parent", &l.web);
    let second = l.log(2, SID2, "Another topic", &l.web);
    writeln!(
        fs::OpenOptions::new().append(true).open(second).unwrap(),
        "{}",
        user(&format!("Продолжи сессию {SID1}"))
    )
    .unwrap();
    l.run(&["resume", "Another topic #1"], 0);
    assert_eq!(l.argv("2")[2], SID2);
    l.run(&["resume", "Parent #2"], 2);
}

#[test]
fn a_title_cannot_link_chats_against_their_actual_first_requests() {
    let l = Lab::new();
    l.log(1, SID1, "Real project", &l.web);
    l.log(2, SID2, &format!("Continue session {SID1}"), &l.web);
    l.run(&["resume", "Real project #2"], 2);
    assert!(l.activity("probes").is_empty());
}

#[test]
fn archiving_a_middle_profile_preserves_the_numbers_and_original_name() {
    let l = Lab::new();
    enable(&l);
    l.log(1, SID1, "Night Pilot #1", &l.web);
    linked(&l, 2, SID2, SID1, "Night Pilot #2");
    l.emit(
        3,
        SID3,
        &[meta(SID3, &l.web), user(&format!("Продолжи сессию {SID2}"))],
    );
    l.run_pinned("3", &["resume", SID2], 0);
    check_rename(&l, 3, SID3, "Night Pilot #3");
    fs::rename(l.profile(2), l.base.join(".archived")).unwrap();
    l.run(&["resume", "Night Pilot #3"], 0);
    assert_eq!(l.argv("3")[2], SID3);
    l.run(&["resume", "Night Pilot"], 0);
    assert_eq!(l.argv("3")[2], SID3);
    l.run(&["resume", "Night Pilot #2"], 2);
}
