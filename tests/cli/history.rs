//! Exercise both the launcher's limit watcher and the history read by its next client.
use super::*;

fn raw(role: &str, text: &str) -> Value {
    json!({"type":"response_item","payload":{"type":"message","role":role,"content":[{"type":"input_text","text":text}]}})
}
fn agent(phase: &str, text: &str) -> Value {
    json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"AgentMessage","phase":phase,"content":text}}})
}
fn snapshot(l: &Lab, inputs: &[Value]) -> PathBuf {
    l.shared();
    let path = l.rollout(2, SID2);
    fs::write(path, records(&[meta(SID2, &l.web)]) + &records(inputs)).unwrap();
    l.run_pinned("1", &["resume", SID2], 0);
    l.notes().pop().unwrap()
}

#[test]
fn interruption_preserves_each_encoding_of_the_last_correction_once() {
    let edit = "Стоп. Только проверить.\nСначала отчёт.";
    for inputs in [
        vec![raw("user", edit)],
        vec![json!({"type":"event_msg","payload":{"type":"user_message","message":edit}})],
        vec![raw("user", edit), user(edit)],
        vec![raw(
            "user",
            "<codex_internal_context source=\"daemon_recovery\">hidden</codex_internal_context>",
        )],
    ] {
        let l = Lab::new();
        l.shared();
        l.log(1, SID1, "Test", &l.web);
        let mut stream = vec![agent("final_answer", "Earlier answer")];
        stream.extend(inputs);
        stream.push(denial());
        l.emit(1, SID1, &stream);
        l.run(&["resume", SID1, edit], 0);
        let prompt = l.argv("2").pop().unwrap();
        let note = read(&l.notes()[0]);
        assert_eq!((note.clone() + &prompt).matches(edit).count(), 1);
        assert!(!note.contains("hidden"));
        assert!(prompt.contains("лимит"));
    }
}

#[test]
fn duplicates_are_merged_per_message_without_swallowing_repeats() {
    let l = Lab::new();
    let body = read(snapshot(
        &l,
        &[
            raw("user", "Again"),
            user("Again"),
            agent("commentary", "Checking"),
            raw("user", "Again"),
            user("Again"),
            user("Again"),
            raw("assistant", "Latest answer"),
            raw(
                "user",
                "<codex_internal_context>ignored</codex_internal_context>",
            ),
        ],
    ));
    assert_eq!(body.matches("Again").count(), 3);
    assert_eq!(body.matches("Latest answer").count(), 1);
    assert!(!body.contains("отсутствует") && !body.contains("ignored"));
}

#[test]
fn repeated_handoff_keeps_the_new_request_without_the_wrapper() {
    let l = Lab::new();
    l.shared();
    l.log(1, SID1, "Start", &l.web);
    let extra = "Second request\nwith details";
    l.run_pinned("2", &["resume", SID1, extra], 0);
    let instruction = l.argv("2").pop().unwrap();
    assert!(instruction.starts_with(&format!("Продолжи сессию {SID1}")));
    assert!(instruction.contains("полностью") && instruction.contains("файл"));
    assert!(!instruction.contains("лимит") && instruction.ends_with(extra));
    fs::write(
        l.rollout(2, SID2),
        records(&[
            meta(SID2, &l.web),
            user(&instruction),
            agent("commentary", "In progress"),
        ]),
    )
    .unwrap();
    l.run_pinned("3", &["resume", SID2], 0);
    let new = l
        .notes()
        .into_iter()
        .find(|p| read(p).contains("In progress"))
        .unwrap();
    let body = read(new);
    assert_eq!(body.matches("Sample request").count(), 1);
    assert_eq!(body.matches(extra).count(), 1);
    assert!(!body.contains("Продолжи сессию") && !body.contains("Новая просьба пользователя"));
}

