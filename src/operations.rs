//! Command lifetimes in one rollout. A tool result may only acknowledge a
//! background launch. The same parser drives live waiting and saved history.
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WaitFor {
    Commands,
    Confirmation,
}

#[derive(Default)]
pub struct Operations {
    calls: HashMap<String, Tool>,
    processes: HashSet<u32>,
    commands: HashMap<String, Option<u32>>,
    cells: HashSet<u32>,
    // A short process can finish before the enclosing tool returns its ID.
    finished: HashSet<u32>,
    after_limit: bool,
    succeeded: usize,
    failed: usize,
    unknown: usize,
}

#[derive(Default)]
pub struct Summary {
    pub unanswered: usize,
    pub pending: usize,
    pub ids: Vec<u32>,
    pub succeeded: usize,
    pub failed: usize,
    pub unknown: usize,
}

#[derive(Clone, Copy)]
enum Tool {
    Exec,
    Wait(Option<u32>),
    Shell,
    Stdin(Option<u32>),
    Other,
}

fn number(value: &Value) -> Option<u32> {
    match value {
        Value::String(s) => s.parse().ok(),
        _ => value.as_u64()?.try_into().ok(),
    }
}

fn argument(p: &Value, key: &str) -> Option<u32> {
    let args = &p["arguments"];
    if let Some(text) = args.as_str() {
        let obj: Value = serde_json::from_str(text).ok()?;
        number(&obj[key])
    } else {
        number(&args[key])
    }
}

impl Tool {
    fn of(p: &Value) -> Self {
        match p["name"].as_str() {
            Some("exec") => Self::Exec,
            Some("wait") => Self::Wait(argument(p, "cell_id")),
            Some("exec_command" | "shell_command" | "shell") => Self::Shell,
            Some("write_stdin") => Self::Stdin(argument(p, "session_id")),
            _ => Self::Other,
        }
    }
}

// Code mode returns the exec result as JSON, often in its own input_text
// block. Never search the embedded stdout, a log excerpt or a user message.
fn session(obj: &Value) -> Option<u32> {
    let fields = obj.as_object()?;
    if !obj["exit_code"].is_null() {
        return None;
    }
    if fields.len() == 1 {
        return number(&obj["session_id"]).or_else(|| number(&obj["session"]));
    }
    if obj["chunk_id"].is_string()
        || obj["wall_time_seconds"].is_number()
        || fields
            .keys()
            .all(|s| matches!(s.as_str(), "session_id" | "output" | "exit_code"))
    {
        return number(&obj["session_id"]);
    }
    None
}

fn session_text(text: &str) -> Option<u32> {
    let mut text = text.trim();
    // The CLI can collapse several output blocks into a truncated one.
    if text.starts_with("Warning: truncated output (original token count:") {
        text = text.lines().next_back()?.trim();
    }
    if !text.starts_with('{') || !text.ends_with('}') || !text.contains("\"session") {
        return None;
    }
    session(&serde_json::from_str::<Value>(text).ok()?)
}

fn running(item: &Value) -> bool {
    matches!(
        item["status"].as_str(),
        Some("in_progress" | "inProgress" | "running")
    )
}

pub fn limit(record: &Value) -> bool {
    let p = &record["payload"];
    record["type"] == "event_msg"
        && p["type"] == "task_complete"
        && p["error"]["codex_error_info"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("usage_limit_exceeded"))
}

// A rejected retry also has a task_started and a user message. Retain the
// original limit through those events, including any results logged between
// the message and its rejection. A new job or a different outcome ends it.
pub fn resumed(record: &Value) -> bool {
    let p = &record["payload"];
    match (record["type"].as_str(), p["type"].as_str()) {
        (Some("event_msg"), Some("task_complete")) => !limit(record),
        (Some("event_msg"), Some("turn_aborted" | "exec_command_begin")) => true,
        (Some("event_msg"), Some("item_started")) => p["item"]["type"] == "CommandExecution",
        (Some("response_item"), Some("custom_tool_call" | "function_call")) => {
            !matches!(p["name"].as_str(), Some("wait" | "write_stdin"))
        }
        _ => false,
    }
}

