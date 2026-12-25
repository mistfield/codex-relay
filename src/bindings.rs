//! Optional long-lived workspace reservations for non-interactive clients.
//! The binding stores no credentials or prompts. The usual PID lease still
//! protects each running client, including from a second client in this folder.
use crate::{
    App,
    activity::{self, Busy, Preference},
    config,
    probe::{self, Inventory, State},
    runtime::{self, now},
    sessions,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

const FILE: &str = ".workspace-bindings.json";
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
struct Binding {
    account: String,
    // A crash between publishing the reservation and the caller's own
    // checkpoint must not look like an arbitrary account change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    previous: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    cooling: BTreeMap<String, f64>,
    #[serde(default)]
    exhausted_until: f64,
}
type Registry = BTreeMap<PathBuf, Binding>;

fn omit_held(entries: &Registry, busy: &mut Busy, owner: Option<(&Path, &str)>) {
    let ts = now();
    for (cwd, item) in entries {
        if owner != Some((cwd, item.account.as_str())) {
            busy.entry(item.account.clone())
                .or_insert_with(|| "bound".into());
        }
        for (name, until) in &item.cooling {
            if *until > ts {
                busy.entry(name.clone()).or_insert_with(|| "limit".into());
            }
        }
    }
}

fn read(app: &App) -> Result<Registry> {
    let bytes = match runtime::read_small(&app.locks.join(FILE), 1024 * 1024) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Registry::new()),
        Err(e) => return Err(e.into()),
    };
    let entries: Registry = serde_json::from_slice(&bytes)?;
    let mut seen = HashSet::new();
    for (cwd, item) in &entries {
        ensure!(
            cwd.is_absolute() && config::name(&item.account) && seen.insert(&item.account),
            "Invalid Relay workspace reservation."
        );
    }
    Ok(entries)
}

fn save(app: &App, entries: &Registry) -> Result<()> {
    let file = app.locks.join(FILE);
    if entries.is_empty() {
        return Ok(runtime::remove(&file)?);
    }
    runtime::write_private(&file, serde_json::to_vec(entries)?)
}

/// A caller may ignore only its own reservation, never a live process.
pub fn protect(app: &App, busy: &mut Busy, owner: Option<(&Path, &str)>) -> Result<()> {
    let entries = read(app)?;
    if let Some((cwd, name)) = owner {
        ensure!(
            entries
                .get(cwd)
                .is_some_and(|b| b.account == name && b.exhausted_until <= now()),
            "Workspace reservation changed. Run codex-relay account bind again."
        );
    }
    omit_held(&entries, busy, owner);
    Ok(())
}

pub fn client_limit(app: &App, cwd: &Path, name: &str) -> Result<()> {
    // Only the watchdog's structured usage_limit_exceeded for this run can
    // set this short hold. The rate-limit endpoint can lag behind the CLI.
    let _lock = runtime::mutex(&app.locks, ".select.lock")?;
    let mut entries = read(app)?;
    if let Some(item) = entries.get_mut(cwd).filter(|b| b.account == name) {
        item.exhausted_until = now() + 120.;
        save(app, &entries)?;
    }
    Ok(())
}

pub fn session(
    profile: &crate::profiles::Profile,
    cwd: &Path,
    id: &str,
) -> Option<sessions::Conversation> {
    let files = sessions::rollouts(&profile.dir, Some(id), 0.);
    let [(path, stat)] = files.as_slice() else {
        return None;
    };
    let (found, folder, meta) = sessions::metadata(&mut sessions::open_log(path).ok()?, false)?;
    (found == id && folder == cwd && meta["source"] == "exec").then(|| sessions::Conversation {
        id: found,
        account: profile.name.clone(),
        cwd: folder,
        path: path.clone(),
        non_interactive: true,
        title: String::new(),
        parent: None,
        chain: Default::default(),
        modified: sessions::modified(stat),
    })
}

