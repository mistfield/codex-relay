use super::*;

fn context(model: &str, effort: &str) -> Value {
    json!({"type":"turn_context","payload":{"turn_id":"t1","model":model,"effort":effort}})
}

fn conversation(l: &Lab, sid: &str, effort: &str) -> PathBuf {
    let path = l.log(1, sid, "chat", &l.web);
    fs::write(
        &path,
        records(&[
            meta(sid, &l.web),
            user("hello"),
            context("gpt-6.3-astra", effort),
        ]),
    )
    .unwrap();
    path
}

#[test]
fn latest_in_chat_selection_replaces_stale_launch_flags() {
    let l = Lab::new();
    l.shared();
    l.emit(
        1,
        SID1,
        &[
            meta(SID1, &l.web),
            user("first"),
            context("gpt-old", "persistent"),
            user("again"),
            context("gpt-6.3-astra", "low"),
            denial(),
        ],
    );
    l.run(
        &[
            "1",
            "web",
            "--model=gpt-old",
            "-c",
            "model_reasoning_effort=persistent",
            "--search",
            "--config=features.test=true",
            "--",
            "first",
        ],
        0,
    );
    let args = l.argv("2");
    assert_eq!(
        &args[1..args.len() - 1],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="low""#,
            "--search",
            "--config=features.test=true"
        ]
    );
    assert!(!args.last().unwrap().contains("model_reasoning_effort"));
    assert!(!read(l.notes().pop().unwrap()).contains("gpt-6.3-astra"));
}

#[test]
fn native_and_new_chat_restore_only_the_requested_conversation() {
    let l = Lab::new();
    l.shared();
    l.put(
        ".codex/config.toml",
        "model_reasoning_effort = \"persistent\"\n",
    );
    let old = read(l.profile(1).join("config.toml"));
    conversation(&l, SID1, "low");
    conversation(&l, SID2, "persistent");
    l.run(&["resume", SID1], 0);
    assert_eq!(
        &l.argv("1")[1..],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="low""#,
            "resume",
            SID1
        ]
    );
    l.run(&["2", "resume", SID2], 0);
    assert_eq!(
        &l.argv("2")[1..5],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="persistent""#
        ]
    );
    l.run(&["3", "resume", SID1, "-i", "input.png", "--", "text"], 0);
    let args = l.argv("3");
    assert_eq!(
        &args[1..8],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="low""#,
            "-i",
            "input.png",
            "--"
        ]
    );
    assert!(args.last().unwrap().ends_with("text"));
    assert_eq!(old, read(l.profile(1).join("config.toml")));
    l.run(&["1", "web"], 0);
    assert_eq!(l.argv("1").len(), 1);
}

#[test]
fn explicit_overrides_apply_per_field_and_profiles_are_respected() {
    let l = Lab::new();
    l.shared();
    conversation(&l, SID1, "low");
    l.run(
        &[
            "2",
            "resume",
            SID1,
            "--model=custom",
            "-c",
            "model_reasoning_effort=high",
        ],
        0,
    );
    let args = l.argv("2");
    assert_eq!(
        &args[1..args.len() - 1],
        ["--model=custom", "-c", "model_reasoning_effort=high"]
    );
    l.run(&["resume", SID1, "--config=model_reasoning_effort=high"], 0);
    assert_eq!(
        &l.argv("1")[1..],
        [
            "-m",
            "gpt-6.3-astra",
            "resume",
            SID1,
            "--config=model_reasoning_effort=high"
        ]
    );
    l.run(&["resume", SID1, "-cmodel=custom"], 0);
    assert_eq!(
        &l.argv("1")[1..],
        [
            "-c",
            r#"model_reasoning_effort="low""#,
            "resume",
            SID1,
            "-c",
            "model=custom"
        ]
    );
    for flag in ["--profile=local", "--ignore-user-config", "--oss"] {
        l.run(&["resume", SID1, flag], 0);
        assert_eq!(&l.argv("1")[1..], ["resume", SID1, flag]);
    }
}

