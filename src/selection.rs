//! Inspect outside the mutex. Under the lock, recheck local state and publish
//! a single reservation. Network latency never locks out another window.
use crate::{
    App,
    activity::{self, Busy, Entry, Lease},
    probe::{self, Inventory, Row, State},
    profiles::{Profile, natural},
    runtime::{self, now},
    ui::{
        self, Key,
        status::{Status, TICK},
    },
};
use anyhow::{Result, ensure};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    io::{self, IsTerminal},
    path::Path,
    sync::{atomic::AtomicBool, mpsc},
    thread,
    time::{Duration, Instant},
};

pub struct Request<'a> {
    pub cwd: &'a Path,
    pub pin: &'a str,
    pub preferred: &'a str,
    pub source: Option<&'a str>,
    pub exhausted: &'a HashMap<String, f64>,
    pub continuing: bool,
}
fn check_open(request: &Request, entries: &[Entry]) -> Result<()> {
    if request
        .source
        .is_some_and(|id| activity::open(entries).contains(id))
    {
        invalid!("This conversation is already open. Return to its window.")
    }
    Ok(())
}

fn inspect(
    app: &App,
    catalog: &[Profile],
    inventory: &Inventory,
    request: &Request,
    mut omit: HashSet<String>,
    earlier: bool,
) -> Vec<Row> {
    let cancel = AtomicBool::new(false);
    let mut rows: Vec<_> = catalog
        .iter()
        .cloned()
        .map(|p| Row::new(p, State::Skipped))
        .collect();
    let mut checked = None;
    if !earlier {
        let first = if !request.pin.is_empty() {
            omit.extend(
                catalog
                    .iter()
                    .filter(|p| p.name != request.pin)
                    .map(|p| p.name.clone()),
            );
            Some(request.pin.to_owned())
        } else if !request.preferred.is_empty() {
            Some(request.preferred.to_owned())
        } else {
            probe::hints(app, catalog, inventory).and_then(|hints| {
                activity::ranked(&hints, &omit, now())
                    .first()
                    .map(|r| r.name().to_owned())
            })
        };
        if let Some(id) = first.filter(|id| !omit.contains(id))
            && let Some(i) = catalog.iter().position(|p| p.name == id)
        {
            rows[i] = probe::inspect(&app.binary, &catalog[i], true, &cancel);
            if rows[i].verified() {
                return rows;
            }
            checked = Some(i);
            omit.insert(id);
        }
    }
    if catalog.iter().any(|p| !omit.contains(&p.name)) {
        let mut collected = probe::collect(app, catalog, &omit, true, &cancel, |_| {});
        if let Some(i) = checked {
            collected[i] = rows.swap_remove(i);
        }
        rows = collected;
    }
    if !rows.iter().any(Row::verified) {
        let retry: Vec<_> = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.status.retry())
            .map(|(i, _)| i)
            .take(3)
            .collect();
        if !retry.is_empty() {
            probe::refresh(&app.binary, &mut rows, &retry, true, &cancel, |_| {});
        }
    }
    rows
}

fn checking<T: Send>(hud: &mut Status, run: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    if !hud.enabled {
        return run();
    }
    // Skip the flash for very fast commands, continue an already-visible frame.
    let mut delay = if hud.visible() {
        hud.checking();
        TICK
    } else {
        Duration::from_millis(150)
    };
    thread::scope(|scope| -> Result<T> {
        let (tx, rx) = mpsc::channel();
        scope.spawn(move || {
            let _ = tx.send(run());
        });
        loop {
            match rx.recv_timeout(delay) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    runtime::check()?;
                    hud.checking();
                    delay = TICK;
                }
                Err(_) => anyhow::bail!("Account check interrupted."),
            }
        }
    })
}

