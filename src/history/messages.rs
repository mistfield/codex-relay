//! Merge adjacent representations of one visible message. A rollout can switch
//! formats mid-turn, or end between the raw message and its completion event.
use super::{Role, Turn};
use crate::runtime;
use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::path::{Path, PathBuf};

const RAW: u8 = 1;
const LEGACY: u8 = 2;
const COMPLETED: u8 = 4;

fn text_of(content: &Value) -> String {
    if let Some(text) = content.as_str() {
        return text.trim().to_owned();
    }
    let blocks = content.as_array().map_or(&[][..], Vec::as_slice);
    let embedded = blocks.iter().any(|b| b["type"] == "input_image");
    blocks
        .iter()
        .filter_map(|v| v.as_str().or_else(|| v["text"].as_str()))
        .map(str::trim)
        // The CLI surrounds an embedded image with two text blocks. The
        // accompanying user text already contains its [Image #n] placeholder.
        .filter(|s| {
            !s.is_empty()
                && !(embedded && (*s == "</image>" || s.starts_with("<image ") && s.ends_with('>')))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// Use the same definition in the live limit watcher and in the eventual note.
pub(crate) fn user_input(record: &Value) -> Option<(String, &Value)> {
    let p = &record["payload"];
    let content = match (record["type"].as_str()?, p["type"].as_str()?) {
        ("event_msg", "item_completed") if p["item"]["type"] == "UserMessage" => {
            &p["item"]["content"]
        }
        ("event_msg", "user_message") => &p["message"],
        ("response_item", "message") if p["role"] == "user" => &p["content"],
        _ => return None,
    };
    let body = text_of(content);
    if record["type"] == "response_item"
        && [
            "# AGENTS.md",
            "<environment_context>",
            "<permissions",
            "<turn_aborted>",
            "<codex_internal_context",
        ]
        .iter()
        .any(|prefix| body.starts_with(prefix))
    {
        return None;
    }
    let legacy_images = p["type"] == "user_message"
        && ["images", "local_images"]
            .iter()
            .any(|key| p[key].as_array().is_some_and(|a| !a.is_empty()));
    (!body.is_empty()
        || legacy_images
        || content.as_array().is_some_and(|parts| {
            parts.iter().any(|p| {
                matches!(
                    p["type"].as_str(),
                    Some("input_image" | "image" | "local_image")
                )
            })
        }))
    .then_some((body, content))
}

// Each block occupies one position in the message, whether Codex recorded
// bytes, a local path, or both across two representations of the same turn.
#[derive(Default)]
struct Attachment {
    embedded: String,
    local: String,
}

struct Message {
    forms: u8,
    role: Role,
    text: String,
    images: Vec<Attachment>,
}
impl Message {
    fn read(record: &Value) -> Option<Self> {
        let p = &record["payload"];
        let (form, item) = match (record["type"].as_str()?, p["type"].as_str()?) {
            ("event_msg", "item_completed") => (COMPLETED, &p["item"]),
            ("event_msg", "user_message" | "agent_message") => (LEGACY, p),
            ("response_item", "message") => (RAW, p),
            _ => return None,
        };
        let mut images = vec![];
        let (role, text) = if let Some((body, content)) = user_input(record) {
            if form == LEGACY {
                let count = |field: &str| p[field].as_array().map_or(0, Vec::len);
                for i in 0..count("images").max(count("local_images")) {
                    images.push(Attachment {
                        embedded: p["images"][i].as_str().unwrap_or("").to_owned(),
                        local: p["local_images"][i].as_str().unwrap_or("").to_owned(),
                    });
                }
            }
            for block in content.as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("input_image" | "image") => {
                        let url = block["image_url"]
                            .as_str()
                            .or_else(|| block["url"].as_str());
                        images.push(Attachment {
                            embedded: url.unwrap_or("").to_owned(),
                            ..Attachment::default()
                        })
                    }
                    Some("local_image") => images.push(Attachment {
                        local: block["path"].as_str().unwrap_or("").to_owned(),
                        ..Attachment::default()
                    }),
                    _ => {}
                }
            }
            (Role::User, body)
        } else {
            let content = match form {
                COMPLETED if item["type"] == "AgentMessage" => &item["content"],
                RAW if item["role"] == "assistant" => &item["content"],
                LEGACY if item["type"] == "agent_message" => &item["message"],
                _ => return None,
            };
            let role = match item["phase"].as_str() {
                Some("final" | "final_answer") => Role::Answer,
                Some("commentary") => Role::Progress,
                None if form == COMPLETED => Role::Progress,
                None => Role::Answer,
                _ => return None,
            };
            let text = text_of(content);
            if text.is_empty() {
                return None;
            }
            (role, text)
        };
        Some(Self {
            forms: form,
            role,
            text,
            images,
        })
    }
    fn same_message(&self, other: &Self) -> bool {
        if self.forms & other.forms != 0 || (self.role == Role::User) != (other.role == Role::User)
        {
            return false;
        }
        self.text == other.text
            || (self.text.is_empty() || other.text.is_empty())
                && !self.images.is_empty()
                && self.images.len() == other.images.len()
    }
    fn merge(&mut self, other: Self) {
        // Prefer the completed event's display text and phase, keeping any
        // image data that is only available on the response item.
        if self.forms < other.forms || self.text.is_empty() {
            self.role = other.role;
            if !other.text.is_empty() {
                self.text = other.text;
            }
        }
        self.forms |= other.forms;
        for (i, image) in other.images.into_iter().enumerate() {
            if let Some(previous) = self.images.get_mut(i) {
                if !previous.embedded.starts_with("data:image/") {
                    previous.embedded = image.embedded;
                }
                if !image.local.is_empty() {
                    previous.local = image.local;
                }
            } else {
                self.images.push(image);
            }
        }
    }
}

fn decode(url: &str) -> Option<(&'static str, Vec<u8>)> {
    let (kind, encoded) = url
        .trim()
        .strip_prefix("data:image/")?
        .split_once(";base64,")?;
    let ext = match kind {
        "png" => "png",
        "jpeg" | "jpg" => "jpg",
        "webp" => "webp",
        "gif" => "gif",
        _ => return None,
    };
    let data = STANDARD.decode(encoded).ok()?;
    (!data.is_empty()).then_some((ext, data))
}

// A log can mention arbitrary paths. Do not follow links, copy non-images or
// use a possibly changed clipboard file in preference to the recorded bytes.
fn local_image(path: &Path) -> Option<(&'static str, Vec<u8>)> {
    if !path.is_absolute() {
        return None;
    }
    let data = runtime::read_small(path, 32 * 1024 * 1024).ok()?;
    let ext = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if data.starts_with(b"\xff\xd8\xff") {
        "jpg"
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        "webp"
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        "gif"
    } else {
        return None;
    };
    Some((ext, data))
}

// A changed ancestor may invalidate several already parsed documents.
// Keep temporary paths, not open files or image bytes, until the whole
// chain has been validated. Dropping a rejected document removes its files.
pub(super) type Images = Vec<(tempfile::TempPath, PathBuf)>;

pub(super) struct Messages<'a> {
    folder: &'a Path,
    previous: Option<&'a Path>,
    id: &'a str,
    serial: usize,
    staged: Images,
    current: Option<Message>,
    turns: Vec<Turn>,
}
impl<'a> Messages<'a> {
    pub fn new(folder: &'a Path, id: &'a str, previous: Option<&'a Path>) -> Self {
        Self {
            folder,
            previous,
            id,
            serial: 0,
            staged: vec![],
            current: None,
            turns: vec![],
        }
    }
    pub fn add(&mut self, record: &Value) -> Result<()> {
        if record["type"] == "event_msg"
            && matches!(
                record["payload"]["type"].as_str(),
                Some("task_started" | "task_complete" | "turn_aborted")
            )
        {
            return self.flush();
        }
        let Some(next) = Message::read(record) else {
            return Ok(());
        };
        if let Some(current) = &mut self.current
            && current.same_message(&next)
        {
            current.merge(next);
        } else {
            self.flush()?;
            self.current = Some(next);
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        let Some(msg) = self.current.take() else {
            return Ok(());
        };
        let mut text = msg.text;
        let mut prefix = String::new();
        for (i, image) in msg.images.iter().enumerate() {
            self.serial += 1;
            let stem = format!("image-{}-{}", self.id, self.serial);
            let data = decode(&image.embedded).or_else(|| match self.previous {
                // A clipboard filename can point at different content by now.
                // An absent saved copy must stay unavailable.
                Some(dir) => ["png", "jpg", "webp", "gif"].into_iter().find_map(|ext| {
                    let path = dir.join(format!("{stem}.{ext}"));
                    local_image(&path)
                }),
                None => local_image(Path::new(&image.local)),
            });
            let label = if let Some((ext, bytes)) = data {
                let path = self.folder.join(format!("{stem}.{ext}"));
                let file = runtime::stage_private(&path, bytes)?.into_temp_path();
                let label = path.display().to_string();
                self.staged.push((file, path));
                label
            } else {
                "вложение недоступно".to_owned()
            };
            let token = format!("[Image #{}]", i + 1);
            let reference = format!("[Image #{}: {label}]", i + 1);
            if text.contains(&token) {
                text = text.replacen(&token, &reference, 1);
            } else {
                prefix.push_str(&reference);
                prefix.push('\n');
            }
        }
        if !prefix.is_empty() {
            text = format!("{prefix}\n{text}").trim().into();
        }
        self.turns.push(Turn {
            role: msg.role,
            text,
        });
        Ok(())
    }
    pub fn finish(mut self) -> Result<(Vec<Turn>, Images)> {
        self.flush()?;
        Ok((self.turns, self.staged))
    }
}