impl Operations {
    pub fn observe(&mut self, record: &Value) {
        if self.after_limit && resumed(record) {
            self.after_limit = false;
        }
        let p = &record["payload"];
        if record["type"] == "response_item" {
            if let Some(id) = p["call_id"].as_str() {
                match p["type"].as_str() {
                    Some("custom_tool_call" | "function_call") => {
                        self.calls.insert(id.to_owned(), Tool::of(p));
                    }
                    Some("custom_tool_call_output" | "function_call_output") => {
                        if let Some(tool) = self.calls.remove(id) {
                            self.output(tool, &p["output"]);
                        }
                        if self.calls.is_empty() && self.cells.is_empty() {
                            self.finished.clear();
                        }
                    }
                    _ => {}
                }
            }
            return;
        }
        if record["type"] != "event_msg" {
            return;
        }
        match p["type"].as_str() {
            Some("task_complete") if limit(record) => self.after_limit = true,
            Some("item_started" | "item_completed") if p["item"]["type"] == "CommandExecution" => {
                self.command(&p["item"], p["type"] == "item_started");
            }
            Some("exec_command_begin" | "exec_command_end") => {
                self.command(p, p["type"] == "exec_command_begin");
            }
            _ => {}
        }
    }

    // Only close operations already known at the snapshot boundary. Ignore
    // unrelated launches, progress notifications and new tool calls.
    pub fn observe_completion(&mut self, record: &Value) {
        let p = &record["payload"];
        let item = match (record["type"].as_str(), p["type"].as_str()) {
            (Some("response_item"), Some("function_call_output" | "custom_tool_call_output")) => {
                self.observe(record);
                return;
            }
            (Some("event_msg"), Some("item_completed"))
                if p["item"]["type"] == "CommandExecution" =>
            {
                &p["item"]
            }
            (Some("event_msg"), Some("exec_command_end")) => p,
            _ => return,
        };
        if !running(item) {
            self.command(item, false);
        }
    }

    fn command(&mut self, item: &Value, start: bool) {
        let id = item["id"].as_str().or_else(|| item["call_id"].as_str());
        let pid = number(&item["process_id"]);
        let status = item["status"].as_str();
        if start || running(item) {
            if let Some(id) = id {
                self.commands.insert(id.to_owned(), pid);
            }
            if let Some(pid) = pid {
                self.finished.remove(&pid);
                self.processes.insert(pid);
            }
        } else {
            let prior = id.and_then(|id| self.commands.remove(id));
            let exit = item["exit_code"].as_i64();
            let success = match (status, exit) {
                (Some("failed" | "cancelled" | "canceled" | "interrupted"), _) => Some(false),
                (_, Some(code)) => Some(code == 0),
                (Some("completed"), None) => Some(true),
                _ => None,
            };
            self.end(pid.or(prior.flatten()), prior.is_some(), success);
        }
    }

    fn end(&mut self, pid: Option<u32>, mut known: bool, success: Option<bool>) {
        if let Some(pid) = pid {
            known |= self.processes.remove(&pid);
            if !self.calls.is_empty() || !self.cells.is_empty() {
                self.finished.insert(pid);
            }
        }
        if self.after_limit && known {
            match success {
                Some(true) => self.succeeded += 1,
                Some(false) => self.failed += 1,
                None => self.unknown += 1,
            }
        }
    }

    fn output(&mut self, tool: Tool, output: &Value) {
        if matches!(tool, Tool::Other) {
            return;
        }
        let parts = output
            .as_array()
            .map_or(std::slice::from_ref(output), Vec::as_slice);
        for (index, part) in parts.iter().enumerate() {
            let text = part
                .as_str()
                .or_else(|| part["text"].as_str())
                .unwrap_or("");
            if index == 0 && matches!(tool, Tool::Exec | Tool::Wait(_)) {
                let first = text.lines().next().unwrap_or_default();
                if let Some(id) = first
                    .strip_prefix("Script running with cell ID ")
                    .and_then(|id| id.parse().ok())
                {
                    self.cells.insert(id);
                } else if let Tool::Wait(Some(id)) = tool {
                    self.cells.remove(&id);
                }
            }
            let mut pid = session(part).or_else(|| session_text(text));
            // Older exec_command clients have a fixed header before Output:.
            if index == 0 {
                for line in text
                    .lines()
                    .take(5)
                    .take_while(|s| !s.starts_with("Output:"))
                {
                    if let Some(id) = line.strip_prefix("Process running with session ID ") {
                        pid = id.parse().ok();
                    } else if let Some(code) = line.strip_prefix("Process exited with code ")
                        && let Tool::Stdin(Some(id)) = tool
                    {
                        self.end(Some(id), false, code.parse::<i32>().ok().map(|n| n == 0));
                    }
                }
            }
            if let Some(id) = pid
                && !self.finished.contains(&id)
            {
                self.processes.insert(id);
            }
        }
    }

