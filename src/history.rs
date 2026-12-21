//! Private per-launch snapshots of user-visible dialogue and execution status.
//! Never include command text, tool output or internal instructions.
mod boundary;
mod messages;
mod render;

use crate::{
    App, operations, runtime,
    sessions::{self, Conversation},
};
use anyhow::{Context, Result, ensure};
use boundary::{Boundary, Saved};
use messages::Messages;
pub(crate) use messages::user_input;
use regex::Regex;
use serde_json::Value;
use std::{
    collections::HashSet,
    fs,
    hash::{DefaultHasher, Hasher},
    io::Read,
    os::unix::fs::{FileExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::LazyLock,
};

const REQUEST: &str = "\n\n### Новая просьба пользователя\n\n";
const FIRST_STEP: &str = "\n\nПеред продолжением прочитай ";
const LONG_HISTORY_PARTS: usize = 15;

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
    boundary: Boundary,
    path: PathBuf,
    metadata: fs::Metadata,
    turns: Vec<Turn>,
    images: messages::Images,
    parent: Option<Parent>,
    skipped: usize,
    work: operations::Summary,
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

// None means the recorded prefix changed. Fall back to the frozen note.
fn parse(
    item: &Conversation,
    folder: &Path,
    fork_end: Option<u64>,
    frozen: Option<(&Boundary, &Path)>,
) -> Result<Option<Document>> {
    let log = sessions::open_log(&item.path)?;
    let metadata = log.get_ref().metadata()?;
    let end = frozen.map_or_else(|| fork_end.unwrap_or(metadata.len()), |(b, _)| b.end);
    if frozen.is_some() && (end > metadata.len() || fork_end.is_some_and(|n| n != end)) {
        return Ok(None);
    }
    if let Some(end) = fork_end {
        let mut last = [0];
        if log.get_ref().read_at(&mut last, end - 1)? != 1 || last[0] != b'\n' {
            if frozen.is_some() {
                return Ok(None);
            }
            invalid!("The original conversation no longer matches the fork boundary.")
        }
    }
    // Read one stable prefix even when the client is still flushing events.
    let mut file = log.take(end);
    let Some((id, cwd, meta)) = sessions::metadata(&mut file, false) else {
        if frozen.is_some() {
            return Ok(None);
        }
        invalid!("Cannot identify the source conversation.")
    };
    if id != item.id || cwd != item.cwd || !sessions::matches_file(&item.path, &id) {
        invalid!("The conversation changed. Reopen the conversation picker.")
    }
    let mut buf = vec![];
    let mut messages = Messages::new(folder, &id, frozen.map(|(_, path)| path));
    // A changed prefix or an incompatible hasher after an upgrade is a cache
    // miss. The original private Markdown is still authoritative.
    let mut revision = DefaultHasher::new();
    revision.write(&serde_json::to_vec(&meta)?);
    let mut skipped = 0;
    let mut work = operations::Operations::default();
    loop {
        runtime::check()?;
        let n = sessions::line(&mut file, &mut buf, sessions::RECORD_LIMIT)?;
        if n == 0 {
            break;
        }
        revision.write_u64(n as u64);
        revision.write(&buf);
        let Ok(record) = serde_json::from_slice::<Value>(&buf) else {
            skipped += 1;
            continue;
        };
        if record["type"] == "session_meta" {
            let mut line = buf.as_slice();
            if !sessions::read_meta(&mut line, false)
                .is_some_and(|(key, path, _)| key == id && path == cwd)
            {
                if frozen.is_some() {
                    return Ok(None);
                }
                invalid!("The conversation changed during the read.")
            }
        }
        work.observe(&record);
        messages.add(&record)?;
    }
    let revision = revision.finish();
    if frozen.is_some_and(|(b, _)| b.revision != revision || file.limit() != 0) {
        return Ok(None);
    }
    // Native forks have a strict end. A Relay handoff can still learn the
    // outcome of commands in its prefix, but never inherit a later turn.
    if fork_end.is_none() && end < metadata.len() && work.active() {
        let mut tail = file.into_inner().take(metadata.len() - end);
        while work.active() && sessions::line(&mut tail, &mut buf, sessions::RECORD_LIMIT)? > 0 {
            runtime::check()?;
            let Ok(record) = serde_json::from_slice::<Value>(&buf) else {
                continue;
            };
            if record["type"] == "session_meta"
                || record["payload"]["type"] == "task_started"
                || user_input(&record).is_some()
            {
                break;
            }
            work.observe_completion(&record);
        }
    }
    let (mut turns, images) = messages.finish()?;
    let parent = parent_of(&meta, &mut turns)?;
    Ok(Some(Document {
        boundary: Boundary { id, end, revision },
        path: item.path.clone(),
        metadata,
        turns,
        images,
        parent,
        skipped,
        work: work.summary(),
    }))
}

// A quota check can need the actual number of parts before a destination
// exists. Keep the draft private and temporary until the chat will use it.
pub struct Snapshot<'a> {
    item: &'a Conversation,
    folder: tempfile::TempDir,
    parts: usize,
    inherited: Option<PathBuf>,
    sources: Vec<(PathBuf, fs::Metadata)>,
    verify_work: bool,
}

