use super::*;

#[test]
fn automatic_handoff_prefers_quota_over_a_slightly_earlier_reset() {
    let l = Lab::new();
    l.shared();
    let reset = chrono::Local::now().timestamp() + 9000;
    l.remaining(2, 4, 22, reset);
    l.remaining(3, 98, 37, reset + 18);
    let original = "x".repeat(228_005);
    l.emit(1, SID1, &[meta(SID1, &l.web), user(&original), denial()]);
    l.run_pinned("1", &[], 0);
    assert_eq!(l.activity("launches"), ["1", "3"]);
    let prompt = l.argv("3").pop().unwrap();
    assert!(prompt.contains("part-0020.md") && prompt.contains(SID1));
    let notes = l.notes();
    assert_eq!(notes.len(), 1);
    let folder = notes[0].parent().unwrap();
    let transcript: String = (1..=20)
        .map(|i| read(folder.join(format!("part-{i:04}.md"))))
        .collect();
    assert_eq!(transcript.matches(&original).count(), 1);
}

#[test]
fn automatic_resume_uses_the_largest_fallback_and_respects_weekly_capacity() {
    let l = Lab::new();
    l.shared();
    l.log(1, SID1, "First", &l.web);
    l.put("probe-1", "five");
    let reset = chrono::Local::now().timestamp() + 8000;
    l.remaining(2, 7, 85, reset);
    l.remaining(3, 24, 5, reset + 10);
    l.run(&["resume", SID1, "one"], 0);
    assert!(l.argv("3").last().unwrap().ends_with("one"));
    l.remaining(3, 95, 4, reset - 10);
    l.run(&["resume", SID1, "two"], 0);
    assert!(l.argv("2").last().unwrap().ends_with("two"));
    l.remaining(2, 25, 5, reset);
    l.remaining(3, 99, 10, reset + 20);
    l.run(&["resume", SID1, "three"], 0);
    assert!(l.argv("2").last().unwrap().ends_with("three"));
    assert_eq!(l.activity("launches"), ["3", "2", "2"]);
}

#[test]
fn only_automatic_transfers_wait_for_more_than_five_percent() {
    let l = Lab::new();
    l.shared();
    let path = l.log(1, SID1, "Long chat", &l.web);
    let history = |parts: usize| {
        fs::write(
            &path,
            records(&[meta(SID1, &l.web), user(&"x".repeat(parts * 12_000 - 100))]),
        )
        .unwrap();
    };
    history(15);
    l.status(["five", "ok", "weekly"]);
    l.remaining(2, 5, 35, 0);
    assert!(
        l.run(&["resume", SID1], 1)
            .contains("codex-relay account list")
    );
    assert!(l.notes().is_empty() && l.activity("launches").is_empty());
    l.run_pinned("2", &["resume", SID1], 0);
    assert!(l.argv("2").last().unwrap().contains("part-0015.md"));
    l.remaining(1, 1, 10, 0);
    l.run(&["resume", SID1], 0);
    assert_eq!(&l.argv("1")[1..], ["resume", SID1]);
    l.put("probe-1", "five");
    history(14);
    l.run(&["resume", SID1], 0);
    assert!(l.argv("2").last().unwrap().contains("part-0014.md"));
    history(15);
    l.remaining(2, 6, 35, 0);
    l.run(&["resume", SID1], 0);
    assert_eq!(l.activity("launches"), ["2", "1", "2", "2"]);
    assert_eq!(l.notes().len(), 3);
    assert_eq!(l.count(), 0);
}