#[test]
fn empty_intermediate_chat_does_not_break_the_chain() {
    let l = Lab::new();
    l.shared();
    l.log(1, SID1, "Start", &l.web);
    l.emit(1, SID1, &[denial()]);
    l.emit(2, SID2, &[meta(SID2, &l.web), denial()]);
    l.run(&["resume", SID1, "Pending correction"], 0);
    assert_eq!(l.activity("launches"), ["1", "2", "3"]);
    assert!(l.argv("3").last().unwrap().ends_with("Pending correction"));
    for note in l.notes() {
        assert!(read(note).contains("Sample request"));
    }
}

#[test]
fn preserve_long_history_in_bounded_private_parts() {
    let l = Lab::new();
    let huge = "а👋".repeat(73000);
    let path = snapshot(
        &l,
        &[
            user("First constraint"),
            agent("final_answer", "Done"),
            user("Middle constraint"),
            agent("commentary", "Earlier progress"),
            user("Most recent correction"),
            agent("commentary", &huge),
            agent("commentary", &"z".repeat(98000)),
        ],
    );
    let note = read(&path);
    assert!(note.len() <= 180_000);
    for marker in [
        "First constraint",
        "Middle constraint",
        "Most recent correction",
        "отсутствует",
        "part-0001.md",
    ] {
        assert!(note.contains(marker), "{marker}");
    }
    let mut parts = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|x| x.path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("part-")
        })
        .collect::<Vec<_>>();
    parts.sort();
    assert!(parts.len() > 20);
    let mut full = String::new();
    for (index, p) in parts.iter().enumerate() {
        assert_eq!(
            p.file_name().unwrap().to_str().unwrap(),
            format!("part-{:04}.md", index + 1)
        );
        let m = p.metadata().unwrap();
        assert!(m.len() <= 12_000 && m.permissions().mode() & 0o777 == 0o600);
        full.push_str(&read(p));
    }
    for marker in [
        "First constraint",
        "Middle constraint",
        "Most recent correction",
        "Earlier progress",
        &huge,
    ] {
        assert_eq!(full.matches(marker).count(), 1);
    }
    let prompt = l.argv("1").pop().unwrap();
    assert!(prompt.contains(&format!("part-{:04}.md", parts.len())));
    assert!(!prompt.contains("First constraint") && !prompt.contains("Most recent correction"));
}

#[test]
fn chains_longer_than_fifteen_keep_the_original_request() {
    let l = Lab::new();
    let mut parent = SID1.to_owned();
    l.log(1, SID1, "Initial", &l.web);
    for i in 1..=18 {
        let id = format!("eeeeeeee-eeee-eeee-eeee-{i:012}");
        fs::write(
            l.rollout(1, &id),
            records(&[
                meta(&id, &l.web),
                user(&format!("Продолжи сессию {parent}")),
                user(&format!("Correction {i:02}")),
            ]),
        )
        .unwrap();
        parent = id;
    }
    let body = read(snapshot(
        &l,
        &[
            user(&format!("Продолжи сессию {parent}")),
            user("Last change"),
        ],
    ));
    assert!(body.contains("Sample request") && body.contains("Last change"));
    assert_eq!(body.matches("Correction ").count(), 18);
    assert!(!body.contains("Продолжи сессию"));
}

