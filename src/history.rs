//! A private, per-launch note based on the user's own local conversation.
//! Only user-visible messages are eligible. Never copy tool state or credentials.
use crate::{
    App, runtime,
    sessions::{self, Conversation},
};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::Value;
use std::{
    collections::{HashSet, VecDeque},
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::LazyLock,
};

const REQUEST: &str = "\n\n### Новая просьба пользователя\n\n";
const LIMIT: usize = 180_000;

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
    order: usize,
    role: Role,
    text: String,
}
struct Document {
    path: PathBuf,
    turns: Vec<Turn>,
    parent: Option<String>,
}

fn text_of(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.trim().to_owned();
    }
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().or_else(|| item["text"].as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
fn system_context(text: &str) -> bool {
    [
        "# AGENTS.md",
        "<environment_context>",
        "<permissions",
        "<turn_aborted>",
    ]
    .iter()
    .any(|p| text.starts_with(p))
}
// The CLI also records startup instructions as user-role response items.
// They must not consume a pending prompt if the turn ends before submission.
pub(crate) fn is_user_input(content: &Value) -> bool {
    let body = text_of(content);
    !system_context(&body)
        && (!body.is_empty()
            || content.as_array().is_some_and(|parts| {
                parts
                    .iter()
                    .any(|p| matches!(p["type"].as_str(), Some("input_image" | "local_image")))
            }))
}
fn synthetic(text: &str) -> bool {
    static FORMAT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"(?is)^(?:продолжи|continue)\s+(?:работу\s+)?(?:сессии|сессию|(?:the )?session)?\s*{}(?:\s*\((?:диалог|история|лог|conversation|history|log).*\))?\s*\.?$",sessions::UUID)).unwrap()
    });
    let s = text.trim();
    FORMAT.is_match(s)
        || s.starts_with("Продолжи работу сессии ")
            && (s.contains("Готовая чистая стенограмма") || s.contains("Встроенный read_thread"))
}
#[derive(Default)]
struct Images {
    urls: VecDeque<String>,
    count: usize,
}
impl Images {
    fn collect(&mut self, content: &Value) {
        for block in content.as_array().into_iter().flatten() {
            if block["type"] == "input_image"
                && let Some(url) = block["image_url"]
                    .as_str()
                    .filter(|s| s.starts_with("data:image/"))
            {
                self.urls.push_back(url.to_owned());
            }
        }
    }
    fn save(&self, url: &str, folder: &Path, id: &str) -> Option<String> {
        let (kind, encoded) = url
            .trim()
            .strip_prefix("data:image/")?
            .split_once(";base64,")?;
        let ext = match kind {
            "png" | "webp" | "jpg" => kind,
            "jpeg" => "jpg",
            _ => return None,
        };
        let path = folder.join(format!("image-{id}-{}.{ext}", self.count));
        let bytes = STANDARD.decode(encoded).ok()?;
        runtime::write_private(&path, bytes).ok()?;
        Some(path.to_string_lossy().into_owned())
    }
    fn annotate(&mut self, content: &Value, folder: &Path, id: &str) -> String {
        let mut body = text_of(content);
        let mut prefix = vec![];
        let mut n = 0;
        for part in content
            .as_array()
            .into_iter()
            .flatten()
            .filter(|v| v["type"] == "local_image")
        {
            n += 1;
            self.count += 1;
            let raw = part["path"].as_str().unwrap_or("");
            let image = self.urls.pop_front();
            let name = if Path::new(raw).is_file() {
                raw.to_owned()
            } else {
                image
                    .and_then(|url| self.save(&url, folder, id))
                    .unwrap_or_else(|| raw.to_owned())
            };
            if name.is_empty() {
                continue;
            }
            let token = format!("[Image #{n}]");
            let note = format!("[Image #{n}: {name}]");
            if body.contains(&token) {
                body = body.replacen(&token, &note, 1);
            } else {
                prefix.push(note);
            }
        }
        if !prefix.is_empty() {
            body = format!("{}\n\n{body}", prefix.join("\n")).trim().into();
        }
        body
    }
}

