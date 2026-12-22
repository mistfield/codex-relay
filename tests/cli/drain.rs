//! The tool can return a session number while the command is still running.
use super::*;

fn start() -> Vec<Value> {
    vec![
        json!({"type":"response_item","payload":{"type":"custom_tool_call","name":"exec",
            "call_id":"private-call","input":"private-command"}}),
        json!({"type":"response_item","payload":{"type":"custom_tool_call_output",
        "call_id":"private-call","output":[
            {"type":"input_text","text":"Script completed\nWall time 0.25 seconds\nOutput:\n"},
            {"type":"input_text","text":"private-output"},
            {"type":"input_text","text":"{\"session_id\":83921}"}
        ]}}),
    ]
}

pub(super) fn end(id: &str, success: bool) -> Value {
    let (status, code) = if success {
        ("completed", 0)
    } else {
        ("failed", 137)
    };
    json!({"type":"event_msg","payload":{"type":"item_completed","item":{
        "type":"CommandExecution","process_id":id,"source":"unified_exec_startup",
        "id":"private-id","status":status,"exit_code":code,"aggregated_output":"private-output"
    }}})
}

fn script(cell: u32, wait: bool, finished: bool) -> [Value; 2] {
    let id = format!("private-{cell}-{wait}-{finished}");
    let call = if wait {
        json!({"type":"function_call","name":"wait","call_id":id,
            "arguments":json!({"cell_id":cell.to_string()}).to_string()})
    } else {
        json!({"type":"custom_tool_call","name":"exec","call_id":id,"input":"private-script"})
    };
    let text = if finished {
        "Script completed\nWall time 0.1 seconds\nOutput:\n".to_owned()
    } else {
        format!("Script running with cell ID {cell}\nWall time 0.1 seconds\nOutput:\n")
    };
    let kind = if wait {
        "function_call_output"
    } else {
        "custom_tool_call_output"
    };
    [
        json!({"type":"response_item","payload":call}),
        json!({"type":"response_item","payload":{"type":kind,"call_id":id,
            "output":[{"type":"input_text","text":text}]}}),
    ]
}

pub(super) fn collect_scripts(l: &Lab) {
    for cell in [10, 11] {
        for event in script(cell, true, true) {
            append(l, event);
        }
    }
}

pub(super) fn scripts(with_process: bool) -> Lab {
    let l = Lab::new();
    l.shared();
    let mut data = vec![meta(SID1, &l.web), user("Initial task")];
    data.extend(script(10, false, false));
    if with_process {
        data.extend(start());
    }
    data.extend(script(11, false, false));
    data.extend(script(11, true, false));
    data.push(denial());
    l.emit(1, SID1, &data);
    l.put("interrupt-1", "");
    l
}

pub(super) fn setup() -> Lab {
    let l = Lab::new();
    l.shared();
    let mut data = vec![meta(SID1, &l.web), user("Check the finished file")];
    data.extend(start());
    data.push(denial());
    l.emit(1, SID1, &data);
    l
}

fn waiting(l: &Lab) -> std::process::Child {
    // Keep the original fixture alive until Relay decides to stop it.
    l.put("interrupt-1", "");
    let notice = l.home.join("drain-notice");
    let mut child = l
        .cmd(&["1"])
        .env("CODEX_RELAY_DRAIN_SEC", "0.1")
        .env("CODEX_RELAY_MAX_DRAIN_SEC", "5")
        .env("CODEX_RELAY_CONFIRM_SEC", "0.75")
        .stderr(fs::File::create(&notice).unwrap())
        .spawn()
        .unwrap();
    // The shell creates the rollout before cat writes session_meta. Don't
    // append a completion until Relay has actually read the launch and limit.
    wait_for(|| {
        let log = read(&notice);
        assert!(child.try_wait().unwrap().is_none(), "{log}");
        log.contains("for running commands to finish")
    });
    child
}