#[test]
fn embedded_images_supersede_temporary_files_and_stay_with_their_messages() {
    let l = Lab::new();
    let tmp = l.home.join("clip.png");
    fs::write(&tmp, "changed").unwrap();
    let image = |text: &str, data: &str| {
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":[
            {"type":"input_text","text":format!("<image name=[Image #1] path=\"{}\">",tmp.display())},
            {"type":"input_image","image_url":format!("data:image/png;base64,{data}")},
            {"type":"input_text","text":"</image>"},{"type":"input_text","text":text}
        ]}})
    };
    let mut second = user("[Image #1] second");
    second["payload"]["item"]["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"local_image","path":tmp}));
    let note = snapshot(
        &l,
        &[
            image("[Image #1] first", "b25l"),
            image("[Image #1] second", "dHdv"),
            second,
        ],
    );
    fs::remove_file(tmp).unwrap();
    let body = read(&note);
    assert_eq!(body.matches("### Пользователь").count(), 2);
    assert!(!body.contains("clip.png") && !body.contains("base64"));
    for (i, expected) in [(1, "one"), (2, "two")] {
        let path = note.with_file_name(format!("image-{SID2}-{i}.png"));
        assert!(body.contains(path.to_str().unwrap()));
        assert_eq!(read(&path), expected);
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[test]
fn initial_prompt_and_image_flags_survive_until_recorded_once() {
    for recorded in [false, true] {
        let l = Lab::new();
        l.shared();
        let request = "Look at this screenshot";
        let mut stream = vec![meta(SID1, &l.web)];
        if recorded {
            let mut item = raw("user", request);
            item["payload"]["content"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "type":"input_image","image_url":"data:image/png;base64,dGVzdA=="
                }));
            stream.push(item);
        }
        stream.push(denial());
        l.emit(1, SID1, &stream);
        l.run(&["-i", "picture.png", "--search", request], 0);
        let next = l.argv("2");
        assert_eq!(next.iter().any(|s| s == "picture.png"), !recorded);
        assert!(next.iter().any(|s| s == "--search"));
        let note = read(&l.notes()[0]);
        assert_eq!(note.contains("[Image #1:"), recorded);
        assert_eq!((note + next.last().unwrap()).matches(request).count(), 1);
    }
}

#[test]
fn multiple_images_survive_an_early_limit_without_becoming_prompt_text() {
    let l = Lab::new();
    l.shared();
    l.emit(1, SID1, &[meta(SID1, &l.web), denial()]);
    l.run(&["-i", "a.png", "b.png", "--", "Compare both"], 0);
    let next = l.argv("2");
    assert_eq!(&next[1..5], ["-i", "a.png", "b.png", "--"]);
    assert!(next.last().unwrap().ends_with("Compare both"));
}

#[test]
fn an_unrecorded_image_does_not_require_a_text_prompt() {
    let l = Lab::new();
    l.shared();
    l.emit(1, SID1, &[meta(SID1, &l.web), denial()]);
    l.run(&["-i", "picture.png"], 0);
    let next = l.argv("2");
    assert_eq!(&next[1..4], ["-i", "picture.png", "--"]);
    assert!(next.last().unwrap().contains(SID1));
}

#[test]
fn a_recorded_image_only_message_survives_without_the_raw_event() {
    let l = Lab::new();
    let mut msg = user("");
    msg["payload"]["item"]["content"] = json!([
        {"type":"image","url":"data:image/png;base64,dGVzdA=="}
    ]);
    let path = snapshot(&l, &[msg]);
    assert!(read(&path).contains("[Image #1: "));
    assert_eq!(
        read(path.with_file_name(format!("image-{SID2}-1.png"))),
        "test"
    );
}

#[test]
fn mixed_local_and_embedded_attachments_keep_their_positions() {
    let l = Lab::new();
    let local = l.home.join("first.png");
    let png = b"\x89PNG\r\n\x1a\nfirst";
    fs::write(&local, png).unwrap();
    let mut msg = user("");
    msg["payload"]["item"]["content"] = json!([
        {"type":"local_image","path":local},
        {"type":"image","url":"data:image/png;base64,c2Vjb25k"},
        {"type":"text","text":"Compare [Image #1] and [Image #2]"}
    ]);
    let path = snapshot(&l, &[msg]);
    assert_eq!(
        fs::read(path.with_file_name(format!("image-{SID2}-1.png"))).unwrap(),
        png
    );
    assert_eq!(
        read(path.with_file_name(format!("image-{SID2}-2.png"))),
        "second"
    );
}