#[test]
fn current_selection_survives_long_tool_output_and_ignores_untrusted_text() {
    let l = Lab::new();
    let path = conversation(&l, SID1, "low");
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    write!(file,"{}",records(&[
        user(&context("other","high").to_string()),
        json!({"type":"response_item","payload":{"type":"function_call_output","output":"x".repeat(555555)}}),
        context("--other","high"),
        json!({"type":"event_msg","payload":{"type":"turn_context","model":"other","effort":"high"}}),
    ])).unwrap();
    write!(file, "{{\"type\":\"turn_context\",").unwrap();
    l.run(&["resume", SID1], 0);
    assert_eq!(
        &l.argv("1")[1..5],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="low""#
        ]
    );
}

#[test]
fn local_next_effort_expires_when_a_new_turn_is_recorded() {
    let l = Lab::new();
    let path = conversation(&l, SID1, "persistent");
    fs::create_dir(l.home.join(".config/codex-relay/next")).unwrap();
    l.put(
        &format!(".config/codex-relay/next/{SID1}.json"),
        r#"{"turn_id":"t1","effort":"low"}"#,
    );
    l.run(&["resume", SID1], 0);
    assert_eq!(l.argv("1")[4], r#"model_reasoning_effort="low""#);
    let mut row = context("gpt-6.3-astra", "medium");
    row["payload"]["turn_id"] = json!("t2");
    writeln!(
        fs::OpenOptions::new().append(true).open(path).unwrap(),
        "{row}"
    )
    .unwrap();
    l.run(&["resume", SID1], 0);
    assert_eq!(l.argv("1")[4], r#"model_reasoning_effort="medium""#);
}

#[test]
fn another_turn_after_resume_wins_over_the_saved_selection() {
    let l = Lab::new();
    l.shared();
    conversation(&l, SID1, "persistent");
    l.emit(
        1,
        SID1,
        &[user("changed"), context("gpt-6.3-astra", "low"), denial()],
    );
    l.run(
        &[
            "resume",
            SID1,
            "-mold",
            "--config=model_reasoning_effort=high",
            "-c",
            "other=value",
        ],
        0,
    );
    let args = l.argv("2");
    assert_eq!(
        &args[1..args.len() - 1],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="low""#,
            "-c",
            "other=value"
        ]
    );
}

#[test]
fn partial_settings_are_never_merged_with_an_older_model() {
    let l = Lab::new();
    let path = conversation(&l, SID1, "persistent");
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(
        file,
        "{}",
        json!({"type":"turn_context","payload":{"model":"new.model","effort":"high\nother=true"}})
    )
    .unwrap();
    l.run(&["resume", SID1], 0);
    assert_eq!(&l.argv("1")[1..], ["-m", "new.model", "resume", SID1]);
    writeln!(file,"{}",json!({"type":"turn_context","payload":{"collaboration_mode":{"settings":{"model":"gpt-6.3-astra","reasoning_effort":"low"}}}})).unwrap();
    l.run(&["resume", SID1], 0);
    assert_eq!(
        &l.argv("1")[1..5],
        [
            "-m",
            "gpt-6.3-astra",
            "-c",
            r#"model_reasoning_effort="low""#
        ]
    );
}

#[test]
fn explicit_local_provider_keeps_its_original_flags() {
    let l = Lab::new();
    l.shared();
    l.emit(
        1,
        SID1,
        &[
            meta(SID1, &l.web),
            user("test"),
            context("other", "high"),
            denial(),
        ],
    );
    l.run(
        &[
            "1",
            "web",
            "--oss",
            "--model=local",
            "--local-provider=ollama",
        ],
        0,
    );
    let args = l.argv("2");
    assert_eq!(
        &args[1..args.len() - 1],
        ["--oss", "--model=local", "--local-provider=ollama"]
    );
}