#[test]
fn native_resume_uses_owner_by_title_or_id() {
    let l = Lab::new();
    l.shared();
    l.log(3, SID3, "Третья серия", &l.web);
    for key in ["треТЬЯ сеРИЯ", SID3] {
        l.run(
            &["-m", "test", "resume", key, "--sandbox", "read-only", "ещё"],
            0,
        );
        assert_eq!(
            &l.argv("3")[1..],
            [
                "-m",
                "test",
                "resume",
                SID3,
                "--sandbox",
                "read-only",
                "ещё"
            ]
        );
    }
    assert_eq!(l.activity("probes"), ["3", "3"]);
    assert!(l.notes().is_empty());
}
#[test]
fn last_respects_project_boundaries_and_profile() {
    let l = Lab::new();
    let nested = l.web.join("sub");
    fs::create_dir(&nested).unwrap();
    let other = l.web.with_file_name("website-preview");
    fs::create_dir(&other).unwrap();
    l.log(1, SID1, "Old", &l.web);
    thread::sleep(Duration::from_millis(10));
    l.log(2, SID2, "Nested", &nested);
    thread::sleep(Duration::from_millis(10));
    l.log(3, SID3, "Other", &other);
    l.run(&["resume", "--last", "follow-up"], 0);
    assert_eq!(
        l.argv("2"),
        [nested.to_str().unwrap(), "resume", SID2, "follow-up"]
    );
    l.run_pinned("1", &["resume", "--last"], 0);
    assert_eq!(l.argv("1")[2], SID1);
    l.run(&["resume", "--last", "--all"], 0);
    assert_eq!(l.argv("3"), [other.to_str().unwrap(), "resume", SID3]);
}
#[test]
fn ignore_helpers_and_inconsistent_filenames() {
    let l = Lab::new();
    let path = l.log(1, SID1, "Valid", &l.web);
    let mut sub = meta(SID2, &l.web);
    sub["payload"]["source"] = json!({"subagent":"test"});
    fs::write(l.rollout(2, SID2), records(&[sub])).unwrap();
    fs::copy(path, l.rollout(1, SID3)).unwrap();
    symlink(l.rollout(1, SID1), l.rollout(3, SID1)).unwrap();
    l.run(&["resume", "--last"], 0);
    assert_eq!(l.activity("launches"), ["1"]);
    assert_eq!(l.argv("1")[2], SID1);
}
#[test]
fn ambiguous_title_requires_a_selection() {
    let l = Lab::new();
    l.log(1, SID1, "Build", &l.web);
    l.log(2, SID2, "Build", &l.web);
    assert!(l.run(&["resume", "Build"], 2).contains("Several"));
    assert!(l.activity("probes").is_empty());
}
#[test]
fn explicit_cd_cannot_redirect_a_chat() {
    let l = Lab::new();
    let other = l.web.with_file_name("service");
    l.log(1, SID1, "Other", &other);
    assert!(
        l.run(&["-C", ".", "resume", SID1], 2)
            .contains("not found in website")
    );
    l.run(&["-C", ".", "resume", "--all"], 2);
    assert!(l.activity("probes").is_empty());
    l.run(&["resume", SID1], 0);
    assert_eq!(l.argv("1")[0], other.to_str().unwrap());
}
#[test]
fn open_session_is_checked_before_probes() {
    let l = Lab::new();
    l.log(1, SID1, "Title", &l.web);
    for field in ["session_id", "source_session_id", "requested_session_id"] {
        l.lock("2", json!({(field):SID1}));
        assert!(l.run(&["resume", SID1], 2).contains("already open"));
    }
    assert!(l.activity("probes").is_empty());
}
#[test]
fn two_windows_cannot_open_one_conversation() {
    let l = Lab::new();
    l.shared();
    l.log(1, SID1, "Title", &l.web);
    let mut a = l.cmd(&["resume", SID1]).env("HOLD", "yes").spawn().unwrap();
    let mut b = l.cmd(&["resume", SID1]).env("HOLD", "yes").spawn().unwrap();
    wait_for(|| a.try_wait().unwrap().is_some() || b.try_wait().unwrap().is_some());
    wait_for(|| !l.activity("launches").is_empty());
    l.put("release", "");
    let mut codes = [a.wait().unwrap().code(), b.wait().unwrap().code()];
    codes.sort();
    assert_eq!(codes, [Some(0), Some(2)]);
    assert_eq!(l.activity("launches"), ["1"]);
    assert_eq!(l.count(), 0);
}
#[test]
fn history_sharing_requires_opt_in() {
    let l = Lab::new();
    l.log(2, SID2, "Talk", &l.web);
    l.status(["ok", "five", "ok"]);
    l.run(&["resume", SID2], 1);
    assert!(
        l.run_pinned("1", &["resume", SID2], 2)
            .contains("Cross-account")
    );
    assert!(l.activity("launches").is_empty() && l.notes().is_empty());
}
#[test]
fn even_after_denial_sharing_is_off_by_default() {
    let l = Lab::new();
    l.limited(1, SID1);
    assert!(l.run(&["request"], 1).contains("Conversation saved"));
    assert_eq!(l.activity("launches"), ["1"]);
    assert!(l.notes().is_empty());
}
#[test]
fn snapshot_preserves_flags_and_multiline_request_once() {
    let l = Lab::new();
    l.shared();
    l.log(2, SID2, "Talk", &l.web);
    l.status(["five", "weekly", "ok"]);
    let text = "Проверь\nещё раз";
    l.run(
        &[
            "-m",
            "example",
            "resume",
            SID2,
            "--search",
            "-s",
            "read-only",
            text,
        ],
        0,
    );
    let argv = l.argv("3");
    assert_eq!(
        &argv[1..6],
        ["-m", "example", "--search", "-s", "read-only"]
    );
    let prompt = argv.last().unwrap();
    assert!(prompt.ends_with(text));
    assert!(prompt.contains(SID2));
    let notes = l.notes();
    assert_eq!(notes.len(), 1);
    let path = &notes[0];
    let body = read(path);
    assert!(body.contains("Sample request") && !body.contains(text));
    assert!(prompt.contains(path.to_str().unwrap()));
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
}
#[test]
fn busy_owner_different_chat_shares_only_when_enabled() {
    let l = Lab::new();
    l.shared();
    l.log(2, SID2, "Talk", &l.web);
    l.lock("2", json!({"session_id":SID1}));
    l.run(&["resume", SID2], 0);
    assert!(!l.activity("probes").contains(&"2".into()));
    assert!(l.argv("1").last().unwrap().contains(SID2));
}
#[test]
fn reject_ambiguous_or_untransferable_arguments() {
    let l = Lab::new();
    l.shared();
    l.log(2, SID2, "Talk", &l.web);
    l.status(["ok", "weekly", "ok"]);
    for extra in [&["--worktree"][..], &["--unknown"], &["one", "two"]] {
        l.run(&[&["resume", SID2], extra].concat(), 2);
    }
    assert!(l.activity("launches").is_empty() && l.notes().is_empty());
    assert_eq!(l.count(), 0);
}
#[test]
fn do_not_replay_noninteractive_commands() {
    for cmd in ["exec", "e", "review", "fork", "--worktree", "--cloud"] {
        let l = Lab::new();
        l.shared();
        l.limited(1, SID1);
        assert!(l.run(&[cmd, "request"], 2).contains("Cannot preserve"));
        assert_eq!(l.activity("launches"), ["1"]);
        assert!(l.notes().is_empty());
    }
}
#[test]
fn resume_request_survives_early_limit_once() {
    for recorded in [false, true] {
        let l = Lab::new();
        l.shared();
        l.log(1, SID1, "Talk", &l.web);
        let request = "An extra question";
        let mut data = vec![];
        if recorded {
            data.push(user(request));
        }
        data.push(denial());
        l.emit(1, SID1, &data);
        l.run(&["resume", SID1, request], 0);
        let text = read(&l.notes()[0]) + l.argv("2").last().unwrap();
        assert_eq!(text.matches(request).count(), 1);
    }
}
#[test]
fn context_written_before_an_early_limit_is_not_a_recorded_request() {
    let l = Lab::new();
    l.shared();
    l.log(1, SID1, "Talk", &l.web);
    let context = |s: &str| {
        json!({
            "type": "response_item",
            "payload": {"type":"message","role":"user","content":[{"type":"input_text","text":s}]}
        })
    };
    l.emit(
        1,
        SID1,
        &[
            context("# AGENTS.md instructions for this project"),
            context("<environment_context>startup</environment_context>"),
            context(" "),
            denial(),
        ],
    );
    l.run(&["resume", SID1, "One more thing"], 0);
    assert!(l.argv("2").last().unwrap().ends_with("One more thing"));
    assert!(!read(&l.notes()[0]).contains("AGENTS.md"));
}
#[test]
fn inspect_only_new_events_in_a_resumed_log() {
    let l = Lab::new();
    l.shared();
    let log = l.log(1, SID1, "Talk", &l.web);
    let mut file = fs::OpenOptions::new().append(true).open(log).unwrap();
    writeln!(file, "{}", denial()).unwrap();
    drop(file);
    l.run(&["resume", SID1], 0);
    assert_eq!(l.activity("launches"), ["1"]);
}
#[test]
fn final_record_without_newline_is_seen() {
    let l = Lab::new();
    l.shared();
    l.limited(1, SID1);
    l.put("records-1", read(l.home.join("records-1")).trim_end());
    l.run(&["request"], 0);
    assert_eq!(l.activity("launches"), ["1", "2"]);
}
#[test]
fn old_and_transient_errors_are_ignored() {
    let l = Lab::new();
    l.shared();
    let mut old = denial();
    old["timestamp"] = json!("2020-01-01T00:00:00Z");
    let mut temporary = denial();
    temporary["payload"]["error"] =
        json!({"codex_error_info":"other","message":"usage_limit_exceeded"});
    l.emit(
        1,
        SID1,
        &[meta(SID1, &l.web), user("Question"), temporary, old],
    );
    l.run(&["request"], 0);
    assert_eq!(l.activity("launches"), ["1"]);
    assert!(l.notes().is_empty());
}
#[test]
fn background_tasks_cannot_trigger_switching() {
    for (field, value) in [
        ("thread_source", json!("system")),
        ("originator", json!("Codex Desktop")),
        ("parent_thread_id", json!(SID3)),
        ("source", json!({"subagent":"test"})),
    ] {
        let l = Lab::new();
        l.shared();
        let mut m = meta(SID1, &l.web);
        m["payload"][field] = value;
        l.emit(1, SID1, &[m, user("Question"), denial()]);
        l.run(&[], 0);
        assert_eq!(l.activity("launches"), ["1"]);
    }
}
fn copy_log(l: &Lab, entries: &[Value]) -> PathBuf {
    l.shared();
    fs::write(l.rollout(2, SID2), records(entries)).unwrap();
    l.run_pinned("1", &["resume", SID2], 0);
    l.notes().pop().unwrap()
}
#[test]
fn progress_is_not_final_and_each_snapshot_is_immutable() {
    let l = Lab::new();
    let m = meta(SID2, &l.web);
    let q = user("Check files");
    let mut msg = json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","phase":"commentary","content":"Working"}}});
    let first = copy_log(&l, &[m.clone(), q.clone(), msg.clone()]);
    let before = read(&first);
    assert!(before.contains("Ход работы") && before.contains("отсутствует"));
    msg["payload"]["item"]["phase"] = json!("final_answer");
    let mut entries = vec![m, q, msg];
    entries[2]["payload"]["item"]["content"] = json!("Finished");
    fs::write(l.rollout(2, SID2), records(&entries)).unwrap();
    l.run_pinned("1", &["resume", SID2], 0);
    let second = l.notes().into_iter().find(|p| p != &first).unwrap();
    assert_eq!(read(&first), before);
    assert!(read(&second).contains("Finished") && !read(&second).contains("отсутствует"));
}
#[test]
fn legacy_fallback_excludes_tool_content_and_context() {
    let l = Lab::new();
    let message = |role: &str, text: &str| json!({"type":"response_item","payload":{"type":"message","role":role,"content":[{"text":text}]}});
    let body = read(copy_log(
        &l,
        &[
            meta(SID2, &l.web),
            message("user", "# AGENTS.md\nexcluded"),
            message("developer", "excluded"),
            message("user", "First"),
            message("assistant", "Answer"),
            message("tool", "excluded"),
            message("user", "Second"),
        ],
    ));
    assert!(!body.contains("excluded"));
    assert!(body.find("First") < body.find("Answer") && body.find("Answer") < body.find("Second"));
}
#[test]
fn deduplicate_multiple_versions_of_a_turn() {
    let l = Lab::new();
    let note = copy_log(
        &l,
        &[
            meta(SID2, &l.web),
            json!({"type":"response_item","payload":{"type":"message","role":"user","content":"Question"}}),
            json!({"type":"event_msg","payload":{"type":"user_message","message":"Question"}}),
            user("Question"),
        ],
    );
    assert_eq!(read(note).matches("Question").count(), 1);
}
#[test]
fn linked_conversations_keep_real_requests_only() {
    let l = Lab::new();
    l.log(1, SID1, "Start", &l.web);
    let more = format!(
        "Продолжи сессию {SID1} (диалог: example, лог: example)\n\n### Новая просьба пользователя\n\nA second request"
    );
    fs::write(
        l.rollout(3, SID3),
        records(&[meta(SID3, &l.web), user(&more)]),
    )
    .unwrap();
    let body = read(copy_log(
        &l,
        &[
            meta(SID2, &l.web),
            user(&format!("Продолжи сессию {SID3}")),
            user("Another question"),
        ],
    ));
    assert!(
        body.contains("Sample request")
            && body.contains("A second request")
            && body.contains("Another question")
    );
    assert!(!body.contains("Продолжи сессию"));
}
#[test]
fn do_not_import_a_parent_from_another_project() {
    let l = Lab::new();
    l.log(3, SID3, "Other", &l.web.with_file_name("service"));
    let body = read(copy_log(
        &l,
        &[
            meta(SID2, &l.web),
            user(&format!("Continue session {SID3}")),
        ],
    ));
    assert!(!body.contains("Sample request"));
}
#[test]
fn a_continuation_cannot_inherit_a_title_from_another_project() {
    let l = Lab::new();
    l.log(1, SID1, "Private title", &l.web.with_file_name("service"));
    l.log(2, SID2, &format!("Continue session {SID1}"), &l.web);
    l.run_pinned("2", &["resume", "--all", "Private title"], 2);
    assert!(l.activity("probes").is_empty());
}
#[test]
fn invalid_or_empty_source_leaves_no_partial_note() {
    let l = Lab::new();
    l.shared();
    for rows in [
        vec![meta(SID2, &l.web)],
        vec![meta(SID2, &l.web), user("Question"), meta(SID1, &l.web)],
    ] {
        fs::write(l.rollout(2, SID2), records(&rows)).unwrap();
        l.run_pinned("1", &["resume", SID2], 2);
        assert!(l.notes().is_empty() && l.activity("launches").is_empty());
    }
}
#[test]
fn bounded_unicode_note_keeps_the_latest_request() {
    let l = Lab::new();
    let note = copy_log(
        &l,
        &[
            meta(SID2, &l.web),
            json!(null),
            json!([]),
            user(&"Ё".repeat(200000)),
            user("Most recent"),
        ],
    );
    let body = read(note);
    assert!(
        body.len() <= 180_000
            && body.contains("Most recent")
            && body.contains("Часть ранней истории")
    );
}
#[test]
fn recover_missing_attachment_privately() {
    let l = Lab::new();
    let image = json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_image","image_url":"data:image/png;base64,dGVzdA=="}]}});
    let mut item = user("See [Image #1]");
    item["payload"]["item"]["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"local_image","path":l.home.join("gone")}));
    let path = copy_log(&l, &[meta(SID2, &l.web), image, item]);
    let file = path.with_file_name(format!("image-{SID2}-1.png"));
    assert_eq!(read(&file), "test");
    assert!(read(path).contains(file.to_str().unwrap()));
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
}
#[test]
fn lookup_of_truncated_continuation_title_uses_read_only_index() {
    let l = Lab::new();
    l.log(1, SID1, "Начало", &l.web);
    l.log(2, SID2, "Продолжи сессию 11111", &l.web);
    let database = l.profile(2).join("state_5.sqlite");
    run(l.command("/usr/bin/sqlite3").arg(&database)
        .arg(format!("CREATE TABLE threads(id TEXT,first_user_message TEXT); INSERT INTO threads VALUES ('{SID2}','Продолжи сессию {SID1} (диалог)');")),0);
    let bytes = fs::read(&database).unwrap();
    l.run_pinned("2", &["resume", "Начало"], 0);
    assert_eq!(l.argv("2")[2], SID2);
    assert_eq!(fs::read(&database).unwrap(), bytes);
}

#[test]
fn last_respects_the_include_non_interactive_switch() {
    let l = Lab::new();
    let mut normal = meta(SID1, &l.web);
    normal["payload"]["source"] = json!("cli");
    let mut job = meta(SID2, &l.web);
    job["payload"]["source"] = json!("exec");
    let older = l.rollout(1, SID1);
    fs::write(&older, records(&[normal, user("Interactive chat")])).unwrap();
    fs::File::open(&older)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - Duration::from_secs(60))
        .unwrap();
    fs::write(l.rollout(1, SID2), records(&[job, user("Batch run")])).unwrap();
    l.run(&["resume", "--last"], 0);
    let plain = l.argv("1")[2].clone();
    l.run(&["resume", "--last", "--include-non-interactive"], 0);
    let all = l.argv("1")[2].clone();
    assert_eq!((plain, all), (SID1.to_owned(), SID2.to_owned()));
}