#[test]
fn attached_continuation_keeps_the_parent_and_a_private_image() {
    let l = Lab::new();
    l.shared();
    l.log(1, SID1, "Start", &l.web);
    l.run_pinned(
        "2",
        &["resume", SID1, "-i", "example.png", "--", "Compare it"],
        0,
    );
    // Codex treats every argument after -i as another path until a flag or --.
    assert_eq!(&l.argv("2")[1..4], ["-i", "example.png", "--"]);
    let mut msg = raw("user", l.argv("2").last().unwrap());
    msg["payload"]["content"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "type":"input_image","image_url":"data:image/png;base64,dGVzdA=="
        }));
    fs::write(l.rollout(2, SID2), records(&[meta(SID2, &l.web), msg])).unwrap();
    l.run_pinned("3", &["resume", SID2], 0);
    let note = l
        .notes()
        .into_iter()
        .find(|p| read(p).contains("Compare it"))
        .unwrap();
    let body = read(&note);
    assert!(body.contains("Sample request") && !body.contains("Продолжи сессию"));
    assert_eq!(body.matches("Compare it").count(), 1);
    assert_eq!(
        read(note.with_file_name(format!("image-{SID2}-1.png"))),
        "test"
    );
}

#[test]
fn nested_forks_only_import_the_frozen_prefix_of_each_parent() {
    let l = Lab::new();
    let fork = |id: &str, parent: &str, end: usize| {
        let mut m = meta(id, &l.web);
        m["payload"]["forked_from_id"] = json!(parent);
        m["payload"]["history_base"] = json!({"thread_id":parent,"end_byte_offset":end});
        m
    };
    let root = records(&[meta(SID1, &l.web), user("Original task")]);
    let branch = records(&[fork(SID3, SID1, root.len()), user("Branch task")]);
    fs::write(
        l.rollout(1, SID1),
        root + &records(&[user("Unrelated later change")]),
    )
    .unwrap();
    let child = fork(SID2, SID3, branch.len());
    fs::write(
        l.rollout(3, SID3),
        branch + &records(&[user("Another later edit")]),
    )
    .unwrap();
    l.shared();
    fs::write(
        l.rollout(2, SID2),
        records(&[child, user("Current change")]),
    )
    .unwrap();
    l.run_pinned("1", &["resume", SID2], 0);
    let body = read(&l.notes()[0]);
    assert!(
        body.contains("Original task")
            && body.contains("Branch task")
            && body.contains("Current change")
    );
    assert!(!body.contains("later"));
}

#[test]
fn invalid_fork_boundaries_cannot_import_the_whole_parent() {
    let l = Lab::new();
    l.shared();
    l.log(1, SID1, "Start", &l.web);
    for offset in [json!(12), json!(900_000), Value::Null] {
        let mut child = meta(SID2, &l.web);
        child["payload"]["forked_from_id"] = json!(SID1);
        child["payload"]["history_base"] = json!({"thread_id":SID1,"end_byte_offset":offset});
        fs::write(l.rollout(2, SID2), records(&[child, user("Current task")])).unwrap();
        l.run_pinned("1", &["resume", SID2], 2);
        assert!(l.notes().is_empty() && l.activity("launches").is_empty());
    }
}

#[test]
fn a_saved_parent_counts_towards_the_history_budget_but_tool_payloads_do_not() {
    let l = Lab::new();
    l.shared();
    let parent = l.log(1, SID1, "Initial", &l.web);
    fs::write(
        &parent,
        records(&[meta(SID1, &l.web), user(&"x".repeat(180_000))]),
    )
    .unwrap();
    l.run_pinned("2", &["resume", SID1], 0);
    let prompt = l.argv("2").pop().unwrap();
    assert!(prompt.contains("part-0016.md"));
    fs::remove_file(parent).unwrap();
    let child = l.rollout(2, SID2);
    fs::write(
        &child,
        records(&[meta(SID2, &l.web), user(&prompt), user("Correction")]),
    )
    .unwrap();
    l.status(["five", "five", "ok"]);
    l.remaining(3, 4, 22, 0);
    let out = l.run(&["resume", SID2], 1);
    assert!(out.contains("Auto-switch needs >5%"));
    assert_eq!(l.notes().len(), 1);

    let output = json!({"type":"response_item","payload":{"type":"function_call_output","output":"q".repeat(250_000)}});
    fs::write(
        child,
        records(&[meta(SID2, &l.web), user("Short question"), output]),
    )
    .unwrap();
    l.run(&["resume", SID2], 0);
    assert!(
        l.argv("3")
            .last()
            .unwrap()
            .contains("файл диалога полностью")
    );
    assert_eq!(l.activity("launches"), ["2", "3"]);
}