fn consent(hud: &mut Status, pin: &str) -> Result<bool> {
    hud.close();
    let message = if pin.is_empty() {
        "No accounts available.".to_owned()
    } else {
        format!("Account {pin} unavailable.")
    };
    if !ui::interactive() || !io::stderr().is_terminal() {
        eprintln!("{message} Run codex acc ls.");
        return Ok(false);
    }
    let term = ui::Terminal::cbreak()?;
    let prompt = format!("{message} Wait? [y/N] ");
    let (width, _) = ui::size();
    let short = if prompt.len() >= width {
        "Wait? [y/N] "
    } else {
        &prompt
    };
    ui::err(&ui::clip(short, width.saturating_sub(1)));
    let result = loop {
        match ui::read_key(150) {
            Ok(None) => continue,
            Ok(Some(key)) => break Ok(matches!(key, Key::Char('Y' | 'y'))),
            Err(e) => break Err(e),
        }
    };
    drop(term);
    ui::err("\r\x1b[2K");
    result
}

fn fingerprint(entries: &[Entry]) -> Vec<(i32, String, u64)> {
    let mut state: Vec<_> = entries
        .iter()
        .map(|e| {
            (
                e.pid,
                e.account.clone(),
                if e.account.is_empty() {
                    e.queued.to_bits()
                } else {
                    0
                },
            )
        })
        .collect();
    state.sort();
    state
}
struct Wait {
    delay: Duration,
    next_reset: Option<(f64, String)>,
    local: Vec<(i32, String, u64)>,
    external: Busy,
}
fn wait(
    app: &App,
    catalog: &[Profile],
    state: Wait,
    inventory: &Inventory,
    hud: &mut Status,
) -> Result<()> {
    let deadline = Instant::now() + state.delay;
    let mut local_check = Instant::now();
    let mut external_check = local_check + Duration::from_secs(2);
    while Instant::now() < deadline {
        runtime::check()?;
        hud.queued(state.next_reset.as_ref());
        if Instant::now() >= local_check {
            if fingerprint(&activity::entries(&app.locks, false)) != state.local
                || inventory.changed(app)
            {
                break;
            }
            if hud.enabled {
                hud.awake = crate::power::active();
            }
            local_check = Instant::now() + Duration::from_millis(750);
        }
        if !state.external.is_empty() && Instant::now() >= external_check {
            if activity::outside(app, catalog, false)? != state.external {
                break;
            }
            external_check = Instant::now() + Duration::from_secs(3);
        }
        runtime::pause(deadline.saturating_duration_since(Instant::now()).min(TICK))?;
    }
    Ok(())
}

fn next_reset(rows: &[Row], busy: &Busy, req: &Request, ts: f64) -> Vec<(f64, String)> {
    let mut resets = vec![];
    for row in rows {
        if (!req.pin.is_empty() && row.name() != req.pin) || busy.contains_key(row.name()) {
            continue;
        }
        let until = req.exhausted.get(row.name()).copied().unwrap_or(0.);
        if let Some(at) = row.reset(until, ts) {
            resets.push((at, row.name().to_owned()));
        }
    }
    resets.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| natural(&a.1, &b.1)));
    resets
}

