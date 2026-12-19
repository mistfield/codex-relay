//! Private per-launch snapshots of user-visible dialogue. Process state, tool
//! output and internal instructions do not belong in the new chat.
mod messages;
mod render;

use crate::{
    App, runtime,
    sessions::{self, Conversation},
};
use anyhow::{Result, ensure};
use messages::Messages;
pub(crate) use messages::user_input;
use regex::Regex;
use serde_json::Value;
use std::{
    collections::HashSet,
    fs,
    io::Read,
    os::unix::fs::{FileExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::LazyLock,
};

const REQUEST: &str = "\n\n### Новая просьба пользователя\n\n";
const FIRST_STEP: &str = "\n\nПеред продолжением прочитай ";

#[derive(Debug, Copy, Clone, PartialEq)]
enum Role {
    User,
    Progress,
    Answer,
}
impl Role {
    fn heading(self) -> &'static str {
        match self {
            Self::User => "### Пользователь",
            Self::Progress => "#### Ход работы",
            Self::Answer => "### Ответ",
        }
    }
}
struct Turn {
    role: Role,
    text: String,
}
#[derive(Default)]
struct Parent {
    id: String,
    snapshot: Option<PathBuf>,
    end_byte_offset: Option<u64>,
}
struct Document {
    path: PathBuf,
    turns: Vec<Turn>,
    parent: Option<Parent>,
    skipped: usize,
    unfinished: usize,
}

fn synthetic(text: &str) -> bool {
    static FORMAT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"(?i)^(?:продолжи (?:работу )?сесси[ию]|continue (?:the )?session)\s*{}(?:\s*\((?:диалог|история|лог|conversation|history|log).*\))?\s*\.?$",
            sessions::UUID
        )).unwrap()
    });
    let s = text.trim();
    FORMAT.is_match(s)
        || s.starts_with("Продолжи работу сессии ")
            && (s.contains("Готовая чистая стенограмма") || s.contains("Встроенный read_thread"))
}