#[test]
fn missing_parent_uses_only_a_matching_private_snapshot() {
    for variant in [
        "matching",
        "wrong id",
        "wrong project",
        "linked folder",
        "linked file",
        "outside",
    ] {
        let l = Lab::new();
        l.shared();
        let path = l.log(1, SID1, "Start", &l.web);
        l.run_pinned("2", &["resume", SID1], 0);
        let mut prompt = l.argv("2").pop().unwrap();
        let prev = l.notes().pop().unwrap();
        let mut old = prev.clone();
        fs::remove_file(path).unwrap();
        let file = l.home.join("unrelated.md");
        match variant {
            "wrong id" => fs::write(&prev, read(&prev).replace(SID1, SID3)).unwrap(),
            "wrong project" => fs::write(
                &prev,
                read(&prev).replace(l.web.to_str().unwrap(), "/other"),
            )
            .unwrap(),
            "linked folder" => {
                let dir = prev.parent().unwrap();
                let outside = l.home.join("outside");
                fs::rename(dir, &outside).unwrap();
                symlink(outside, dir).unwrap();
            }
            "linked file" => {
                fs::rename(&prev, &file).unwrap();
                symlink(file, &prev).unwrap();
            }
            "outside" => {
                let other = l.home.join("conversation-test");
                fs::create_dir(&other).unwrap();
                old = other.join("conversation.md");
                fs::rename(&prev, &old).unwrap();
                prompt = prompt.replace(prev.to_str().unwrap(), old.to_str().unwrap());
            }
            _ => {}
        }
        fs::write(
            l.rollout(2, SID2),
            records(&[meta(SID2, &l.web), user(&prompt), user("New detail")]),
        )
        .unwrap();
        l.run_pinned("3", &["resume", SID2], 0);
        let new = l.notes().into_iter().find(|p| *p != prev).unwrap();
        let note = read(new);
        assert!(note.contains("New detail") && !note.contains("Продолжи сессию"));
        assert_eq!(
            note.contains(old.to_str().unwrap()),
            variant == "matching",
            "{variant}"
        );
        assert_eq!(
            note.contains("История неполная"),
            variant != "matching",
            "{variant}"
        );
    }
}

#[test]
fn cycle_is_reported_and_each_chat_appears_once() {
    let l = Lab::new();
    fs::write(
        l.rollout(1, SID1),
        records(&[
            meta(SID1, &l.web),
            user(&format!("Continue session {SID2}")),
            user("Unique A"),
        ]),
    )
    .unwrap();
    let note = read(snapshot(
        &l,
        &[user(&format!("Continue session {SID1}")), user("Unique B")],
    ));
    assert!(note.contains("цикл"));
    assert_eq!(note.matches("Unique A").count(), 1);
    assert_eq!(note.matches("Unique B").count(), 1);
}

#[test]
fn interrupted_tools_and_bad_records_are_flagged_without_copying_content() {
    let l = Lab::new();
    l.shared();
    let tool = |kind: &str, id: &str| {
        json!({"type":"response_item","payload":{
            "type":kind,"call_id":id,"arguments":"omit-args","output":"omit-output"
        }})
    };
    let rows = [
        meta(SID2, &l.web),
        user("Check status"),
        tool("function_call", "omit-complete"),
        tool("function_call_output", "omit-complete"),
        tool("custom_tool_call", "omit-open"),
        agent("commentary", "Checking"),
    ];
    fs::write(
        l.rollout(2, SID2),
        records(&rows) + "{\"broken\":\"omit-truncated\"",
    )
    .unwrap();
    l.run_pinned("1", &["resume", SID2], 0);
    let note = read(&l.notes()[0]);
    assert!(
        note.contains("записей журнала — 1") && note.contains("без записанного результата — 1")
    );
    assert!(note.contains("Checking") && note.contains("отсутствует") && !note.contains("omit-"));
}