// Some CLI versions record the same exchange three ways. Use the best
// representation independently for the user and the assistant, in file order.
#[derive(Default)]
struct Messages {
    completed: Vec<Turn>,
    legacy: Vec<Turn>,
    fallback: Vec<Turn>,
    images: Images,
}
impl Messages {
    fn add(&mut self, record: &Value, order: usize, dir: &Path, id: &str) {
        let p = &record["payload"];
        let (target, role, body) = match (record["type"].as_str(), p["type"].as_str()) {
            (Some("event_msg"), Some("item_completed")) => {
                let item = &p["item"];
                match item["type"].as_str() {
                    Some("UserMessage") => (
                        &mut self.completed,
                        Role::User,
                        self.images.annotate(&item["content"], dir, id),
                    ),
                    Some("AgentMessage") => {
                        let role = match item["phase"].as_str() {
                            Some("final" | "final_answer") => Role::Answer,
                            Some("commentary") | None => Role::Progress,
                            _ => return,
                        };
                        (&mut self.completed, role, text_of(&item["content"]))
                    }
                    _ => return,
                }
            }
            (Some("event_msg"), Some("user_message" | "agent_message")) => {
                let role = if p["type"] == "user_message" {
                    Role::User
                } else if p["phase"] == "commentary" {
                    Role::Progress
                } else {
                    Role::Answer
                };
                (&mut self.legacy, role, text_of(&p["message"]))
            }
            (Some("response_item"), Some("message")) => {
                let role = match p["role"].as_str() {
                    Some("user") => {
                        self.images.collect(&p["content"]);
                        Role::User
                    }
                    Some("assistant") => match p["phase"].as_str() {
                        None | Some("final_answer" | "final") => Role::Answer,
                        Some("commentary") => Role::Progress,
                        _ => return,
                    },
                    _ => return,
                };
                let body = text_of(&p["content"]);
                if role == Role::User && system_context(&body) {
                    return;
                }
                (&mut self.fallback, role, body)
            }
            _ => return,
        };
        if !body.is_empty() {
            let mut text = body;
            if text.len() > LIMIT * 2 {
                text = format!("… {}", tail(&text, LIMIT));
            }
            target.push(Turn { role, text, order });
        }
    }
    fn finish(mut self) -> Vec<Turn> {
        for list in [self.legacy, self.fallback] {
            let users = self.completed.iter().any(|t| t.role == Role::User);
            let answers = self.completed.iter().any(|t| t.role != Role::User);
            self.completed.extend(list.into_iter().filter(|t| {
                if t.role == Role::User {
                    !users
                } else {
                    !answers
                }
            }));
        }
        self.completed.sort_by_key(|t| t.order);
        self.completed
    }
}
fn parse(item: &Conversation, folder: &Path) -> Result<Document> {
    let mut file = sessions::open_log(&item.path)?;
    let Some((id, cwd, meta)) = sessions::metadata(&mut file, false) else {
        invalid!("Cannot identify the source conversation.")
    };
    if id != item.id || cwd != item.cwd || !sessions::matches_file(&item.path, &id) {
        invalid!("The conversation changed. Reopen the conversation picker.")
    }
    let mut buf = vec![];
    let mut messages = Messages::default();
    for i in 0.. {
        runtime::check()?;
        if sessions::line(&mut file, &mut buf, 32 * 1024 * 1024)? == 0 {
            break;
        }
        let Ok(record) = serde_json::from_slice::<Value>(&buf) else {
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
        messages.add(&record, i, folder, &id);
    }
    let turns = messages.finish();
    let parent = turns
        .iter()
        .find(|t| t.role == Role::User)
        .and_then(|t| sessions::parent(&t.text))
        .or_else(|| {
            meta["forked_from_id"]
                .as_str()
                .filter(|s| sessions::is_id(s))
                .map(str::to_ascii_lowercase)
        });
    Ok(Document {
        path: item.path.clone(),
        turns,
        parent,
    })
}
fn tail(text: &str, bytes: usize) -> &str {
    let mut start = text.len().saturating_sub(bytes);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

fn render(item: &Conversation, chain: Vec<Document>) -> Result<String> {
    let mut header = format!(
        "# История разговора {}\n\nРабочая папка — {}\n\n",
        item.id,
        item.cwd.display()
    );
    let mut parts = vec![];
    let mut pending = false;
    let mut has_user = false;
    for (n, doc) in chain.into_iter().rev().enumerate() {
        header += &format!("- {}\n", doc.path.display());
        let mut first = true;
        for turn in doc.turns {
            let mut text = turn.text.as_str();
            match turn.role {
                Role::User => {
                    let initial = first;
                    first = false;
                    if n > 0 && initial {
                        let (start, extra) = text.split_once(REQUEST).unwrap_or((text, ""));
                        if synthetic(start) {
                            text = extra.trim();
                            if text.is_empty() {
                                continue;
                            }
                        }
                    }
                    has_user = true;
                    pending = true;
                }
                Role::Answer => pending = false,
                Role::Progress => {}
            }
            parts.push((turn.role, format!("{}\n\n{text}", turn.role.heading())));
        }
    }
    if !has_user {
        invalid!("No user conversation was saved. Cannot continue from an empty history.")
    }
    if pending {
        parts.push((
            Role::User,
            "Итоговый ответ на последнюю просьбу отсутствует.".into(),
        ));
    }
    if parts.iter().map(|(_, s)| s.len() + 2).sum::<usize>() + header.len() > LIMIT {
        let mut older = parts.len().saturating_sub(3);
        parts.retain(|(role, _)| {
            let keep = older == 0 || *role != Role::Progress;
            older = older.saturating_sub(1);
            keep
        });
    }
    let omitted = "Часть ранней истории доступна в исходных журналах.";
    let mut left = LIMIT.saturating_sub(header.len() + omitted.len() + 12);
    ensure!(
        left > 1024,
        "The source paths are too long for a history note."
    );
    let mut kept = VecDeque::new();
    for (_, part) in parts.into_iter().rev() {
        if part.len() + 2 > left {
            if left > 1024 {
                kept.push_front(format!("… {}", tail(&part, left - 10)));
            }
            kept.push_front(omitted.into());
            break;
        }
        left -= part.len() + 2;
        kept.push_front(part);
    }
    Ok(format!(
        "{header}\n{}\n",
        kept.make_contiguous().join("\n\n")
    ))
}

pub fn prompt(app: &App, item: &Conversation, request: &str) -> Result<String> {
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
    let mut chain = vec![];
    let mut seen = HashSet::new();
    let catalog = app.catalog()?;
    let mut current = item.clone();
    while seen.insert(current.id.clone()) {
        let doc = parse(&current, folder.path())?;
        let link = doc.parent.clone();
        chain.push(doc);
        let Some(key) = link.filter(|k| chain.len() < 15 && !seen.contains(k)) else {
            break;
        };
        let Some(older) = sessions::list(&catalog, Some(&item.cwd), "", Some(&key))
            .into_iter()
            .find(|r| r.cwd == item.cwd)
        else {
            break;
        };
        current = older;
    }
    let text = render(item, chain)?;
    let path = folder.path().join("conversation.md");
    runtime::write_private(&path, text)?;
    let _ = folder.keep();
    let mut message = format!(
        "Продолжи сессию {} (диалог: {}, лог: {})",
        item.id,
        path.display(),
        item.path.display()
    );
    if !request.is_empty() {
        message += REQUEST;
        message += request;
    }
    Ok(message)
}