#[test]
fn finished_process_and_two_uncollected_scripts_do_not_restart_the_wait_on_retry() {
    let l = scripts(true);
    let mut child = waiting(&l);
    // The command finishes between the last message and its denial. A raw
    // message and its display event must still represent just one request.
    let begin = Instant::now();
    append(
        &l,
        json!({"type":"event_msg","payload":{"type":"task_started"}}),
    );
    append(&l, user("First correction"));
    append(&l, denial());
    thread::sleep(Duration::from_millis(1250));
    assert_eq!(l.activity("launches"), ["1"]);
    append(
        &l,
        json!({"type":"event_msg","payload":{"type":"task_started"}}),
    );
    append(
        &l,
        json!({"type":"response_item","payload":{"type":"message","role":"user",
            "content":[{"type":"input_text","text":"Second correction"}]}}),
    );
    append(&l, user("Second correction"));
    append(&l, end("83921", true));
    append(&l, denial());
    assert!(child.wait().unwrap().success());
    assert!(
        begin.elapsed() < Duration::from_secs(4),
        "wait was extended"
    );
    assert_eq!(l.activity("launches"), ["1", "2"]);
    let note = read(&l.notes()[0]);
    for message in ["Initial task", "First correction", "Second correction"] {
        assert_eq!(note.matches(message).count(), 1, "{note}");
    }
    assert!(note.find("First correction") < note.find("Second correction"));
    assert!(
        note.contains("без подтверждённого завершения — 2"),
        "{note}"
    );
    assert!(note.contains("завершились успешно — 1"), "{note}");
    assert!(!note.contains("private-") && !note.contains("83921"));
    assert!(
        l.argv("2")
            .last()
            .unwrap()
            .contains("перед повторным запуском")
    );
}

#[test]
fn scripts_alone_have_a_shorter_timeout_and_keep_the_warning() {
    let l = scripts(false);
    let begin = Instant::now();
    let message = run(
        l.cmd(&["1"])
            .env("CODEX_RELAY_MAX_DRAIN_SEC", "5")
            .env("CODEX_RELAY_CONFIRM_SEC", "0.8"),
        0,
    );
    assert!(
        (0.8..4.0).contains(&begin.elapsed().as_secs_f64()),
        "{message}"
    );
    assert!(message.contains("confirmation") && message.contains("unconfirmed"));
    assert!(!message.contains("private-"));
    assert_eq!(l.activity("launches"), ["1", "2"]);
    assert_eq!(l.count(), 0);
}

pub(super) fn append(l: &Lab, event: Value) {
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(l.rollout(1, SID1))
        .unwrap();
    writeln!(f, "{event}").unwrap();
}

#[test]
fn a_yielded_process_outlives_the_idle_grace_and_only_its_own_end_releases_it() {
    let l = setup();
    let mut child = waiting(&l);
    append(&l, end("777", true));
    thread::sleep(Duration::from_millis(1250));
    assert_eq!(l.activity("launches"), ["1"]);
    assert_eq!(l.count(), 1);
    assert!(l.notes().is_empty());
    append(&l, end("83921", true));
    let start = Instant::now();
    assert!(child.wait().unwrap().success());
    let elapsed = start.elapsed();
    assert_eq!(l.activity("launches"), ["1", "2"]);
    assert!(elapsed < Duration::from_secs(2), "handoff took {elapsed:?}");
    let note = read(&l.notes()[0]);
    assert!(!note.contains("без подтверждённого завершения") && !note.contains("private-"));
    assert!(note.contains("завершились успешно — 1"), "{note}");
    assert_eq!(l.count(), 0);
}

#[test]
fn a_still_running_command_is_flagged_even_when_the_client_exits_first() {
    let l = setup();
    l.run(&["1"], 0);
    let note = read(&l.notes()[0]);
    assert!(
        note.contains("без подтверждённого завершения — 1"),
        "{note}"
    );
    assert!(note.contains("83921") && !note.contains("private-"));
    assert!(!note.contains("без записанного результата"));
    let prompt = l.argv("2").pop().unwrap();
    assert!(prompt.contains("перед повторным запуском") && !prompt.contains("private-"));
    assert_eq!(l.count(), 0);
}