#[test]
fn local_images_are_saved_privately_or_marked_unavailable() {
    let l = Lab::new();
    let original = l.home.join("local.png");
    let link = l.home.join("linked.png");
    let non_image = l.home.join("text.png");
    let png = b"\x89PNG\r\n\x1a\nimage";
    fs::write(&original, png).unwrap();
    symlink(&original, &link).unwrap();
    fs::write(&non_image, "secret text").unwrap();
    let mut msg = user("Check [Image #1] [Image #2] [Image #3] [Image #4]");
    for path in [&original, &link, &non_image, &l.home.join("gone.png")] {
        msg["payload"]["item"]["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"local_image","path":path}));
    }
    let path = snapshot(&l, &[msg]);
    fs::remove_file(&original).unwrap();
    let note = read(&path);
    assert_eq!(note.matches("вложение недоступно").count(), 3);
    assert!(!note.contains("local.png") && !note.contains("secret text"));
    let copy = path.with_file_name(format!("image-{SID2}-1.png"));
    assert_eq!(fs::read(&copy).unwrap(), png);
    assert!(note.contains(copy.to_str().unwrap()));
    let index = path.with_file_name("sources-v1.json");
    assert_eq!(
        index.metadata().unwrap().permissions().mode() & 0o777,
        0o600
    );
    let saved: Value = serde_json::from_str(&read(index)).unwrap();
    assert_eq!(saved.as_array().unwrap().len(), 1);
    let source = &saved[0];
    assert_eq!(source["id"], SID2);
    assert_eq!(source["end"], l.rollout(2, SID2).metadata().unwrap().len());
    assert!(source["revision"].is_u64());
    assert_eq!(source.as_object().unwrap().len(), 3);
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 3);
}

#[test]
fn oversized_first_and_last_user_messages_keep_both_ends() {
    let l = Lab::new();
    let text = "😀あе".repeat(25000);
    let first = format!("First-start{text}First-end");
    let last = format!("Last-start{text}Last-end");
    let path = snapshot(
        &l,
        &[user(&first), agent("final_answer", "Ok"), user(&last)],
    );
    let note = read(&path);
    assert!(note.len() <= 180_000);
    for token in ["First-start", "First-end", "Last-start", "Last-end"] {
        assert!(note.contains(token));
    }
    let mut parts = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .flatten()
        .map(|x| x.path())
        .filter(|p| *p != path)
        .collect::<Vec<_>>();
    parts.sort();
    let full: String = parts.iter().map(read).collect();
    assert!(full.contains(&first) && full.contains(&last));
}

#[test]
fn explicit_instructions_after_a_manual_session_link_are_not_stripped() {
    let l = Lab::new();
    l.log(1, SID1, "Start", &l.web);
    let custom =
        format!("Продолжи сессию {SID1}\n\nПеред продолжением прочитай задание. Только обсуди.");
    let note = read(snapshot(&l, &[user(&custom)]));
    assert!(note.contains("Sample request") && note.contains(&custom));
}

#[test]
fn legacy_image_only_followup_is_not_lost() {
    let l = Lab::new();
    let msg = json!({"type":"event_msg","payload":{"type":"user_message","message":"","images":["data:image/png;base64,dGVzdA=="]}});
    let path = snapshot(&l, &[user("Earlier"), agent("final_answer", "Ok"), msg]);
    let body = read(&path);
    assert_eq!(body.matches("### Пользователь").count(), 2);
    assert!(body.contains("отсутствует") && body.contains("[Image #1: "));
    assert_eq!(
        read(path.with_file_name(format!("image-{SID2}-1.png"))),
        "test"
    );
}