fn bind(app: &App, cwd: &Path, expected: Option<&str>, released: bool) -> Result<Value> {
    let before = read(app)?;
    let held = before.get(cwd);
    let current = held.map(|b| b.account.as_str());
    let waiting = |reason: &str| Ok(json!({"status": reason, "account": current}));
    if expected.is_some() && current.is_none() && !released {
        return waiting("unbound");
    }
    if !released
        && expected.is_some()
        && expected != current
        && held.and_then(|b| b.previous.as_deref()) != expected
    {
        return waiting("conflict");
    }
    if expected.is_some() && current.is_some() && expected != current && !app.config.share_history {
        return waiting("private");
    }
    // After an explicit release we can still resume on the same account
    // when sharing is disabled. Never send the old history to another one.
    let pin = if released && !app.config.share_history {
        expected.unwrap_or_default()
    } else {
        ""
    };
    let catalog = app.catalog()?;
    let inventory = Inventory::get(app, &catalog);
    let entries = activity::entries(&app.locks, false);
    let external = activity::outside(app, &catalog, true)?;
    let (mut busy, _) = activity::occupancy(app, &catalog, &entries, &external);
    let cancel = AtomicBool::new(false);
    if let Some(held) = held {
        let Some(profile) = catalog
            .iter()
            .find(|p| p.name == held.account && p.exists())
        else {
            return waiting("missing");
        };
        if busy.contains_key(&held.account) {
            return waiting("busy");
        }
        if held.exhausted_until <= now() {
            let mut row = probe::inspect(&app.binary, profile, true, &cancel);
            if row.status.retry() {
                // A single failed rate-limit RPC should not put an otherwise
                // healthy conversation to sleep for an entire bot poll.
                runtime::check()?;
                row = probe::inspect(&app.binary, profile, true, &cancel);
            }
            if row.verified() {
                // The actual --bound exec rechecks the reservation and the
                // process lease atomically before starting the client.
                return Ok(json!({"status":"ready","account":current,"previous":held.previous}));
            }
            if !matches!(row.status, State::HourLimit | State::WeekLimit) {
                return waiting("unknown");
            }
        }
        if !app.config.share_history {
            return waiting("private");
        }
    }
    omit_held(&before, &mut busy, None);
    let mut omit: HashSet<_> = busy.into_keys().collect();
    if !pin.is_empty() {
        omit.extend(
            catalog
                .iter()
                .filter(|p| p.name != pin)
                .map(|p| p.name.clone()),
        );
    }
    let rows = probe::collect(app, &catalog, &omit, true, &cancel, |_| {});
    runtime::check()?;
    let external = activity::outside(app, &catalog, true)?;
    let _lock = runtime::mutex(&app.locks, ".select.lock")?;
    runtime::check()?;
    let mut entries = read(app)?;
    if entries.get(cwd) != held || inventory.changed(app) {
        return waiting("busy");
    }
    let leases = activity::entries(&app.locks, true);
    let mut occupancy = activity::occupancy(app, &catalog, &leases, &external);
    if current.is_some_and(|name| occupancy.0.contains_key(name)) {
        return waiting("busy");
    }
    omit_held(&entries, &mut occupancy.0, None);
    // Honour earlier waiting windows as well as active clients. Do not
    // consume a future reservation while another launcher is between probes.
    let ahead = activity::ahead(&leases, f64::INFINITY);
    let preference = Preference {
        pin,
        transfer: held.is_some(),
        ..Default::default()
    };
    let live = activity::available(&rows, occupancy, &ahead, &HashSet::new(), preference);
    let Some(name) = live.ready.iter().find(|name| {
        !live.reserved.contains(*name)
            && !ahead
                .iter()
                .any(|w| &w.pinned == *name || &w.reserved == *name)
    }) else {
        return waiting("no_free");
    };
    let previous = if released { None } else { expected.or(current) };
    let mut cooling = held.map(|b| b.cooling.clone()).unwrap_or_default();
    cooling.retain(|_, until| *until > now());
    if let Some(b) = held.filter(|b| b.exhausted_until > now()) {
        cooling.insert(b.account.clone(), b.exhausted_until);
    }
    entries.insert(
        cwd.to_owned(),
        Binding {
            account: name.clone(),
            cooling,
            previous: previous.map(str::to_owned),
            exhausted_until: 0.,
        },
    );
    save(app, &entries)?;
    Ok(json!({"status":"ready","account":name,"previous":previous}))
}

pub fn manage(app: &App, action: &str, args: &[String]) -> Result<i32> {
    let cwd = std::env::current_dir()?.canonicalize()?;
    let result = match (action, args) {
        ("bind", []) => bind(app, &cwd, None, false)?,
        ("bind", [name]) if config::name(name) => bind(app, &cwd, Some(name), false)?,
        ("bind", [flag, name]) if flag == "--released" && config::name(name) => {
            bind(app, &cwd, Some(name), true)?
        }
        ("bindings", []) => serde_json::to_value(read(app)?)?,
        ("unbind", []) => {
            let _lock = runtime::mutex(&app.locks, ".select.lock")?;
            let mut entries = read(app)?;
            if let Some(old) = entries.remove(&cwd) {
                ensure!(
                    !activity::entries(&app.locks, true)
                        .iter()
                        .any(|e| e.account == old.account),
                    "This workspace is still running."
                );
                save(app, &entries)?;
            }
            json!({"status":"released"})
        }
        _ => invalid!("Usage: codex-relay account bind [previous-account] | unbind | bindings"),
    };
    writeln!(io::stdout(), "{result}")?;
    Ok(0)
}
