//! Launch the real Codex client on the user's terminal, preserving exit status
//! and leaving the active client in place if local history cannot be read.
mod drain;
mod model;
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
use drain::{Drain, Step};
use std::{
    collections::HashMap,
    env,
    io::{self, IsTerminal, Write},
    path::Path,
    process::Command,
    thread,
    time::Duration,
};
use watch::Watch;

struct ClientExit {
    code: i32,
    unfinished: bool,
    limit: Option<Conversation>,
    missing_request: bool,
    choice: Option<model::Choice>,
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
        let _handoff = hud.before_client();
        runtime::check()?;
        let saved = Terminal::save().ok();
        let mut child = cmd.spawn().context("Could not start the Codex CLI")?;
        let mut hit = false;
        let mut drain = Drain::default();
        let mut interrupted = false;
        let mut watching = true;
        loop {
            let finished = child.try_wait()?.is_some();
            if runtime::signal() != 0 {
                if !finished {
                    runtime::terminate(&mut child, Duration::from_secs(3));
                    interrupted = true;
                }
                break;
            }
            if watching {
                let observation = if self.native && self.source.is_some_and(|s| s.non_interactive) {
                    watch.read(finished)
                } else {
                    watch.poll(finished)
                };
                match observation {
                    Ok(events) => {
                        let step = drain.poll(
                            &watch,
                            &events,
                            (!finished).then_some(child.id()),
                            hud,
                            &self.profile.name,
                        );
                        match step {
                            Step::Live => naming.apply(self, &watch, finished),
                            Step::Switch => hit = true,
                            Step::Wait(..) | Step::Flush => {}
                        }
                    }
                    Err(_) => {
                        drain.clear_notice(hud, &self.profile.name);
                        watching = false;
                        eprintln!(
                            "Relay monitoring stopped. Waiting for the current client to exit."
                        );
                    }
                }
            }
            if hit || finished {
                if !finished {
                    runtime::terminate(&mut child, Duration::from_secs(3));
                    interrupted = true;
                }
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
        drain.clear_notice(hud, &self.profile.name);
        drop(saved);
        if (interrupted || hit && code != 0) && hud.enabled {
            ui::err(ui::RESET);
        }
        runtime::check()?;
        if hit {
            let _ = watch.read(true);
            if watch.work.active() {
                eprintln!(
                    "Command completion is unconfirmed. Check the original work before retrying."
                );
            }
            naming.apply(self, &watch, true);
        }
        let missing_request = !watch.saw_user && !watch.switched;
        Ok(ClientExit {
            code,
            unfinished: watch.work.active(),
            limit: if hit { watch.tracked } else { None },
            missing_request,
            choice: watch.choice,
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
    let bound = local.bound;
    let exec_id = if bound { cli.bound_session()? } else { None };
    if let Some(owner) = &source
        && !app.config.share_history
    {
        if !pin.is_empty() && pin != owner.account {
            invalid!("Cross-account history is off. Resume with the original account.")
        }
        pin = owner.account.clone();
    }
    let interactive = !matches!(cli.command.as_str(), "exec" | "e" | "review");
    let skip_power = env::var("CODEX_RELAY_SKIP_POWER").as_deref() == Ok("1");
    let auto = app.config.auto_no_sleep && !skip_power;
    // Drop order matters. Restore the display, release our slot, then check
    // whether this was the last client using automatically managed sleep.
    let mut protection = None;
    let lease = Lease::new(&app.locks, auto);
    let mut hud = Status::new(
        interactive,
        cli.keys.contains("--no-alt-screen"),
        app.config.label(&cwd),
    );
    let mut exhausted = HashMap::new();
    let mut previous: Option<String> = None;
    let use_choice = !cli.has_any(&["--oss", "--local-provider", "config:model_provider"]);
    let mut choice = source
        .as_ref()
        .filter(|_| use_choice)
        .and_then(model::Choice::saved);
    let mut live = false;
    let mut pending = cli.requests.first().map_or("", String::as_str);
    let mut images = cli.image_flags.as_slice();
    if !cli.remote() && matches!(cli.command.as_str(), "" | "resume") {
        hud.begin();
    }
    loop {
        let started = previous.is_some();
        let preferred = source.as_ref().map_or("", |r| r.account.as_str());
        let request = Request {
            cwd: &cwd,
            bound,
            pin: if started { "" } else { &pin },
            preferred: if started { "" } else { preferred },
            source: source.as_ref().map(|r| r.id.as_str()).or(exec_id),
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
        // The published slot already counts as a protected window. Even
        // a failed history read before start() must release that ownership.
        if !started && !skip_power {
            protection = power::Session::join(&app.locks, auto);
        }
        let profile = &chosen.profile;
        let name = profile.name.as_str();
        let batch = exec_id.and_then(|id| crate::bindings::session(profile, &cwd, id));
        if bound {
            if exec_id.is_some() && batch.is_none() {
                writeln!(
                    io::stdout(),
                    "{}",
                    serde_json::json!({"type":"relay.session_missing"})
                )?;
                return Ok(1);
            }
            writeln!(
                io::stdout(),
                "{}",
                serde_json::json!({"type":"relay.ready","account":name})
            )?;
            io::stdout().flush()?;
        }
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
            let mut flags = cli.transfer_flags(
                live,
                live && choice.as_ref().is_some_and(model::Choice::has_effort),
            );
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
        if !started
            && auto
            && let Some(protection) = &mut protection
        {
            protection.start(&mut hud, app.config.preauthorize_sleep_restore);
        }
        let client = Launch {
            app,
            lease: &lease,
            profile,
            cwd: &cwd,
            source: source.as_ref().or(batch.as_ref()),
            native: native || batch.is_some(),
        };
        let mut argv = cli.with_defaults(argv, &app.config);
        if let Some(choice) = &choice {
            choice.configure(&mut argv, cli, live);
        }
        naming.configure(&mut argv, cli, profile, &cwd);
        let result = client.run(argv, &mut hud, naming)?;
        let Some(saved) = result.limit else {
            // Clear only a completed local full-screen chat, never an error,
            // cancellation, account handoff, inline transcript or batch job.
            if result.code == 0
                && app.config.clean_exit
                && hud.enabled
                && !cli.remote()
                && !cli.keys.contains("--no-alt-screen")
            {
                ui::clear_viewport();
                if let Some(session) = &mut protection {
                    session.clean_exit = true;
                }
            }
            return Ok(result.code);
        };
        if bound {
            // The caller owns stdin and the response schema. Never turn
            // a failed batch job into an interactive prompt or replay it.
            if !result.unfinished
                && result.code != 0
                && exec_id.is_none_or(|id| id == saved.id)
                && crate::bindings::session(profile, &cwd, &saved.id).is_some()
            {
                crate::bindings::client_limit(app, &cwd, name)?;
                writeln!(
                    io::stdout(),
                    "{}",
                    serde_json::json!({"type":"relay.usage_limit","thread_id":saved.id})
                )?;
            }
            return Ok(result.code);
        }
        if let Some(current) = result.choice.filter(|_| use_choice) {
            choice = Some(current);
            live = true;
        } else if source.as_ref().is_none_or(|s| s.id != saved.id) && !result.missing_request {
            // A different conversation with no recorded preferences.
            choice = None;
            live = false;
        }
        probe::invalidate(app)?;
        cli.check_transfer()?;
        if !app.config.share_history {
            anyhow::bail!(
                "Usage limit reached. Conversation saved. Use codex-relay resume to return."
            )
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
        if !io::stderr().is_terminal() {
            eprintln!("Usage limit on account {name}. Conversation saved.");
        }
        hud.after_limit(runtime::env_secs("CODEX_RELAY_GRACE_SEC", 2.));
    }
}