    // A yielded code-mode cell stays in the log until Codex explicitly
    // collects its result. It can outlive every process it was polling.
    // Keep the uncertainty in history even when the shorter wait expires.
    pub fn waiting_for(&self) -> Option<WaitFor> {
        if !self.processes.is_empty()
            || self.commands.values().any(Option::is_none)
            || self
                .calls
                .values()
                .any(|c| matches!(c, Tool::Shell | Tool::Exec))
        {
            Some(WaitFor::Commands)
        } else if !self.cells.is_empty()
            || self
                .calls
                .values()
                .any(|c| matches!(c, Tool::Wait(_) | Tool::Stdin(_)))
        {
            Some(WaitFor::Confirmation)
        } else {
            None
        }
    }

    pub fn active(&self) -> bool {
        self.waiting_for().is_some()
    }

    fn pending(&self) -> usize {
        self.processes.len()
            + self.cells.len()
            + self.commands.values().filter(|id| id.is_none()).count()
    }

    pub fn summary(&self) -> Summary {
        let mut ids: Vec<_> = self.processes.iter().copied().collect();
        ids.sort_unstable();
        ids.truncate(16);
        Summary {
            unanswered: self.calls.len(),
            pending: self.pending(),
            ids,
            succeeded: self.succeeded,
            failed: self.failed,
            unknown: self.unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(tool: &str, id: &str, args: Value) -> Value {
        json!({"type":"response_item","payload":{"type":"function_call","name":tool,"call_id":id,"arguments":args.to_string()}})
    }
    fn output(id: &str, value: Value) -> Value {
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":id,"output":value}})
    }
    fn done(id: u32) -> Value {
        json!({"type":"event_msg","payload":{"type":"item_completed","item":{"type":"CommandExecution","status":"completed","process_id":id,"exit_code":0}}})
    }
    fn hit() -> Value {
        json!({"type":"event_msg","payload":{"type":"task_complete","error":{"codex_error_info":"usage_limit_exceeded"}}})
    }

    #[test]
    fn a_poll_is_not_evidence_that_a_command_is_still_running() {
        let mut w = Operations::default();
        w.observe(&call("wait", "cell", json!({"cell_id": 10})));
        w.observe(&call("write_stdin", "poll", json!({"session_id": 5})));
        assert_eq!(w.waiting_for(), Some(WaitFor::Confirmation));
        w.observe(&call("exec_command", "job", Value::Null));
        assert_eq!(w.waiting_for(), Some(WaitFor::Commands));
        w.observe(&output("job", json!({"session_id": 5})));
        assert_eq!(w.waiting_for(), Some(WaitFor::Commands));
        w.observe(&done(5));
        assert_eq!(w.waiting_for(), Some(WaitFor::Confirmation));
        assert_eq!(w.summary().unanswered, 2);
        w.observe(&output(
            "poll",
            json!("Process exited with code 0\nOutput:\n"),
        ));
        w.observe(&output("cell", json!("Script completed\nOutput:\n")));
        assert_eq!(w.waiting_for(), None);
    }

    #[test]
    fn result_during_a_rejected_retry_counts_but_work_after_recovery_does_not() {
        let mut w = Operations::default();
        w.observe(&call("exec", "first", Value::Null));
        w.observe(&output("first", json!({"session_id": 11})));
        w.observe(&hit());
        w.observe(&json!({"type":"event_msg","payload":{"type":"task_started"}}));
        let mut failure = done(11);
        failure["payload"]["item"]["exit_code"] = json!(1);
        w.observe(&failure);
        w.observe(&hit());
        assert_eq!(w.summary().failed, 1);
        w.observe(&json!({"type":"event_msg","payload":{"type":"task_started"}}));
        w.observe(&call("exec", "second", Value::Null));
        w.observe(&output("second", json!({"session_id": 12})));
        w.observe(&done(12));
        assert_eq!(w.summary().succeeded, 0);
        assert!(!w.active());
    }

    #[test]
    fn in_progress_and_missing_results_never_count_as_known_outcomes() {
        let mut w = Operations::default();
        w.observe(&call("exec_command", "run", Value::Null));
        w.observe(&output(
            "run",
            json!("{\"session_id\":42,\"output\":\"still running\",\"exit_code\":null}"),
        ));
        assert!(w.active());
        w.observe(&hit());
        let mut event = done(42);
        let item = &mut event["payload"]["item"];
        item["exit_code"] = Value::Null;
        item["status"] = json!("in_progress");
        w.observe(&event);
        assert!(w.active());
        event["payload"]["item"]["status"] = Value::Null;
        w.observe(&event);
        assert!(!w.active());
        assert_eq!(w.summary().unknown, 1);
        assert_eq!(w.summary().failed + w.summary().succeeded, 0);
    }

    #[test]
    fn multiple_commands_can_finish_in_any_order_and_reuse_an_id() {
        let mut w = Operations::default();
        w.observe(&call("exec", "run", Value::Null));
        assert!(w.active());
        w.observe(&done(15)); // rapid completion before the wrapper returns
        w.observe(&output("run",json!([
            {"type":"input_text","text":"Script completed\nWall time 1 seconds\nOutput:\n"},
            {"type":"input_text","text":"{\"session\":83}"},
            {"type":"input_text","text":"{\"chunk_id\":\"a\",\"session_id\":15,\"output\":\"\"}"},
            {"type":"input_text","text":"{\"session_id\":42}"},
            {"type":"input_text","text":"{\"session_id\":42}"}
        ])));
        assert_eq!(w.summary().ids, [42, 83]);
        w.observe(&hit());
        w.observe(&done(83));
        w.observe(&done(83));
        assert_eq!(w.summary().ids, [42]);
        w.observe(&done(42));
        assert!(!w.active());
        assert_eq!(w.summary().succeeded, 2);
        w.observe(&call("exec", "next", Value::Null));
        w.observe(&output("next", json!({"session_id":"15"})));
        assert_eq!(w.summary().ids, [15]);
    }

    #[test]
    fn code_mode_wait_can_yield_a_command_in_truncated_output() {
        let mut w = Operations::default();
        for (tool, id) in [("exec", "a"), ("wait", "b")] {
            w.observe(&call(tool, id, json!({"cell_id":"456"})));
            w.observe(&output(
                id,
                json!("Script running with cell ID 456\nWall time 1 seconds\nOutput:\n"),
            ));
            assert_eq!(w.summary().pending, 1);
        }
        w.observe(&call("wait", "c", json!({"cell_id":456})));
        w.observe(&output("c",json!([
            {"type":"input_text","text":"Script completed\nWall time 1 seconds\nOutput:\n"},
            {"type":"input_text","text":"Warning: truncated output (original token count: 8800)\n…\n{\"session_id\":86521}"}
        ])));
        assert_eq!(w.summary().pending, 1);
        assert_eq!(w.summary().ids, [86521]);
        w.observe(&done(86521));
        assert!(!w.active());
    }

    #[test]
    fn legacy_process_headers_are_correlated_with_stdin() {
        let mut w = Operations::default();
        w.observe(&call("exec_command", "a", Value::Null));
        w.observe(&output("a",json!("Chunk ID: x\nWall time: 0.2 seconds\nProcess running with session ID 124\nOutput:\n")));
        w.observe(&hit());
        w.observe(&call("write_stdin", "b", json!({"session_id":125})));
        w.observe(&output("b", json!("Process exited with code 0\nOutput:\n")));
        assert_eq!(w.summary().ids, [124]);
        w.observe(&call("write_stdin", "c", json!({"session_id":124})));
        w.observe(&output("c", json!("Process exited with code 1\nOutput:\n")));
        assert_eq!(w.summary().failed, 1);
        assert!(!w.active());
    }

    #[test]
    fn ignore_prompts_unrelated_tools_stdout_and_malformed_ids() {
        let mut w = Operations::default();
        let fake = "Process running with session ID 99";
        w.observe(&json!({"type":"event_msg","payload":{"type":"user_message","message":fake}}));
        w.observe(&output("unknown", json!(fake)));
        for (tool, content) in [
            ("apply_patch", json!(fake)),
            (
                "exec_command",
                json!("Process exited with code 0\nOutput:\nProcess running with session ID 99"),
            ),
            (
                "exec",
                json!({"session_id":13,"exit_code":0,"chunk_id":"z"}),
            ),
            ("exec", json!({"session_id":"bad\ntext"})),
            ("exec", json!({"session_id":-3})),
            ("exec", json!({"session_id":4294967296u64})),
            ("exec", json!({"output":fake})),
            ("exec", json!("transcript\n{\"session_id\":42}")),
        ] {
            w.observe(&call(tool, "call", Value::Null));
            w.observe(&output("call", content));
            assert!(!w.active(), "{tool}");
        }
        assert_eq!(w.summary().unanswered, 0);
    }

    #[test]
    fn an_explicit_start_is_matched_by_command_id_even_without_a_session_number() {
        let mut w = Operations::default();
        let command = |ty: &str| {
            json!({"type":"event_msg","payload":{"type":ty,"item":{
               "type":"CommandExecution","id":"opaque","status":"completed"
            }}})
        };
        w.observe(&command("item_started"));
        assert!(w.active());
        w.observe(&hit());
        w.observe(&command("item_completed"));
        assert_eq!(w.summary().succeeded, 1);
        assert!(!w.active());
        for (ty, busy) in [("exec_command_begin", true), ("exec_command_end", false)] {
            w.observe(
                &json!({"type":"event_msg","payload":{"type":ty,"call_id":"opaque","exit_code":0}}),
            );
            assert_eq!(w.active(), busy);
        }
    }
}
