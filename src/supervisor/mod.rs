//! Launch the real Codex client on the user's terminal, preserving exit status
//! and leaving the active client in place if local history cannot be read.
mod naming;
mod watch;
use crate::{
    App,
    activity::Lease,
    args::{Client, Local},
    history, power, probe,
    profiles::Profile,
    runtime::{self, now},
    selection::{self, Request},
    sessions::{self, Conversation},
    ui::{self, Terminal, status::Status},
};
use anyhow::{Context, Result};
use std::{
    collections::HashMap,
    env,
    io::{self, IsTerminal},
    path::Path,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};
use watch::Watch;

struct ClientExit {
    code: i32,
    limit: Option<Conversation>,
    missing_request: bool,
}

fn drain(child: &mut Child, watch: &mut Watch) -> Result<bool> {
    let start = Instant::now();
    let max = start + runtime::env_secs("CODEX_RELAY_MAX_DRAIN_SEC", 7.);
    let mut end = max.min(start + runtime::env_secs("CODEX_RELAY_DRAIN_SEC", 4.));
    while Instant::now() < end && runtime::signal() == 0 {
        if child.try_wait()?.is_some() {
            return Ok(false);
        }
        thread::sleep(Duration::from_millis(150));
        if watch.read(false).is_ok_and(|evt| evt.command) {
            end = max.min(end.max(Instant::now() + Duration::from_millis(1500)));
        }
    }
    if child.try_wait()?.is_some() {
        return Ok(false);
    }
    runtime::terminate(child, Duration::from_secs(3));
    Ok(true)
}

