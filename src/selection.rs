//! Inspect outside the mutex. Under the lock, recheck local state and publish
//! a single reservation. Network latency never locks out another window.
use crate::{
    App,
    activity::{self, Busy, Entry, Lease, Preference},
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
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

pub struct Request<'a> {
    pub cwd: &'a Path,
    pub bound: bool,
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
    request: Preference<'_>,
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
        } else if request.transfer {
            // Recheck every candidate after a limit. A cached winner may
            // still be usable but no longer have room for the handoff.
            None
        } else {
            probe::hints(app, catalog, inventory).and_then(|hints| {
                request
                    .ranked(&hints, &omit, now())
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
    if !rows
        .iter()
        .any(|r| r.verified() && !request.low_transfer(r))
    {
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

fn consent(hud: &mut Status, pin: &str, low_balance: bool) -> Result<bool> {
    hud.close();
    let message = if low_balance {
        format!(
            "Long history. Auto-switch needs >{}% left (5h).",
            activity::LOW_SHORT
        )
    } else if pin.is_empty() {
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

fn fingerprint(entries: &[Entry]) -> Vec<(i32, String, u64, bool)> {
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
                e.long_history,
            )
        })
        .collect();
    state.sort();
    state
}
struct Wait {
    delay: Duration,
    next_reset: Option<(f64, String)>,
    low_balance: bool,
    local: Vec<(i32, String, u64, bool)>,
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
        hud.queued(state.next_reset.as_ref(), state.low_balance);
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
        // The HUD can draw intermediate poses between queue checks.
        hud.hold_until(deadline.min(Instant::now() + TICK))?;
    }
    Ok(())
}

fn next_reset(
    rows: &[Row],
    busy: &Busy,
    preference: Preference<'_>,
    exhausted: &HashMap<String, f64>,
    ts: f64,
) -> Vec<(f64, String)> {
    let mut resets = vec![];
    for row in rows {
        if (!preference.pin.is_empty() && row.name() != preference.pin)
            || busy.contains_key(row.name())
        {
            continue;
        }
        let until = exhausted.get(row.name()).copied().unwrap_or(0.);
        if let Some(at) = row.reset(until, ts, preference.deferred(row)) {
            resets.push((at, row.name().to_owned()));
        }
    }
    resets.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| natural(&a.1, &b.1)));
    resets
}

pub fn choose(
    app: &App,
    lease: &Lease,
    hud: &mut Status,
    req: Request,
    history_is_long: impl FnOnce() -> Result<bool> + Send,
) -> Result<Option<Row>> {
    let mut preference = Preference {
        pin: req.pin,
        preferred: req.preferred,
        transfer: req.source.is_some(),
        long_history: false,
    };
    let mut check_history = Some(history_is_long);
    let owner = req.bound.then_some((req.cwd, req.pin));
    let mut approved = req.continuing;
    let mut queued = now();
    let mut retries = 0;
    'probe: loop {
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
        let (rows, mut external) = hud.during(|| {
            let before = activity::entries(&app.locks, false);
            check_open(&req, &before)?;
            let mut omit = excluded.clone();
            let live = activity::outside(app, &catalog, req.bound)?;
            let (mut busy, _) = activity::occupancy(app, &catalog, &before, &live);
            crate::bindings::protect(app, &mut busy, owner)?;
            omit.extend(busy.into_keys());
            let earlier = !req.bound && !activity::ahead(&before, queued).is_empty();
            let rows = inspect(app, &catalog, &inventory, preference, omit, earlier);
            runtime::check()?;
            let external = activity::outside(app, &catalog, req.bound)?;
            Ok((rows, external))
        })?;
        let state = loop {
            let _guard = runtime::mutex(&app.locks, ".select.lock")?;
            runtime::check()?;
            if inventory.changed(app) {
                retries += 1;
                ensure!(
                    retries <= 5,
                    "Profiles changed during the check. Please try again."
                );
                continue 'probe;
            }
            let entries = activity::entries(&app.locks, true);
            check_open(&req, &entries)?;
            // An existing binding was already reserved after earlier
            // windows. Later waiters cannot reserve it a second time.
            let ahead = if req.bound {
                vec![]
            } else {
                activity::ahead(&entries, queued)
            };
            let mut occupancy = activity::occupancy(app, &catalog, &entries, &external);
            crate::bindings::protect(app, &mut occupancy.0, owner)?;
            let live = activity::available(&rows, occupancy, &ahead, &excluded, preference);
            let eligible = |name: &str| req.pin.is_empty() || name == req.pin;
            if let Some(name) = live.ready.first() {
                let chosen = rows.iter().find(|r| r.name() == name).unwrap();
                if preference.low_transfer(chosen)
                    && let Some(check) = check_history.take()
                {
                    // Measure the visible history once outside the mutex.
                    // Recheck open windows and the queue without probing
                    // every profile twice unless a reset came due.
                    drop(_guard);
                    (preference.long_history, external) =
                        hud.during(|| Ok((check()?, activity::outside(app, &catalog, false)?)))?;
                    if next_reset(&rows, &live.busy, preference, req.exhausted, ts)
                        .first()
                        .is_some_and(|(at, _)| *at <= now())
                    {
                        continue 'probe;
                    }
                    continue;
                }
                ensure!(
                    chosen.profile.exists(),
                    "Profile {name} is no longer available."
                );
                lease.publish(
                    json!({"account":name,"profile_dir":chosen.profile.dir,"cwd":req.cwd,
                    "session_id":null,"requested_session_id":req.source}),
                )?;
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
                continue 'probe;
            }
            let low_balance = rows.iter().any(|r| {
                r.verified() && preference.deferred(r) && !live.busy.contains_key(r.name())
            });
            let possible = low_balance
                || rows.iter().any(|r| {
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
            let upcoming = next_reset(&rows, &live.busy, preference, req.exhausted, ts);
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
                    "preferred_account":req.preferred,"long_history":preference.long_history,
                    "requested_session_id":req.source,"power_active":req.continuing,
                    "reserved_account":reservation.map(|p|&p.1)}),
                )?;
            }
            let delay = upcoming
                .first()
                .map_or(30, |(at, _)| ((at - ts).ceil() as u64).max(1));
            break Wait {
                delay: Duration::from_secs(delay.min(activity::poll_secs())),
                next_reset: reservation.cloned(),
                low_balance,
                local: fingerprint(&entries),
                external,
            };
        };
        if !approved {
            if !consent(hud, req.pin, state.low_balance)? {
                return Ok(None);
            }
            approved = true;
            queued = now();
            // Joining is atomic with the check for an existing conversation.
            // A pre-existing waiter keeps its place even if our checks finish first.
            let _guard = runtime::mutex(&app.locks, ".select.lock")?;
            check_open(&req, &activity::entries(&app.locks, true))?;
            lease.publish(json!({"account":"","cwd":req.cwd,"queued_at":queued,
                "preferred_account":req.preferred,"long_history":preference.long_history,
                "pinned_account":req.pin,"requested_session_id":req.source,"power_active":false}))?;
            hud.checking();
            continue;
        }
        wait(app, &catalog, state, &inventory, hud)?;
        retries = 0;
    }
}