#[test]
fn missing_command_end_has_a_deadline_and_a_warning() {
    let l = setup();
    l.put("interrupt-1", "");
    let start = Instant::now();
    let output = run(
        l.cmd(&["1"])
            .env("CODEX_RELAY_DRAIN_SEC", "0.05")
            .env("CODEX_RELAY_MAX_DRAIN_SEC", "0.9"),
        0,
    );
    assert!((0.9..5.).contains(&start.elapsed().as_secs_f64()));
    assert!(
        output.contains("unconfirmed") && !output.contains("private-"),
        "{output}"
    );
    assert!(read(&l.notes()[0]).contains("без подтверждённого завершения — 1"));
    assert_eq!(l.activity("launches"), ["1", "2"]);
    assert_eq!(l.count(), 0);
}

#[test]
fn a_failed_command_after_the_limit_is_visible_without_replaying_it() {
    let l = setup();
    let mut data = read(l.home.join("records-1"));
    data.push_str(&records(&[end("83921", false)]));
    l.put("records-1", data);
    l.run(&["1"], 0);
    let note = read(&l.notes()[0]);
    assert!(
        note.contains("с ошибкой — 1") && !note.contains("private-"),
        "{note}"
    );
    assert!(!note.contains("без подтверждённого завершения"));
    assert_eq!(l.activity("launches"), ["1", "2"]);
}

#[test]
fn a_resumed_log_does_not_wait_for_historical_processes() {
    let l = Lab::new();
    l.shared();
    let mut history = vec![meta(SID1, &l.web), user("Earlier job")];
    history.extend(start());
    fs::write(l.rollout(1, SID1), records(&history)).unwrap();
    l.emit(1, SID1, &[user("Today"), denial()]);
    l.put("interrupt-1", "");
    let now = Instant::now();
    run(
        l.cmd(&["resume", SID1])
            .env("CODEX_RELAY_MAX_DRAIN_SEC", "5"),
        0,
    );
    assert!(now.elapsed() < Duration::from_secs(3));
    let note = read(&l.notes()[0]);
    assert!(note.contains("83921") && note.contains("Earlier job") && note.contains("Today"));
    assert_eq!(l.count(), 0);
}

#[test]
fn a_new_turn_in_the_same_batch_supersedes_the_limit() {
    let l = setup();
    let mut rows = read(l.home.join("records-1"));
    rows += &records(&[
        json!({"type":"event_msg","payload":{"type":"task_started"}}),
        user("New turn"),
    ]);
    l.put("records-1", rows);
    l.run(&["1"], 0);
    assert_eq!(l.activity("launches"), ["1"]);
    assert!(l.notes().is_empty());
    assert_eq!(l.count(), 0);
}

#[test]
fn later_handoffs_only_learn_results_of_previously_running_commands() {
    for case in ["success", "failed", "different turn"] {
        let l = setup();
        l.run(&["1"], 0);
        let prompt = l.argv("2").pop().unwrap();
        assert!(prompt.contains("перед повторным запуском"));
        fs::write(
            l.rollout(2, SID2),
            records(&[meta(SID2, &l.web), user(&prompt), user("Child")]),
        )
        .unwrap();
        append(&l, end("777", false));
        append(
            &l,
            json!({"type":"event_msg","payload":{"type":"agent_message","message":"Not part of the handoff"}}),
        );
        if case == "different turn" {
            append(&l, user("Parent reopened"));
        }
        append(&l, end("83921", case != "failed"));
        append(&l, user("Another request"));
        l.run(&["3", "resume", SID2], 0);
        let note = l
            .notes()
            .into_iter()
            .map(read)
            .find(|s| s.contains("Child"))
            .unwrap();
        assert!(note.contains("Check the finished file"));
        assert!(!note.contains("private-") && !note.contains("Parent reopened"));
        assert!(!note.contains("Another request") && !note.contains("Not part"));
        assert_eq!(note.contains("83921"), case == "different turn");
        assert_eq!(
            note.contains("успешно — 1, с ошибкой — 0"),
            case == "success"
        );
        assert_eq!(
            note.contains("успешно — 0, с ошибкой — 1"),
            case == "failed"
        );
        let prompt = l.argv("3").pop().unwrap();
        assert_eq!(
            prompt.contains("перед повторным запуском"),
            case != "success"
        );
    }
}