// Match only a Relay wrapper, not arbitrary text that happens to start with
// a session ID. A user's additional request survives every subsequent hop.
fn unwrap_prompt(turns: &mut Vec<Turn>) -> Option<Parent> {
    static ATTACHMENTS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:\[Image #\d+: [^\]\n]+\]\s*)+").unwrap());
    let i = turns.iter().position(|t| t.role == Role::User)?;
    let text = &turns[i].text;
    // The CLI prepends images passed via -i even to a Relay continuation.
    let (images, text) = text.split_at(ATTACHMENTS.find(text).map_or(0, |m| m.end()));
    let (prompt, extra) = text.split_once(REQUEST).unwrap_or((text, ""));
    let start = prompt
        .split_once(FIRST_STEP)
        .filter(|(s, _)| s.contains("(диалог: ") && s.contains(", лог: ") && s.ends_with(')'))
        .map_or(prompt, |(s, _)| s);
    let id = sessions::parent(start)?;
    if !synthetic(start) {
        // A hand-written continuation may include instructions of its own.
        // Follow the session link and retain the entire request verbatim.
        return Some(Parent {
            id,
            ..Parent::default()
        });
    }
    let snapshot = start
        .split_once("(диалог: ")
        .and_then(|(_, s)| s.rsplit_once(", лог: "))
        .map(|(path, _)| PathBuf::from(path));
    if extra.trim().is_empty() && images.is_empty() {
        turns.remove(i);
    } else {
        turns[i].text = format!("{images}{extra}").trim().to_owned();
    }
    Some(Parent {
        id,
        snapshot,
        ..Parent::default()
    })
}

// A paginated Codex fork inherits only the prefix that existed at fork
// time. Its parent can subsequently receive unrelated messages.
fn parent_of(meta: &Value, turns: &mut Vec<Turn>) -> Result<Option<Parent>> {
    let base = &meta["history_base"];
    if !base.is_null() {
        let (Some(id), Some(end)) = (
            base["thread_id"].as_str().filter(|s| sessions::is_id(s)),
            base["end_byte_offset"].as_u64(),
        ) else {
            invalid!("Cannot determine which part of the original conversation was forked.")
        };
        return Ok((end > 0).then(|| Parent {
            id: id.to_ascii_lowercase(),
            end_byte_offset: Some(end),
            ..Parent::default()
        }));
    }
    Ok(unwrap_prompt(turns).or_else(|| {
        meta["forked_from_id"]
            .as_str()
            .filter(|s| sessions::is_id(s))
            .map(|s| Parent {
                id: s.to_ascii_lowercase(),
                ..Parent::default()
            })
    }))
}

// An archived profile is never reactivated or scanned. A previously created
// snapshot may still be available under this Relay's private history folder.
// Never follow arbitrary paths from a prompt or cross a project boundary.
fn saved_note(parent: &Parent, destination: &Path, cwd: &Path) -> Option<PathBuf> {
    let dir = destination.parent()?;
    let path = parent.snapshot.as_deref()?;
    let folder = path.parent()?;
    if path.file_name()? != "conversation.md"
        || folder.parent()? != dir
        || !folder.file_name()?.to_str()?.starts_with("conversation-")
        || !folder.symlink_metadata().ok()?.is_dir()
    {
        return None;
    }
    let bytes = runtime::read_small(path, render::NOTE_LIMIT as u64).ok()?;
    let prefix = format!(
        "# История разговора {}\n\nРабочая папка — {}\n",
        parent.id,
        cwd.display()
    );
    bytes
        .starts_with(prefix.as_bytes())
        .then(|| path.to_owned())
}

fn parse(item: &Conversation, folder: &Path, end_byte_offset: Option<u64>) -> Result<Document> {
    let log = sessions::open_log(&item.path)?;
    if let Some(end) = end_byte_offset {
        let mut last = [0];
        if log.get_ref().read_at(&mut last, end - 1)? != 1 || last[0] != b'\n' {
            invalid!("The original conversation no longer matches the fork boundary.")
        }
    }
    let mut file = log.take(end_byte_offset.unwrap_or(u64::MAX));
    let Some((id, cwd, meta)) = sessions::metadata(&mut file, false) else {
        invalid!("Cannot identify the source conversation.")
    };
    if id != item.id || cwd != item.cwd || !sessions::matches_file(&item.path, &id) {
        invalid!("The conversation changed. Reopen the conversation picker.")
    }
    let mut buf = vec![];
    let mut messages = Messages::new(folder, &id);
    let mut skipped = 0;
    let mut calls = HashSet::new();
    loop {
        runtime::check()?;
        if sessions::line(&mut file, &mut buf, sessions::RECORD_LIMIT)? == 0 {
            break;
        }
        let Ok(record) = serde_json::from_slice::<Value>(&buf) else {
            skipped += 1;
            continue;
        };
        if record["type"] == "session_meta" {
            let mut line = buf.as_slice();
            if !sessions::read_meta(&mut line, false)
                .is_some_and(|(key, path, _)| key == id && path == cwd)
            {
                invalid!("The conversation changed during the read.")
            }
        }
        if record["type"] == "response_item"
            && let Some(key) = record["payload"]["call_id"].as_str()
        {
            match record["payload"]["type"].as_str() {
                Some("custom_tool_call" | "function_call") => {
                    calls.insert(key.to_owned());
                }
                Some("custom_tool_call_output" | "function_call_output") => {
                    calls.remove(key);
                }
                _ => {}
            }
        }
        messages.add(&record)?;
    }
    let mut turns = messages.finish()?;
    let parent = parent_of(&meta, &mut turns)?;
    Ok(Document {
        path: item.path.clone(),
        turns,
        parent,
        skipped,
        unfinished: calls.len(),
    })
}

fn snapshot(app: &App, item: &Conversation, folder: &Path, has_new_request: bool) -> Result<usize> {
    let mut chain = vec![];
    let mut seen = HashSet::new();
    let catalog = app.catalog()?;
    let mut current = item.clone();
    let mut end_byte_offset = None;
    let mut warning = String::new();
    loop {
        seen.insert(current.id.clone());
        let mut doc = parse(&current, folder, end_byte_offset)?;
        let link = doc.parent.take();
        chain.push(doc);
        let Some(link) = link else { break };
        if seen.contains(&link.id) {
            warning = "В ссылках на предыдущие сессии найден цикл. Каждая сессия включена только один раз.\n\n".into();
            break;
        }
        let Some(older) = sessions::list(&catalog, Some(&item.cwd), Some(&link.id))
            .into_iter()
            .find(|r| r.cwd == item.cwd)
        else {
            warning = if let Some(path) = saved_note(&link, folder, &item.cwd) {
                format!(
                    "Сначала прочитай предыдущую часть истории из сохранённого снимка {}. Если он разбит на части, прочитай их все.\n\n",
                    path.display()
                )
            } else {
                format!(
                    "Предыдущая сессия {} недоступна в этом проекте. История неполная. Если задача неясна, запроси уточнение.\n\n",
                    link.id
                )
            };
            break;
        };
        end_byte_offset = link.end_byte_offset;
        current = older;
    }
    let mut header = format!(
        "# История разговора {}\n\nРабочая папка — {}\n\n",
        item.id,
        item.cwd.display()
    );
    let mut turns = vec![];
    let mut skipped = 0;
    let mut unfinished = 0;
    for doc in chain.into_iter().rev() {
        header += &format!("- {}\n", doc.path.display());
        skipped += doc.skipped;
        unfinished += doc.unfinished;
        turns.extend(doc.turns);
    }
    header.push('\n');
    header += &warning;
    if skipped > 0 {
        header += &format!(
            "Нечитаемых или слишком больших записей журнала — {skipped}. История может быть неполной. Сверь сведения с проектом.\n\n"
        );
    }
    if unfinished > 0 {
        header += &format!(
            "Вызовов инструментов без записанного результата — {unfinished}. Проверь, завершились ли операции, прежде чем их повторять.\n\n"
        );
    }
    if !has_new_request && warning.is_empty() && !turns.iter().any(|t| t.role == Role::User) {
        invalid!("No user conversation was saved. Cannot continue from an empty history.")
    }
    let pending = turns
        .iter()
        .rev()
        .find(|t| t.role != Role::Progress)
        .is_some_and(|t| t.role == Role::User);
    render::save(folder, header, &turns, pending)
}

pub fn prompt(
    app: &App,
    item: &Conversation,
    request: &str,
    has_images: bool,
    interrupted: bool,
    suggest_part: Option<usize>,
) -> Result<String> {
    ensure!(
        app.config.share_history,
        "Cross-account history is off. Resume with the original account."
    );
    let dir = app.base.join(".relay-history");
    runtime::private_dir(&dir)?;
    let folder = tempfile::Builder::new()
        .prefix("conversation-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(dir)?;
    let parts = snapshot(app, item, folder.path(), has_images || !request.is_empty())?;
    let path = folder.path().join("conversation.md");
    let mut message = format!(
        "Продолжи сессию {} (диалог: {}, лог: {}){FIRST_STEP}",
        item.id,
        path.display(),
        item.path.display()
    );
    if parts == 0 {
        message += "файл диалога полностью.";
    } else {
        message += &format!(
            "начало conversation.md с пояснениями, затем всю переписку по частям. В той же папке открой по одному все файлы от part-0001.md до part-{parts:04}.md без пропусков."
        );
    }
    message += " Если вывод обрезан, дочитай пропущенное.";
    if interrupted {
        message += " Предыдущая сессия прервалась из-за лимита.";
    }
    if let Some(part) = suggest_part {
        message += &format!(
            " После чтения истории, если доступен инструмент Codex TUI set_thread_title, один раз назови только этот чат по сути работы. Выбери короткое английское название с именем проекта, ролика или задачи и добавь в конце « #{part}». Не используй ID или слова о продолжении сессии. Язык общения оставь прежним."
        );
    }
    message += "\nВосстанови цель, ограничения и принятые решения. Учитывай последние уточнения пользователя в первую очередь. Сверь файлы, нужные вложения и состояние операций. Лог используй только для проверки недостающих фактов. Продолжи с незавершённого шага, не повторяй выполненное. Если задача уже решена, сообщи результат.";
    if !request.is_empty() {
        message += REQUEST;
        message += request;
    }
    let _ = folder.keep();
    Ok(message)
}
