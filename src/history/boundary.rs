//! A continuation sees the same log prefixes and local images as its parent.
//! The private index contains offsets and change detectors, never message text.
use super::{Document, Parent};
use crate::{runtime, sessions};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

const INDEX: &str = "sources-v1.json";

#[derive(Serialize, Deserialize)]
pub(super) struct Boundary {
    pub id: String,
    pub end: u64,
    pub revision: u64,
}

pub(super) fn save(folder: &Path, newest_first: &[Document]) -> Result<()> {
    let index: Vec<_> = newest_first.iter().map(|doc| &doc.boundary).collect();
    runtime::write_private(&folder.join(INDEX), serde_json::to_vec(&index)?)
}

pub(super) struct Saved {
    pub note: PathBuf,
    pub depth: usize,
    sources: HashMap<String, Boundary>,
}

impl Saved {
    // The caller has already validated the note's location, ID and project.
    // Older Relay versions have only the note. Refer to it directly rather
    // than guessing the old boundary from the current length of the log.
    pub fn open(note: PathBuf, parent: &Parent, depth: usize) -> Self {
        let sources = runtime::read_small(&note.with_file_name(INDEX), 1024 * 1024)
            .ok()
            .and_then(|data| serde_json::from_slice::<Vec<Boundary>>(&data).ok())
            .filter(|v| {
                v.first().is_some_and(|b| b.id == parent.id)
                    && v.iter().all(|b| sessions::is_id(&b.id) && b.end > 0)
            })
            .unwrap_or_default()
            .into_iter()
            .map(|b| (b.id.clone(), b))
            .collect();
        Self {
            note,
            depth,
            sources,
        }
    }

    pub fn source(&self, id: &str) -> Option<(&Boundary, &Path)> {
        Some((self.sources.get(id)?, self.note.parent()?))
    }
}
