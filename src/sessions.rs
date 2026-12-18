//! Read local conversation metadata without opening the full dialogue.
//! The index is a convenience. A native rollout file is the source of truth.
use crate::{
    App, activity,
    args::{Client, Local},
    profiles::Profile,
    runtime, ui,
};
use anyhow::Result;
use regex::Regex;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
    time::Duration,
};

pub const RECORD_LIMIT: u64 = 32 * 1024 * 1024;
pub const UUID: &str = r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";
pub fn is_id(s: &str) -> bool {
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(&format!("(?i)^{UUID}$")).unwrap());
    s.len() == 36 && ID.is_match(s)
}
pub fn parent(text: &str) -> Option<String> {
    static LINK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"(?i)^(?:продолжи (?:работу )?сесси[юи]|continue (?:the )?session)\s*({UUID})(?:[\s.(,]|$)")).unwrap()
    });
    LINK.captures(text.trim())
        .map(|m| m[1].to_ascii_lowercase())
}

#[derive(Clone, Debug)]
pub struct Conversation {
    pub id: String,
    pub account: String,
    pub path: PathBuf,
    pub cwd: PathBuf,
    pub title: String,
    pub modified: f64,
    pub parent: Option<String>,
}
pub fn open_log(path: &Path) -> io::Result<BufReader<File>> {
    let file = OpenOptions::new()
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .read(true)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("Not a regular file"));
    }
    Ok(BufReader::new(file))
}
/// Skip oversized records without growing the buffer. Returns zero at EOF.
pub fn line(reader: &mut impl BufRead, buf: &mut Vec<u8>, max: u64) -> io::Result<usize> {
    buf.clear();
    let n = reader.by_ref().take(max).read_until(b'\n', buf)?;
    if n as u64 == max && buf.last() != Some(&b'\n') {
        buf.clear();
        return Ok(n + reader.skip_until(b'\n')?);
    }
    Ok(n)
}
pub fn read_meta(reader: &mut impl BufRead, watch: bool) -> Option<(String, PathBuf, String)> {
    let (id, cwd, m) = metadata(reader, watch)?;
    Some((id, cwd, title(&m["title"])))
}
pub fn metadata(reader: &mut impl BufRead, watch: bool) -> Option<(String, PathBuf, Value)> {
    let mut first = vec![];
    line(reader, &mut first, 4 * 1024 * 1024).ok()?;
    let obj: Value = serde_json::from_slice(&first).ok()?;
    let m = &obj["payload"];
    if obj["type"] != "session_meta"
        || !m["parent_thread_id"].is_null()
        || m["source"].is_object()
        || !(m["thread_source"].is_null() || m["thread_source"] == "user")
        || watch && m["originator"] == "Codex Desktop"
    {
        return None;
    }
    let id = m["session_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| m["id"].as_str())?;
    let cwd = Path::new(m["cwd"].as_str()?);
    if !is_id(id) || !cwd.is_absolute() {
        return None;
    }
    Some((
        id.to_ascii_lowercase(),
        runtime::resolve(cwd, Path::new("/")),
        m.clone(),
    ))
}
pub fn matches_file(path: &Path, id: &str) -> bool {
    path.file_name().and_then(|s| s.to_str()).is_some_and(|n| {
        n.starts_with("rollout-") && n.to_ascii_lowercase().ends_with(&format!("-{id}.jsonl"))
    })
}
fn title(value: &Value) -> String {
    let Some(raw) = value.as_str() else {
        return String::new();
    };
    ui::clean(&raw.split_whitespace().collect::<Vec<_>>().join(" "))
        .chars()
        .take(500)
        .collect()
}
fn titles(profile: &Path) -> HashMap<String, String> {
    let mut names = HashMap::new();
    if let Ok(mut r) = open_log(&profile.join("session_index.jsonl")) {
        let mut buf = vec![];
        while let Ok(1..) = line(&mut r, &mut buf, 1024 * 1024) {
            if let Ok(obj) = serde_json::from_slice::<Value>(&buf)
                && let Some(id) = obj["id"].as_str().filter(|s| is_id(s))
            {
                let name = title(&obj["thread_name"]);
                if !name.is_empty() {
                    names.insert(id.to_ascii_lowercase(), name);
                }
            }
        }
    }
    names
}

// Truncated continuation titles may omit part of the original ID. Ask the
// system SQLite client only for the short prefix of these specific messages.
fn parents(dir: &Path, items: &mut [Conversation]) {
    let ids: Vec<_> = items
        .iter()
        .filter(|r| {
            let name = r.title.to_lowercase();
            r.parent.is_none()
                && [
                    "продолжи сесси",
                    "продолжи работу сесси",
                    "continue session",
                    "continue the session",
                ]
                .iter()
                .any(|s| name.starts_with(s))
        })
        .map(|r| r.id.clone())
        .collect();
    if ids.is_empty() {
        return;
    }
    let Ok(files) = fs::read_dir(dir) else { return };
    let mut dbs: Vec<_> = files
        .flatten()
        .filter(|f| f.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|f| {
            f.file_name()
                .to_str()?
                .strip_prefix("state_")?
                .strip_suffix(".sqlite")?
                .parse::<u64>()
                .ok()
                .map(|n| (n, f.path()))
        })
        .collect();
    dbs.sort_unstable_by(|a, b| b.cmp(a));
    for (_, path) in dbs {
        let mut links = HashMap::new();
        for chunk in ids.chunks(300) {
            // Each ID has passed is_id() and contains only hex digits and dashes.
            let sql = format!(
                "SELECT id,substr(first_user_message,1,256) AS prefix FROM threads WHERE id IN ('{}')",
                chunk.join("','")
            );
            let mut sqlite = Command::new("/usr/bin/sqlite3");
            sqlite
                .args(["-init", "/dev/null", "-batch", "-readonly", "-json"])
                .arg(&path)
                .arg(sql);
            if let Ok((0, output)) = runtime::capture(&mut sqlite, Duration::from_secs(2))
                && let Ok(records) = serde_json::from_str::<Vec<Value>>(&output)
            {
                for record in records {
                    if let (Some(id), Some(origin)) = (
                        record["id"].as_str(),
                        record["prefix"].as_str().and_then(parent),
                    ) {
                        links.insert(id.to_owned(), origin);
                    }
                }
            }
        }
        for row in &mut *items {
            if let Some(link) = links.remove(&row.id) {
                row.parent = Some(link);
            }
        }
        if items
            .iter()
            .any(|r| r.parent.is_some() && ids.contains(&r.id))
        {
            break;
        }
    }
}

pub fn modified(m: &fs::Metadata) -> f64 {
    m.mtime() as f64 + m.mtime_nsec() as f64 / 1e9
}

pub fn rollouts(profile: &Path, lookup: Option<&str>, since: f64) -> Vec<(PathBuf, fs::Metadata)> {
    let mut found = vec![];
    let root = profile.join("sessions");
    if !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        return found;
    }
    let mut stack = vec![(root, 0)];
    while let Some((dir, depth)) = stack.pop() {
        if runtime::signal() != 0 {
            break;
        }
        let Ok(contents) = fs::read_dir(dir) else {
            continue;
        };
        for item in contents.flatten() {
            let Ok(kind) = item.file_type() else { continue };
            if kind.is_dir() && depth < 8 {
                stack.push((item.path(), depth + 1));
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let file = item.file_name();
            let Some(name) = file.to_str() else { continue };
            if !name.starts_with("rollout-") || !name.ends_with(".jsonl") {
                continue;
            }
            if lookup.is_some_and(|id| !matches_file(&item.path(), id)) {
                continue;
            }
            if let Ok(m) = item.metadata()
                && modified(&m) >= since
            {
                found.push((item.path(), m));
            }
        }
    }
    found
}

pub fn list(
    catalog: &[Profile],
    project: Option<&Path>,
    pin: &str,
    lookup: Option<&str>,
) -> Vec<Conversation> {
    let mut rows = vec![];
    for profile in catalog {
        let start = rows.len();
        // ID lookups only need verified metadata. Avoid rereading the entire
        // title index of every profile at each step in a long continuation.
        let names = if lookup.is_none() {
            titles(&profile.dir)
        } else {
            HashMap::new()
        };
        for (path, m) in rollouts(&profile.dir, lookup, 0.) {
            let Some((id, cwd, meta)) = open_log(&path)
                .ok()
                .and_then(|mut r| read_meta(&mut r, false))
            else {
                continue;
            };
            if !matches_file(&path, &id) || project.is_some_and(|p| !cwd.starts_with(p)) {
                continue;
            }
            let title = names.get(&id).cloned().unwrap_or_else(|| {
                if meta.is_empty() {
                    format!("Conversation {}", &id[..8])
                } else {
                    meta
                }
            });
            rows.push(Conversation {
                id,
                cwd,
                account: profile.name.clone(),
                path,
                modified: modified(&m),
                parent: parent(&title),
                title,
            });
        }
        if lookup.is_none() {
            parents(&profile.dir, &mut rows[start..]);
        }
    }
    rows.sort_by(|a, b| b.modified.total_cmp(&a.modified).then(a.id.cmp(&b.id)));
    let mut latest = HashMap::new();
    for row in &rows {
        latest.entry(&row.id).or_insert(row);
    }
    let mut seen = HashSet::new();
    let mut output = vec![];
    for row in rows.iter().filter(|r| pin.is_empty() || r.account == pin) {
        if !seen.insert(&row.id) {
            continue;
        }
        let mut item = row.clone();
        if let Some(parent) = &item.parent {
            let mut origin = row;
            let mut visited = HashSet::new();
            while let Some(key) = &origin.parent
                && visited.insert(&origin.id)
                && let Some(other) = latest.get(key)
                && other.cwd == row.cwd
            {
                origin = other;
            }
            item.title = if origin.parent.is_some() {
                format!("Conversation {}", &parent[..8])
            } else {
                origin.title.clone()
            };
        }
        output.push(item);
    }
    output
}
/// Resolve a resume request before touching quotas, launch locks or power settings.
pub fn request(app: &App, local: &Local, cli: &Client) -> Result<Option<Conversation>> {
    if cli.cd.is_some() && cli.keys.contains("--all") {
        invalid!("Choose one project with --cd, or use --all to browse projects.")
    }
    if cli.requests.len() > 1 {
        invalid!("Quote the extra resume request as one message.")
    }
    let folder = cli.cd.as_deref().unwrap_or(&local.folder);
    let scope = (!cli.keys.contains("--all")).then_some(folder);
    let load = || Ok(list(&app.catalog()?, scope, &local.pin, None));
    let item = if let Some(identity) = cli.identity() {
        let mut rows = if let Some(id) = cli.id() {
            let dir = scope.filter(|_| local.explicit || cli.cd.is_some());
            let lookup = list(&app.catalog()?, dir, "", Some(&id));
            if lookup.is_empty() && dir.is_some() {
                invalid!(
                    "Conversation {} was not found in {}. Check the ID or open it from its own project.",
                    &id[..8],
                    app.config.label(folder)
                )
            }
            lookup
        } else {
            let title = identity.to_lowercase();
            load()?
                .into_iter()
                .filter(|r| r.title.to_lowercase() == title)
                .collect()
        };
        match rows.len() {
            0 => invalid!(
                "Conversation not found. Run resume without an ID to browse local history."
            ),
            1 => rows.pop().unwrap(),
            _ => invalid!("Several conversations match. Choose one from the resume menu."),
        }
    } else if cli.keys.contains("--last") {
        let Some(row) = load()?.into_iter().next() else {
            invalid!("No conversations found in this folder.")
        };
        row
    } else {
        let Some(row) = ui::picker::pick(app, scope, load)? else {
            return Ok(None);
        };
        row
    };
    if !item.cwd.is_dir() {
        invalid!("The original folder is unavailable: {}", item.cwd.display())
    }
    if cli.cd.is_some() && item.cwd != folder {
        invalid!("The requested --cd differs from the conversation's saved folder.")
    }
    if activity::open(&activity::entries(&app.locks, false)).contains(&item.id) {
        invalid!(
            "Conversation {} is already open on this Mac. Return to its window.",
            &item.id[..8]
        )
    }
    Ok(Some(item))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    const ID: &str = "01234567-89ab-cdef-0123-456789abcdef";
    #[test]
    fn ignore_helpers_and_check_ids() {
        let mut meta = json!({"id":ID,"thread_source":"user","cwd":"/work","source":"cli"});
        let parse = |m: &Value| {
            read_meta(
                &mut json!({"type":"session_meta","payload":m})
                    .to_string()
                    .as_bytes(),
                true,
            )
        };
        assert_eq!(parse(&meta).unwrap().0, ID);
        for (k, v) in [
            ("source", json!({"subagent":"test"})),
            ("id", json!("bad")),
            ("parent_thread_id", json!(ID)),
            ("originator", json!("Codex Desktop")),
            ("thread_source", json!("system")),
            ("cwd", json!(".")),
        ] {
            let mut other = meta.clone();
            other[k] = v;
            assert!(parse(&other).is_none());
        }
        meta["session_id"] = json!(ID.to_uppercase());
        assert_eq!(parse(&meta).unwrap().0, ID);
    }
    #[test]
    fn link_boundary() {
        for prefix in [
            "Продолжи сессию",
            "Продолжи работу сессии",
            "Continue the session",
        ] {
            assert_eq!(parent(&format!("{prefix} {ID} (log)")).as_deref(), Some(ID));
        }
        assert!(parent(&format!("continue session {ID}0")).is_none());
    }
    #[test]
    fn skip_oversize_without_losing_next_line() {
        let mut data = &b"123456789\nnext\n"[..];
        let mut buf = vec![];
        assert_eq!(line(&mut data, &mut buf, 6).unwrap(), 10);
        assert!(buf.is_empty());
        assert_eq!(line(&mut data, &mut buf, 6).unwrap(), 5);
        assert_eq!(buf, b"next\n");
    }
}