struct Launch<'a> {
    app: &'a App,
    lease: &'a Lease,
    profile: &'a Profile,
    cwd: &'a Path,
    source: Option<&'a Conversation>,
    native: bool,
}
impl Launch<'_> {
    fn run(
        &self,
        argv: Vec<String>,
        hud: &mut Status,
        mut naming: naming::Plan,
    ) -> Result<ClientExit> {
        self.profile.link_config(self.app)?;
        let source = self.source.map(|r| r.id.as_str());
        hud.finish_preparation(&self.profile.name)?;
        let mut watch = Watch::begin(
            self.profile,
            self.cwd,
            &self.app.locks,
            self.lease,
            source,
            self.source.filter(|_| self.native),
        )?;
        let mut cmd = Command::new(&self.app.binary);
        self.profile.configure(&mut cmd);
        cmd.args(argv).current_dir(self.cwd);
        let _handoff = hud.before_client(&self.profile.name);
        runtime::check()?;
        let saved = Terminal::save().ok();
        let mut child = cmd.spawn().context("Could not start the Codex CLI")?;
        let mut hit = false;
        let mut interrupted = false;
        let mut watching = true;
        loop {
            let finished = child.try_wait()?.is_some();
            hud.settle_title(finished);
            if runtime::signal() != 0 {
                if !finished {
                    runtime::terminate(&mut child, Duration::from_secs(3));
                    interrupted = true;
                }
                break;
            }
            if watching {
                match watch.poll(finished) {
                    Ok(events) if events.limit => {
                        hit = true;
                        if !finished {
                            interrupted = drain(&mut child, &mut watch)?;
                        }
                        break;
                    }
                    Err(_) => {
                        watching = false;
                        eprintln!(
                            "Relay monitoring stopped. Waiting for the current client to exit."
                        );
                    }
                    Ok(_) => naming.apply(self, &watch, finished),
                }
            }
            if finished {
                break;
            }
            // Short interruptible waits keep fast commands responsive. A long
            // session walks the local directory at most twice per second.
            for _ in 0..10 {
                if runtime::signal() != 0 || child.try_wait()?.is_some() {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
        let code = runtime::code(child.wait()?);
        hud.settle_title(true);
        drop(saved);
        if (interrupted || hit && code != 0) && hud.enabled {
            ui::err(ui::RESET);
        }
        runtime::check()?;
        if hit {
            let _ = watch.read(true);
            naming.apply(self, &watch, true);
        }
        let missing_request = !watch.saw_user && !watch.switched;
        Ok(ClientExit {
            code,
            limit: if hit { watch.tracked } else { None },
            missing_request,
        })
    }
}

pub fn launch(app: &App, local: Local, cli: &Client) -> Result<i32> {
    let mut source = if cli.command == "resume" && !cli.remote() {
        let Some(item) = sessions::request(app, &local, cli)? else {
            return Ok(0);
        };
        Some(item)
    } else {
        None
    };
    let cwd = source
        .as_ref()
        .map(|item| item.cwd.clone())
        .or_else(|| cli.cd.clone())
        .unwrap_or(local.folder);
    let mut pin = local.pin;
    if let Some(owner) = &source
        && !app.config.share_history
    {
        if !pin.is_empty() && pin != owner.account {
            invalid!("Cross-account history is off. Resume with the original account.")
        }
        pin = owner.account.clone();
    }
    let interactive = !matches!(cli.command.as_str(), "exec" | "e" | "review");
    let auto = app.config.auto_no_sleep && env::var("CODEX_RELAY_SKIP_POWER").as_deref() != Ok("1");
    // Drop order matters. Restore the display, release our slot, then check
    // whether this was the last client using automatically managed sleep.
    let mut protection = power::Session::new(&app.locks);
    let lease = Lease::new(&app.locks);
    let mut hud = Status::new(
        interactive,
        cli.keys.contains("--no-alt-screen"),
        app.config.label(&cwd),
    );
    let mut exhausted = HashMap::new();
    let mut previous: Option<String> = None;
    let mut pending = cli.requests.first().map_or("", String::as_str);
    let mut images = cli.image_flags.as_slice();
    if hud.enabled {
        hud.awake = power::active();
        if !cli.remote() && matches!(cli.command.as_str(), "" | "resume") {
            hud.begin(auto);
        }
    }
    loop {
        let started = previous.is_some();
        let preferred = source.as_ref().map_or("", |r| r.account.as_str());
        let request = Request {
            cwd: &cwd,
            pin: if started { "" } else { &pin },
            preferred: if started { "" } else { preferred },
            source: source.as_ref().map(|r| r.id.as_str()),
            exhausted: &exhausted,
            continuing: started,
        };
        let prepare = || {
            cli.check_transfer()?;
            let item = source.as_ref().context("Missing source conversation")?;
            history::prepare(app, item, !pending.is_empty() || !images.is_empty())
        };
        let mut draft = None;
        let Some(chosen) = selection::choose(app, &lease, &mut hud, request, || {
            let snapshot = prepare()?;
            let long = snapshot.is_long();
            draft = Some(snapshot);
            Ok(long)
        })?
        else {
            return Ok(1);
        };
        let profile = &chosen.profile;
        let name = profile.name.as_str();
        // A profile can hit its limit before it records a prompt. Show the
        // actual switch even when the history still comes from an earlier chat.
        let from = previous.as_deref().unwrap_or(preferred);
        let native = !started && source.is_some() && preferred == name;
        let plan = || naming::Plan::choose(app, cli, source.as_ref(), native);
        let (argv, naming) = if source.is_some() && !native {
            hud.switching(from, name);
            let (prompt, naming) = hud.during(|| {
                let snapshot = match draft.filter(history::Snapshot::unchanged) {
                    Some(snapshot) => snapshot,
                    None => prepare()?,
                };
                let naming = plan();
                let prompt = snapshot.prompt(pending, started, naming.suggestion());
                Ok((prompt, naming))
            })?;
            if !io::stderr().is_terminal() {
                eprintln!("New chat from local history  ·  account {preferred} → {name}");
            }
            let mut flags = cli.flags.clone();
            flags.extend_from_slice(images);
            if !images.is_empty() {
                // --image accepts multiple paths. Terminate its values
                // before passing the generated prompt as a positional.
                flags.push("--".into());
            }
            flags.push(prompt);
            (flags, naming)
        } else {
            // The owner may have become available while the handoff waited.
            drop(draft);
            let argv = match &source {
                Some(item) => cli.native_resume(&item.id),
                None => cli.argv.clone(),
            };
            (argv, plan())
        };
        if !started && auto {
            protection.start(&mut hud);
            if source.is_some() && !native && !hud.visible() {
                hud.switching(from, name);
            }
        }
        let client = Launch {
            app,
            lease: &lease,
            profile,
            cwd: &cwd,
            source: source.as_ref(),
            native,
        };
        let mut argv = cli.with_defaults(argv, &app.config);
        naming.configure(&mut argv, cli, profile, &cwd);
        let result = client.run(argv, &mut hud, naming)?;
        let Some(saved) = result.limit else {
            return Ok(result.code);
        };
        probe::invalidate(app)?;
        cli.check_transfer()?;
        if !app.config.share_history {
            anyhow::bail!("Usage limit reached. Conversation saved. Use codex resume to return.")
        }
        if !result.missing_request {
            pending = "";
            // The attachment now belongs to the recorded message. Reusing
            // its CLI flag would submit it again, possibly after it expired.
            images = &[];
        }
        // An immediately exhausted destination may have written only metadata.
        // Keep the last real source until the continuation itself is recorded.
        if !result.missing_request || native || source.is_none() {
            source = Some(saved);
        }
        previous = Some(name.to_owned());
        let reset = chosen.primary.and_then(|w| w.reset()).unwrap_or(0.);
        exhausted.insert(name.to_owned(), reset.max(now() + 120.));
        if hud.enabled {
            hud.awake = power::active();
        } else if !io::stderr().is_terminal() {
            eprintln!("Usage limit on account {name}. Conversation saved.");
        }
        hud.after_limit(runtime::env_secs("CODEX_RELAY_GRACE_SEC", 2.));
    }
}
