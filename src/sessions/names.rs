//! Relay names are independent of account numbers, native titles and file mtimes.
//! A user-chosen name is a private, replaceable label for one chain of chats.
use super::{Conversation, is_id};
use crate::{runtime, ui};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Debug, Default)]
pub struct Chain {
    pub root: String,
    pub name: String,
    pub part: usize,
    pub last: usize,
    pub accounts: Arc<str>,
    pub aliases: Vec<String>,
    pub custom: bool,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default)]
struct Label {
    name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    aliases: Vec<String>,
    // A handoff can outlive the profile in the middle of the chain.
    #[serde(skip_serializing_if = "Option::is_none")]
    first: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    root: Option<String>,
}

fn path(base: &Path, root: &str) -> PathBuf {
    base.join(".relay-titles").join(format!("{root}.json"))
}

fn load(base: &Path, root: &str) -> Label {
    if !base
        .join(".relay-titles")
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir())
    {
        return Label::default();
    }
    runtime::read_small(&path(base, root), 16384)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn clean_name(s: &str) -> String {
    ui::clean(s)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn numbered(title: &str) -> Option<(&str, usize)> {
    let (name, suffix) = title.rsplit_once(" #")?;
    let part = suffix.parse().ok()?;
    (!name.is_empty() && (1..=1_000_000).contains(&part)).then_some((name, part))
}

fn boilerplate(s: &str) -> bool {
    let lower = s.to_lowercase();
    s.is_empty()
        || [
            "продолжи сесси",
            "продолжить сесси",
            "продолжи работу сесси",
            "продолжи диалог",
            "продолжи 0",
            "continue session",
            "continue the session",
            "conversation ",
        ]
        .iter()
        .any(|p| lower.starts_with(p))
}

impl Chain {
    pub fn display(&self) -> String {
        format!("{} #{}", self.name, self.part)
    }

    pub fn reusable(&self) -> bool {
        self.custom
            || (!boilerplate(&self.name)
                && self.name.chars().any(|c| c.is_ascii_alphabetic())
                && !self
                    .name
                    .chars()
                    .any(|c| c.is_alphabetic() && !c.is_ascii())
                && self.name.chars().count() <= 100)
    }

    pub fn rename(&self, base: &Path, name: &str) -> Result<()> {
        ensure!(is_id(&self.root), "Missing conversation ID.");
        let name = clean_name(name);
        ensure!(name.chars().count() <= 100, "Use at most 100 characters.");
        let mut label = load(base, &self.root);
        label.name = numbered(&name)
            .filter(|(_, n)| *n == self.part)
            .map_or(name.clone(), |(stem, _)| stem.to_owned());
        let dest = path(base, &self.root);
        runtime::private_dir(dest.parent().unwrap())?;
        if label.name.is_empty()
            && label.aliases.is_empty()
            && label.first.is_none()
            && label.root.is_none()
        {
            runtime::remove(&dest)?;
        } else {
            let data = serde_json::to_vec(&label)?;
            ensure!(data.len() <= 16384, "Name file too large.");
            runtime::write_private(&dest, data)?;
        }
        Ok(())
    }

    pub fn remember(base: &Path, id: &str, root: &str, part: usize) -> Result<()> {
        ensure!(
            is_id(id) && is_id(root) && id != root,
            "Invalid conversation link."
        );
        let mut label = load(base, id);
        label.root = Some(root.to_owned());
        label.first = Some(part);
        runtime::write_private(&path(base, id), serde_json::to_vec(&label)?)
    }
}

// Codex creates time-ordered UUIDs. Place ancestors first even for imported
// older IDs. Resuming or touching an old file never renumbers the later chats.
// A second continuation from the same chat gets its own number in this chain.
fn groups(rows: &[Conversation], labels: &[Label]) -> Vec<Vec<usize>> {
    let indices: HashMap<_, _> = rows.iter().enumerate().map(|(i, r)| (&r.id, i)).collect();
    let mut order: Vec<_> = (0..rows.len()).collect();
    order.sort_unstable_by_key(|&i| &rows[i].id);
    let mut placed = vec![None; rows.len()];
    let mut groups: Vec<Vec<usize>> = vec![];
    for mut i in order {
        let mut path = vec![];
        let mut seen = HashSet::new();
        let group = loop {
            if let Some(n) = placed[i] {
                break n;
            }
            let row = &rows[i];
            if !seen.insert(i) {
                break groups.len();
            }
            path.push(i);
            // Use a saved root only to bridge a missing link in the picker.
            // History transfer always follows the actual conversation.
            let parent = row.parent.as_ref().and_then(|id| {
                indices
                    .get(id)
                    .or_else(|| labels[i].root.as_ref().and_then(|id| indices.get(id)))
            });
            match parent {
                Some(&parent) if rows[parent].cwd == row.cwd => i = parent,
                _ => break groups.len(),
            }
        };
        if group == groups.len() {
            groups.push(vec![]);
        }
        for k in path.into_iter().rev() {
            placed[k] = Some(group);
            groups[group].push(k);
        }
    }
    groups
}

pub(super) fn assign(base: &Path, rows: &mut [Conversation]) {
    let labels: Vec<_> = rows.iter().map(|r| load(base, &r.id)).collect();
    for group in groups(rows, &labels) {
        let root = &rows[group[0]];
        let id = root.id.clone();
        let label = &labels[group[0]];
        let mut last = if root.parent.is_some() {
            numbered(&root.title).map_or(1, |(_, n)| n.saturating_sub(1))
        } else {
            0
        };
        let parts: Vec<_> = group
            .iter()
            .map(|&k| {
                last += 1;
                if rows[k].parent.is_some()
                    && let Some(n) = labels[k].first.filter(|n| (1..=1_000_000).contains(n))
                {
                    last = last.max(n);
                }
                (k, last)
            })
            .collect();
        let mut aliases = label.aliases.clone();
        // Propagate the searchable topic, never the root's part number.
        for name in root.chain.aliases.iter().chain([&root.title]) {
            let stem = numbered(name)
                .filter(|(_, n)| *n == parts[0].1)
                .map_or(name.as_str(), |(stem, _)| stem);
            aliases.push(stem.to_owned());
        }
        let mut name = clean_name(&label.name);
        let custom = !name.is_empty();
        if !custom {
            // Prefer an explicit numbered name, including one recovered by a
            // later chat after a limit interrupted the first naming attempt.
            name = parts
                .iter()
                .find_map(|&(k, part)| {
                    let (title, n) = numbered(&rows[k].title)?;
                    (n == part && !boilerplate(title)).then(|| title.to_owned())
                })
                .unwrap_or_else(|| {
                    if root.parent.is_some() && boilerplate(&root.title) {
                        format!("Conversation {}", &id[..8])
                    } else {
                        root.title.clone()
                    }
                });
        }
        let mut route = vec![];
        let mut previous_part = 0;
        for &(k, part) in &parts {
            if part > previous_part + 1 {
                route.push("…");
            }
            route.push(rows[k].account.as_str());
            previous_part = part;
        }
        let accounts: Arc<str> = route.join(" → ").into();
        for (k, part) in parts {
            let row = &mut rows[k];
            let mut previous = std::mem::take(&mut row.chain.aliases);
            previous.extend(aliases.iter().cloned());
            previous.sort_unstable();
            previous.dedup();
            row.chain = Chain {
                root: id.clone(),
                name: name.clone(),
                part,
                last,
                accounts: accounts.clone(),
                aliases: previous,
                custom,
            };
        }
    }
}

// Exact numbered names identify a single part. A bare chain name selects its
// highest numbered part only if all matches belong to the same chain.
pub(super) fn matching(rows: Vec<Conversation>, identity: &str) -> Vec<Conversation> {
    let q = identity.to_lowercase();
    let exact = rows.iter().any(|r| r.chain.display().to_lowercase() == q);
    let current = rows.iter().any(|r| r.chain.name.to_lowercase() == q);
    let mut found: Vec<_> = rows
        .into_iter()
        .filter(|r| {
            if exact {
                r.chain.display().to_lowercase() == q
            } else if current {
                r.chain.name.to_lowercase() == q
            } else {
                r.title.to_lowercase() == q || r.chain.aliases.iter().any(|s| s.to_lowercase() == q)
            }
        })
        .collect();
    if let Some(first) = found.first()
        && found.iter().all(|r| r.chain.root == first.chain.root)
    {
        found.sort_unstable_by_key(|r| std::cmp::Reverse(r.chain.part));
        found.truncate(1);
    }
    found
}
