//! Match new events to the active, root CLI conversation in this directory.
//! Never use a message string, an old limit, or a background task as a signal.
use super::model::Choice;
use crate::{
    activity::{self, Lease},
    history, operations,
    profiles::Profile,
    runtime::{self, now},
    sessions::{self, Conversation},
};
use anyhow::Result;
use chrono::DateTime;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process,
};

fn timestamp(v: &Value) -> Option<f64> {
    let dt = DateTime::parse_from_rfc3339(v.as_str()?.trim()).ok()?;
    Some(dt.timestamp_millis() as f64 / 1000.)
}
fn owners(locks: &Path) -> HashMap<String, Value> {
    runtime::read_small(&locks.join(".session-owners"), 4 * 1024 * 1024)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
fn remember(locks: &Path, id: &str) -> Result<()> {
    let _guard = runtime::mutex(locks, ".owners.lock")?;
    let mut recent = owners(locks);
    let ts = now();
    recent.retain(|_, v| v["ts"].as_f64().is_some_and(|n| ts - n < 86400.));
    recent.insert(id.into(), json!({"pid":process::id(),"ts":ts}));
    runtime::write_private(&locks.join(".session-owners"), serde_json::to_vec(&recent)?)
}

#[derive(Default, Debug)]
pub struct Events {
    pub limit: bool,
    choice: Option<Choice>,
    pub user: bool,
    parent: Option<String>,
    pub turn: bool,
    pub resumed: bool,
}
impl Events {
    fn add(&mut self, record: &Value, start: f64, work: &mut operations::Operations) {
        if !record["timestamp"].is_null()
            && !timestamp(&record["timestamp"]).is_some_and(|n| n >= start - 2.)
        {
            return;
        }
        if let Some(choice) = Choice::from_record(record) {
            self.choice = Some(choice);
        }
        work.observe(record);
        if let Some((text, _)) = history::user_input(record) {
            if !self.user {
                self.parent = sessions::parent(&text);
            }
            self.user = true;
            self.turn = true;
            self.limit = false;
        } else if record["type"] == "event_msg" && record["payload"]["type"] == "task_started" {
            self.turn = true;
            self.limit = false;
        } else if operations::limit(record) {
            self.limit = true;
        } else if operations::resumed(record) {
            self.resumed = true;
        }
    }
    fn read(
        path: &Path,
        offset: &mut u64,
        start: f64,
        finished: bool,
        work: &mut operations::Operations,
    ) -> io::Result<Self> {
        let mut log = sessions::open_log(path)?;
        log.seek(SeekFrom::Start(*offset))?;
        let mut result = Events::default();
        let mut buf = vec![];
        loop {
            let n = sessions::line(&mut log, &mut buf, sessions::RECORD_LIMIT)?;
            if n == 0 {
                break;
            }
            // Keep the start of an unfinished record for the next read.
            if !finished && !buf.is_empty() && buf.last() != Some(&b'\n') {
                break;
            }
            *offset += n as u64;
            if let Ok(record) = serde_json::from_slice::<Value>(&buf) {
                result.add(&record, start, work);
            }
        }
        Ok(result)
    }
}

struct FileState {
    ino: u64,
    len: u64,
    offset: u64,
}
impl FileState {
    fn snapshot(m: &fs::Metadata) -> Self {
        Self {
            ino: m.ino(),
            len: m.len(),
            offset: m.len(),
        }
    }
}

pub struct Watch<'a> {
    profile: &'a Profile,
    cwd: &'a Path,
    locks: &'a Path,
    source: Option<&'a str>,
    lease: &'a Lease,
    start: f64,
    files: HashMap<PathBuf, FileState>,
    ignored: HashSet<String>,
    writer: bool,
    pub tracked: Option<Conversation>,
    pub switched: bool,
    pub saw_user: bool,
    pub choice: Option<Choice>,
    pub fresh: bool,
    pub work: operations::Operations,
}