pub fn choose(app: &App, lease: &Lease, hud: &mut Status, req: Request) -> Result<Option<Row>> {
    let mut approved = req.continuing;
    let mut queued = now();
    let mut retries = 0;
    loop {
        runtime::check()?;
        let catalog = app.catalog()?;
        let inventory = Inventory::get(app, &catalog);
        if !req.pin.is_empty() && !catalog.iter().any(|p| p.name == req.pin) {
            invalid!("Account {} no longer exists.", req.pin)
        }
        let ts = now();
        let excluded: HashSet<_> = req
            .exhausted
            .iter()
            .filter(|(_, end)| **end > ts)
            .map(|(k, _)| k.clone())
            .collect();
        let (rows, external) = checking(hud, || {
            let before = activity::entries(&app.locks, false);
            check_open(&req, &before)?;
            let mut omit = excluded.clone();
            let live = activity::outside(app, &catalog, false)?;
            let (busy, _) = activity::occupancy(app, &catalog, &before, &live);
            omit.extend(busy.into_keys());
            let earlier = !activity::ahead(&before, queued).is_empty();
            let rows = inspect(app, &catalog, &inventory, &req, omit, earlier);
            runtime::check()?;
            let external = activity::outside(app, &catalog, false)?;
            Ok((rows, external))
        })?;
        let state = {
            let _guard = runtime::mutex(&app.locks, ".select.lock")?;
            runtime::check()?;
            if inventory.changed(app) {
                retries += 1;
                ensure!(
                    retries <= 5,
                    "Profiles changed during the check. Please try again."
                );
                continue;
            }
            let entries = activity::entries(&app.locks, true);
            check_open(&req, &entries)?;
            let ahead = activity::ahead(&entries, queued);
            let occupancy = activity::occupancy(app, &catalog, &entries, &external);
            let live = activity::available(&rows, occupancy, &ahead, &excluded);
            let eligible = |name: &str| req.pin.is_empty() || name == req.pin;
            if let Some(name) = live
                .ready
                .iter()
                .filter(|name| eligible(name))
                .min_by_key(|name| name.as_str() != req.preferred)
            {
                let chosen = rows.iter().find(|r| r.name() == name).unwrap();
                ensure!(
                    chosen.profile.exists(),
                    "Profile {name} is no longer available."
                );
                lease.publish(json!({"account":name,"profile_dir":chosen.profile.dir,"cwd":req.cwd,
                    "session_id":null,"requested_session_id":req.source,"power_active":req.continuing}))?;
                return Ok(Some(chosen.clone()));
            }
            // The fast-path candidate may have been taken by another window.
            if retries < 4
                && rows.iter().any(|r| {
                    r.status == State::Skipped
                        && eligible(r.name())
                        && !live.busy.contains_key(r.name())
                        && !excluded.contains(r.name())
                })
            {
                retries += 1;
                continue;
            }
            let possible = rows.iter().any(|r| {
                eligible(r.name())
                    && (live.busy.contains_key(r.name())
                        || live.reserved.contains(r.name())
                        || r.status.limited()
                        || excluded.contains(r.name()))
            });
            ensure!(
                possible,
                "No verified usage data for an available account. Run codex acc ls."
            );
            let ts = now();
            let upcoming = next_reset(&rows, &live.busy, &req, ts);
            // Retry at the earliest change, including a local cooldown. Show
            // only a confirmed reset that belongs to this window's place in line.
            let reservation = upcoming
                .iter()
                .filter(|(_, name)| {
                    !excluded.contains(name)
                        && !live.reserved.contains(name)
                        && !ahead.iter().any(|entry| entry.pinned == *name)
                })
                .nth(live.pending_reservations);
            if approved {
                lease.publish(
                    json!({"account":"","cwd":req.cwd,"queued_at":queued,"pinned_account":req.pin,
                    "requested_session_id":req.source,"power_active":req.continuing,
                    "reserved_account":reservation.map(|p|&p.1)}),
                )?;
            }
            let delay = upcoming
                .first()
                .map_or(30, |(at, _)| ((at - ts).ceil() as u64).max(1));
            Wait {
                delay: Duration::from_secs(delay.min(activity::poll_secs())),
                next_reset: reservation.cloned(),
                local: fingerprint(&entries),
                external,
            }
        };
        if !approved {
            if !consent(hud, req.pin)? {
                return Ok(None);
            }
            approved = true;
            queued = now();
            // Joining is atomic with the check for an existing conversation.
            // A pre-existing waiter keeps its place even if our checks finish first.
            let _guard = runtime::mutex(&app.locks, ".select.lock")?;
            check_open(&req, &activity::entries(&app.locks, true))?;
            lease.publish(json!({"account":"","cwd":req.cwd,"queued_at":queued,
                "pinned_account":req.pin,"requested_session_id":req.source,"power_active":false}))?;
            hud.checking();
            continue;
        }
        wait(app, &catalog, state, &inventory, hud)?;
        retries = 0;
    }
}