#[test]
fn image_only_list_at_end_keeps_both_paths() {
    let l = Lab::new();
    l.shared();
    l.log(1, SID1, "Photos", &l.web);
    l.run_pinned("2", &["resume", SID1, "-i", "first.png", "second.png"], 0);
    let args = l.argv("2");
    assert!(
        !args.last().unwrap().contains("second.png"),
        "second path became a user request"
    );
    assert_eq!(&args[1..5], ["-i", "first.png", "second.png", "--"]);
}

#[test]
fn control_explicit_end_of_image_list_keeps_both_paths() {
    let l = Lab::new();
    l.shared();
    l.log(1, SID1, "Photos", &l.web);
    l.run_pinned(
        "2",
        &["resume", SID1, "-i", "first.png", "second.png", "--"],
        0,
    );
    let args = l.argv("2");
    assert!(!args.last().unwrap().contains("second.png"));
    assert_eq!(&args[1..5], ["-i", "first.png", "second.png", "--"]);
}

#[test]
fn control_explicit_chat_id_wins_over_a_later_batch_run() {
    let l = Lab::new();
    l.log(1, SID1, "Interactive chat", &l.web);
    let mut job = meta(SID2, &l.web);
    job["payload"]["source"] = json!("exec");
    fs::write(l.rollout(1, SID2), records(&[job, user("Batch run")])).unwrap();
    l.run(&["resume", SID1], 0);
    assert_eq!(&l.argv("1")[2], SID1);
}

#[test]
fn exec_only_folder_requires_opt_in_or_an_explicit_lookup() {
    let l = Lab::new();
    let job = l.log(1, SID1, "Build", &l.web);
    let mut meta = meta(SID1, &l.web);
    meta["payload"]["source"] = json!("exec");
    fs::write(job, records(&[meta, user("Build")])).unwrap();
    l.run(&["resume", "--last"], 2);
    assert!(l.activity("probes").is_empty());
    for key in [SID1, "Build"] {
        l.run(&["resume", key], 0);
        assert_eq!(&l.argv("1")[1..], ["resume", SID1]);
    }
    l.run(
        &["resume", "--include-non-interactive", "--last", "follow-up"],
        0,
    );
    assert_eq!(&l.argv("1")[1..], ["resume", SID1, "follow-up"]);
}

#[test]
fn a_missing_image_path_does_not_swallow_a_picker_flag_or_separator() {
    let l = Lab::new();
    l.log(1, SID1, "Example", &l.web);
    for next in ["--last", "--", "-i"] {
        assert!(
            l.run(&["resume", SID1, "-i", next], 2)
                .contains("Missing value")
        );
    }
    assert!(l.activity("probes").is_empty() && l.activity("launches").is_empty());
}