pub fn prepare<'a>(
    app: &App,
    item: &'a Conversation,
    has_new_request: bool,
) -> Result<Snapshot<'a>> {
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
    let mut inherited = None;
    let mut chain = vec![];
    let mut seen = HashSet::new();
    let catalog = app.catalog()?;
    let mut current = item.clone();
    let mut end_byte_offset = None;
    let mut saved: Option<Saved> = None;
    let mut warning = String::new();
    loop {
        seen.insert(current.id.clone());
        let frozen = saved.as_ref().and_then(|s| s.source(&current.id));
        let Some(mut doc) = parse(&current, folder.path(), end_byte_offset, frozen)? else {
            let prior = saved.context("Missing saved conversation")?;
            chain.truncate(prior.depth);
            inherited = Some(prior.note);
            break;
        };
        let link = doc.parent.take();
        chain.push(doc);
        let Some(link) = link else { break };
        if seen.contains(&link.id) {
            warning = "В ссылках на предыдущие сессии найден цикл. Каждая сессия включена только один раз.\n\n".into();
            break;
        }
        // Use the newest snapshot covering this ancestor, including its own
        // image copies. It can survive removal of older snapshots in the chain.
        if !saved.as_ref().is_some_and(|s| s.source(&link.id).is_some()) {
            saved = saved_note(&link, folder.path(), &item.cwd)
                .map(|path| Saved::open(path, &link, chain.len()));
        }
        let unavailable = link.snapshot.as_ref().is_some_and(|p| p.is_absolute())
            && saved.as_ref().and_then(|s| s.source(&link.id)).is_none();
        let older = (!unavailable)
            .then(|| {
                sessions::list(&catalog, Some(&item.cwd), Some(&link.id))
                    .into_iter()
                    .find(|r| r.cwd == item.cwd)
            })
            .flatten();
        let Some(older) = older else {
            if let Some(prior) = saved {
                chain.truncate(prior.depth);
                inherited = Some(prior.note);
            } else {
                warning = format!(
                    "Предыдущая сессия {} недоступна в этом проекте. История неполная. Если задача неясна, запроси уточнение.\n\n",
                    link.id
                );
            }
            break;
        };
        end_byte_offset = link.end_byte_offset;
        current = older;
    }
    if let Some(path) = &inherited {
        warning = format!(
            "Сначала прочитай предыдущую часть истории из сохранённого снимка {}. Если он разбит на части, прочитай их все.\n\n",
            path.display()
        );
    }
    boundary::save(folder.path(), &chain)?;
    let mut header = format!(
        "# История разговора {}\n\nРабочая папка — {}\n\n",
        item.id,
        item.cwd.display()
    );
    let mut turns = vec![];
    let mut sources = vec![];
    let mut skipped = 0;
    let mut unfinished = 0;
    let mut pending_ops = 0;
    let mut succeeded = 0;
    let mut failed = 0;
    let mut unknown = 0;
    let mut references = vec![];
    for doc in chain.into_iter().rev() {
        for (file, path) in doc.images {
            file.persist(path)?;
        }
        header += &format!("- {}\n", doc.path.display());
        sources.push((doc.path, doc.metadata));
        skipped += doc.skipped;
        unfinished += doc.work.unanswered;
        pending_ops += doc.work.pending;
        succeeded += doc.work.succeeded;
        failed += doc.work.failed;
        unknown += doc.work.unknown;
        for id in doc.work.ids {
            references.push(format!("журнал №{}, process_id {id}", sources.len()));
        }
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
    if pending_ops > 0 {
        header += &format!("Операции без подтверждённого завершения — {pending_ops}.\n");
        // Only numeric log references. Never put arguments, output or tool
        // call IDs in either the prompt or the transcript.
        let start = references.len().saturating_sub(16);
        for reference in &references[start..] {
            header += &format!("- {reference}\n");
        }
        header += "Номера относятся только к журналам Codex. Проверь процессы и выходные файлы перед повторным запуском.\n\n";
    }
    if succeeded + failed > 0 {
        header += &format!(
            "Команды после достижения лимита завершились успешно — {succeeded}, с ошибкой — {failed}.\n\n"
        );
    }
    if unknown > 0 {
        header += &format!(
            "Команд с неизвестным результатом после завершения — {unknown}. Проверь выходные файлы.\n\n"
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
    let parts = render::save(folder.path(), header, &turns, pending)?;
    Ok(Snapshot {
        item,
        folder,
        parts,
        inherited,
        sources,
        verify_work: pending_ops + unfinished + failed + unknown > 0,
    })
}

impl Snapshot<'_> {
    pub fn is_long(&self) -> bool {
        // An archived parent can contribute a separate, validated transcript
        // which the continuation prompt also asks the client to read.
        self.parts >= LONG_HISTORY_PARTS
            || self.inherited.as_ref().is_some_and(|note| {
                let needed = LONG_HISTORY_PARTS - self.parts;
                note.with_file_name(format!("part-{needed:04}.md"))
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file())
            })
    }

    // A delayed final write to any linked log must reach the next chat.
    pub fn unchanged(&self) -> bool {
        self.sources.iter().all(|(path, old)| {
            path.symlink_metadata().is_ok_and(|m| {
                m.is_file()
                    && m.dev() == old.dev()
                    && m.ino() == old.ino()
                    && m.len() == old.len()
                    && m.mtime() == old.mtime()
                    && m.mtime_nsec() == old.mtime_nsec()
            })
        })
    }

    pub fn prompt(self, request: &str, interrupted: bool, suggest_part: Option<usize>) -> String {
        let Self {
            item,
            folder,
            parts,
            verify_work,
            ..
        } = self;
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
        if verify_work {
            message += " В истории есть операции без подтверждённого успеха. Проверь их состояние и выходные файлы перед повторным запуском. Не дублируй работающие процессы.";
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
        message
    }
}