impl<'a> Watch<'a> {
    pub fn begin(
        profile: &'a Profile,
        cwd: &'a Path,
        locks: &'a Path,
        lease: &'a Lease,
        source: Option<&'a str>,
        native: Option<&Conversation>,
    ) -> Result<Self> {
        let files: HashMap<_, _> = sessions::rollouts(&profile.dir, None, 0.)
            .into_iter()
            .map(|(path, m)| (path, FileState::snapshot(&m)))
            .collect();
        let start = now();
        let mut tracked = native.cloned();
        if let Some(item) = &mut tracked {
            let mut file = sessions::open_log(&item.path)?;
            if !files.contains_key(&item.path)
                || !sessions::read_meta(&mut file, false)
                    .is_some_and(|(id, dir, _)| id == item.id && dir == cwd)
            {
                invalid!("The conversation changed before it could be opened.")
            }
            item.modified = start;
        }
        let ignored = activity::open(&activity::entries(locks, false));
        let watch = Self {
            profile,
            cwd,
            locks,
            source,
            lease,
            start,
            files,
            ignored,
            tracked,
            writer: false,
            switched: false,
            saw_user: false,
            choice: None,
            fresh: false,
            work: operations::Operations::default(),
        };
        watch.publish()?;
        Ok(watch)
    }
    fn publish(&self) -> Result<()> {
        let session = self.tracked.as_ref();
        self.lease.publish(json!({"account":self.profile.name,"profile_dir":self.profile.dir,
            "cwd":self.cwd,"session_id":session.map(|r|&r.id),"rollout_path":session.map(|r|&r.path),"source_session_id":self.source}))?;
        if let Some(item) = session {
            let _ = remember(self.locks, &item.id);
        }
        Ok(())
    }
    fn writer(&self, id: &str) -> bool {
        self.profile
            .dir
            .join("thread-writer-locks")
            .join(format!("{id}.lock"))
            .is_file()
    }
    fn discover(&mut self, finished: bool) -> Result<()> {
        if let Some(row) = &self.tracked {
            self.writer |= self.writer(&row.id);
            if let Ok(m) = row.path.symlink_metadata()
                && let Some(old) = self.files.get_mut(&row.path)
            {
                row_check(old, &m)?;
                let modified = sessions::modified(&m);
                old.len = m.len();
                let item = self.tracked.as_mut().unwrap();
                item.modified = item.modified.max(modified);
            }
        }
        let mut candidate = None;
        let mut newest = self
            .tracked
            .as_ref()
            .map_or(self.start - 2., |r| r.modified);
        let mut blocked = None;
        for (path, m) in sessions::rollouts(&self.profile.dir, None, self.start - 2.) {
            if self.tracked.as_ref().is_some_and(|r| r.path == path) {
                continue;
            }
            let previous = self.files.get(&path);
            let old = previous.is_some();
            let mut offset = previous.map_or(0, |s| s.len);
            if m.len() <= offset || previous.is_some_and(|s| s.ino != m.ino()) {
                continue;
            }
            let Some((id, dir, meta)) = sessions::open_log(&path)
                .ok()
                .and_then(|mut f| sessions::metadata(&mut f, true))
            else {
                continue;
            };
            if dir != self.cwd || !sessions::matches_file(&path, &id) {
                continue;
            }
            let locked = blocked.get_or_insert_with(|| {
                let entries = activity::entries(self.locks, false);
                self.ignored.extend(activity::open(&entries));
                self.ignored
                    .extend(owners(self.locks).into_iter().filter_map(|(key, value)| {
                        let pid = value["pid"].as_u64()?;
                        (pid > 0
                            && pid != process::id() as u64
                            && value["ts"].as_f64()? >= self.start - 2.)
                            .then_some(key)
                    }));
                entries
            });
            if self.ignored.contains(&id) || locked.iter().any(|e| e.rollout == path) {
                continue;
            }
            let modified = sessions::modified(&m);
            if modified <= newest {
                continue;
            }
            if old {
                let events = Events::read(
                    &path,
                    &mut offset,
                    self.start.max(newest - 0.5),
                    finished,
                    &mut operations::Operations::default(),
                )?;
                if !events.turn {
                    continue;
                }
            } else if timestamp(&meta["timestamp"]).is_some_and(|n| n < self.start - 2.) {
                continue;
            }
            if !finished && self.writer && !self.writer(&id) {
                continue;
            }
            newest = modified;
            self.files.entry(path.clone()).or_insert(FileState {
                ino: m.ino(),
                len: m.len(),
                offset: 0,
            });
            self.fresh = !old;
            candidate = Some(Conversation {
                id,
                account: self.profile.name.clone(),
                cwd: dir,
                path,
                title: String::new(),
                chain: Default::default(),
                modified,
                non_interactive: meta["source"] == "exec",
                parent: None,
            });
        }
        if let Some(row) = candidate {
            self.writer |= self.writer(&row.id);
            self.switched |= self.tracked.is_some();
            self.tracked = Some(row);
            self.work = operations::Operations::default();
            self.saw_user = false;
            self.choice = None;
            self.publish()?;
        }
        Ok(())
    }
    pub fn poll(&mut self, finished: bool) -> Result<Events> {
        self.discover(finished)?;
        self.read(finished)
    }
    pub fn read(&mut self, finished: bool) -> Result<Events> {
        let Some(item) = &self.tracked else {
            return Ok(Events::default());
        };
        let state = self.files.get_mut(&item.path).unwrap();
        let m = item.path.symlink_metadata()?;
        row_check(state, &m)?;
        if m.len() == state.offset {
            return Ok(Events::default());
        }
        let mut events = Events::read(
            &item.path,
            &mut state.offset,
            self.start,
            finished,
            &mut self.work,
        )?;
        if events.user && !self.saw_user && self.fresh {
            self.tracked.as_mut().unwrap().parent = events.parent.clone();
        }
        if events.choice.is_some() {
            self.choice = events.choice.take();
        }
        self.saw_user |= events.user;
        Ok(events)
    }
}
fn row_check(old: &FileState, m: &fs::Metadata) -> Result<()> {
    anyhow::ensure!(
        m.is_file() && old.ino == m.ino() && m.len() >= old.offset,
        "Local conversation changed."
    );
    Ok(())
}
