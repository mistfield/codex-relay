//! Per-conversation model selection. Only structured turn metadata is authoritative.
use crate::{
    args::Client,
    runtime,
    sessions::{self, Conversation},
};
use serde_json::Value;
use std::io::{BufRead, Read, Seek, SeekFrom};

#[derive(Debug)]
pub(super) struct Choice {
    model: String,
    effort: Option<String>,
    turn_id: Option<String>,
}

fn token(value: &Value) -> Option<String> {
    let s = value.as_str()?;
    (s.len() <= 160
        && s.as_bytes().first()?.is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._:/+".contains(&b)))
    .then(|| s.to_owned())
}

impl Choice {
    pub(super) fn from_record(record: &Value) -> Option<Self> {
        if record["type"] != "turn_context" {
            return None;
        }
        let context = &record["payload"];
        let settings = &context["collaboration_mode"]["settings"];
        Some(Self {
            model: token(&context["model"]).or_else(|| token(&settings["model"]))?,
            effort: token(&context["effort"])
                .or_else(|| token(&context["reasoning_effort"]))
                .or_else(|| token(&settings["reasoning_effort"])),
            turn_id: token(&context["turn_id"]),
        })
    }

    pub(super) fn has_effort(&self) -> bool {
        self.effort.is_some()
    }

    pub(super) fn saved(item: &Conversation) -> Option<Self> {
        let mut log = sessions::open_log(&item.path).ok()?;
        let (id, cwd, _) = sessions::read_meta(&mut log, false)?;
        if id != item.id || cwd != item.cwd || !sessions::matches_file(&item.path, &id) {
            return None;
        }
        // Search backwards in windows. Read each line from its true start,
        // including a context that straddles the edge of a window.
        let mut end = log.get_ref().metadata().ok()?.len();
        let mut buf = Vec::new();
        while end > 0 {
            let start = end.saturating_sub(256 * 1024);
            log.seek(SeekFrom::Start(start.saturating_sub(1))).ok()?;
            if start > 0 {
                log.by_ref().take(end - start + 1).skip_until(b'\n').ok()?;
            }
            let mut offset = log.stream_position().ok()?;
            let mut last = None;
            while offset < end {
                let n = sessions::line(&mut log, &mut buf, sessions::RECORD_LIMIT).ok()?;
                if n == 0 {
                    break;
                }
                offset += n as u64;
                if std::str::from_utf8(&buf)
                    .ok()
                    .is_some_and(|s| s.contains("\"turn_context\""))
                    && let Ok(record) = serde_json::from_slice(&buf)
                    && let Some(choice) = Self::from_record(&record)
                {
                    last = Some(choice);
                }
            }
            if let Some(mut choice) = last {
                choice.apply_next(&id);
                return Some(choice);
            }
            end = start;
        }
        None
    }

    // An embedded TUI cannot accept settings from a second client. Allow a
    // user-local choice for the next resume, valid only for this exact turn.
    fn apply_next(&mut self, id: &str) {
        let Some(turn) = self.turn_id.as_deref() else {
            return;
        };
        let path = runtime::home()
            .join(".config/codex-relay/next")
            .join(format!("{id}.json"));
        if let Ok(bytes) = runtime::read_small(&path, 4096)
            && let Ok(next) = serde_json::from_slice::<Value>(&bytes)
            && next["turn_id"] == turn
            && let Some(effort) = token(&next["effort"])
        {
            self.effort = Some(effort);
        }
    }

    pub(super) fn configure(&self, argv: &mut Vec<String>, cli: &Client, live: bool) {
        if !live && cli.has_any(&["-p", "--profile", "--ignore-user-config"]) {
            return;
        }
        let mut prefix = vec![];
        if live || !cli.has_any(&["-m", "--model", "config:model"]) {
            prefix.extend(["-m".to_owned(), self.model.clone()]);
        }
        if let Some(effort) = &self.effort
            && (live || !cli.has_any(&["config:model_reasoning_effort"]))
        {
            prefix.extend([
                "-c".to_owned(),
                format!("model_reasoning_effort={}", serde_json::json!(effort)),
            ]);
        }
        argv.splice(..0, prefix);
    }
}
