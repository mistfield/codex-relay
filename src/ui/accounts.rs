//! The account browser uses one snapshot for both tabs. No email addresses in
//! the default limits view, the cache, or the non-interactive output.
use super::{Key, Screen, clean, clip};
use crate::{
    App,
    activity::{self, Availability},
    probe::{self, Row, State, Window},
    runtime::{self, now},
};
use anyhow::{Result, ensure};
use chrono::{DateTime, Local};
use std::{
    collections::HashSet,
    io::{self, IsTerminal, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthStr;

const DIM: u8 = 2;
const CYAN: u8 = 36;
const RED: u8 = 31;
const GREEN: u8 = 32;
const YELLOW: u8 = 33;

fn paint(s: &str, style: u8, color: bool) -> String {
    if color && style > 0 && !s.trim().is_empty() {
        format!("\x1b[{style}m{s}\x1b[0m")
    } else {
        s.to_owned()
    }
}
pub fn duration(delta: f64) -> String {
    if delta <= 0. {
        return "now".into();
    }
    let mins = (delta / 60.).ceil() as u64;
    let hours = mins / 60;
    if hours == 0 {
        return format!("{mins}m");
    }
    let (major, a, minor, b) = if hours >= 24 {
        (hours / 24, "d", hours % 24, "h")
    } else {
        (hours, "h", mins % 60, "m")
    };
    if minor == 0 {
        format!("{major}{a}")
    } else {
        format!("{major}{a} {minor}{b}")
    }
}

#[derive(Default)]
struct Period {
    left: String,
    relative: String,
    local: String,
    tint: u8,
}
impl Period {
    fn new(window: Option<Window>, week: bool, ts: f64) -> Self {
        let mut p = Self {
            left: "-".into(),
            tint: DIM,
            ..Self::default()
        };
        let Some(w) = window else { return p };
        let left = 100 - w.used_percent as u8;
        p.left = format!("{left}%");
        p.tint = match left {
            0 => RED,
            1..=25 => YELLOW,
            _ => GREEN,
        };
        let Some(at) = w.reset() else { return p };
        let span = w
            .window_duration_mins
            .filter(|v| *v > 0.)
            .unwrap_or(if week { 10080. } else { 300. });
        // An unused window can report a reset time that keeps moving with the clock.
        if left == 100 && at - ts >= (span - if week { 10. } else { 2. }) * 60. {
            return p;
        }
        if let Some(dt) = DateTime::from_timestamp(at as i64, 0) {
            p.local = dt.with_timezone(&Local).format("%d %b %H:%M").to_string();
            p.relative = duration(at - ts);
        }
        p
    }
    fn reset(&self, dates: bool) -> &str {
        if dates { &self.local } else { &self.relative }
    }
}

#[derive(Default)]
struct Cursor {
    index: usize,
    accounts: bool,
    dates: bool,
    detail: bool,
}
impl Cursor {
    fn handle(&mut self, key: Key, n: usize) {
        match key {
            Key::Tab | Key::Right | Key::Left => {
                self.accounts = !self.accounts;
                self.detail = false;
            }
            Key::Char('w') => {
                self.dates = !self.dates;
                self.accounts = false;
                self.detail = false;
            }
            Key::Enter | Key::Esc => self.detail = !self.detail,
            Key::Down | Key::Char('j') => self.index = (self.index + 1) % n,
            Key::Up | Key::Char('k') => self.index = (self.index + n - 1) % n,
            Key::Home => self.index = 0,
            Key::End => self.index = n - 1,
            _ => {}
        }
    }
}

struct Account {
    id: String,
    status: &'static str,
    tint: u8,
    project: String,
    plan: String,
    email: String,
    short: Period,
    week: Period,
    note: String,
}
impl Account {
    fn new(row: &Row, live: &Availability, ts: f64) -> Self {
        let name = row.name();
        let busy = live.busy.get(name);
        let (status, tint) = if busy.is_some() {
            ("BUSY", YELLOW)
        } else if live.ready.iter().any(|r| r == name) {
            ("READY", GREEN)
        } else if live.reserved.contains(name) {
            ("RESERVED", CYAN)
        } else {
            match row.status {
                State::Checking => ("CHECKING", DIM),
                State::HourLimit => ("5H LIMIT", RED),
                State::WeekLimit => ("WEEK LIMIT", RED),
                State::Limit => ("LIMIT", RED),
                State::Login => ("SIGN IN", RED),
                State::Api => ("API KEY", DIM),
                _ => ("NO DATA", RED),
            }
        };
        let note = match row.status {
            State::Login => format!("Sign in with codex-relay account login {name}"),
            State::Api => "API key profile. Subscription limits do not apply.".into(),
            State::Timeout => "The limit check timed out. Try again.".into(),
            State::Error => "Could not fetch rate limits. Try again.".into(),
            State::Unknown => "No usage data returned. Try again.".into(),
            State::HourLimit => "5-hour limit reached.".into(),
            State::WeekLimit => "Weekly limit reached.".into(),
            State::Limit => "Usage limit reached.".into(),
            _ => String::new(),
        };
        let field = |s: &str| if s.is_empty() { "-".into() } else { clean(s) };
        Self {
            id: format!("{}{name}", if live.current == name { "*" } else { "" }),
            status,
            tint,
            project: busy.map(|s| clean(s)).unwrap_or_default(),
            plan: field(&row.plan),
            email: field(&row.email),
            short: Period::new(row.primary, false, ts),
            week: Period::new(row.secondary, true, ts),
            note,
        }
    }
    fn details(&self, width: usize, color: bool) -> Vec<String> {
        let mut lines = vec![];
        let indent = width.saturating_sub(8).clamp(1, 11);
        let mut field = |label: &str, value: &str| {
            let mut value = value;
            let mut prefix = format!("{:<indent$}", clip(label, indent - 1));
            while !value.is_empty() {
                let mut end = 0;
                for (i, c) in value.char_indices() {
                    let next = i + c.len_utf8();
                    if value[..next].width() + indent > width {
                        break;
                    }
                    end = next;
                }
                if end == 0 {
                    break;
                }
                let (part, rest) = value.split_at(end);
                let tint = if label == "Status" { self.tint } else { 0 };
                lines.push(paint(&prefix, DIM, color) + &paint(part, tint, color));
                prefix = " ".repeat(indent);
                value = rest;
            }
        };
        field("Status", self.status);
        field("Project", &self.project);
        field("Plan", &self.plan);
        field("Email", &self.email);
        for (label, period) in [("5h left", &self.short), ("Week left", &self.week)] {
            field(label, &period.left);
            if !period.local.is_empty() {
                field(
                    "Resets",
                    &format!("{}  ({})", period.local, period.relative),
                );
            }
        }
        field("Note", &self.note);
        lines
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Col {
    Id,
    Status,
    Project,
    Plan,
    Email,
    Short,
    ShortReset,
    Week,
    WeekReset,
    Back,
}
impl Col {
    fn label(self, compact: bool, dates: bool) -> &'static str {
        match self {
            Self::Id => "ID",
            Self::Status => "STATUS",
            Self::Project => "PROJECT",
            Self::Plan => "PLAN",
            Self::Email => "EMAIL",
            Self::Short => {
                if compact {
                    "5H"
                } else {
                    "5H LEFT"
                }
            }
            Self::Week => {
                if compact {
                    "WEEK"
                } else {
                    "WEEK LEFT"
                }
            }
            Self::ShortReset | Self::WeekReset => {
                if compact {
                    "RESET"
                } else if dates {
                    "RESET AT"
                } else {
                    "RESET IN"
                }
            }
            Self::Back => {
                if dates {
                    "BACK AT"
                } else {
                    "BACK IN"
                }
            }
        }
    }
    fn cell(self, a: &Account, dates: bool) -> (&str, u8) {
        match self {
            Self::Id => (&a.id, if a.id.starts_with('*') { CYAN } else { 0 }),
            Self::Status => (a.status, a.tint),
            Self::Project => (&a.project, 0),
            Self::Plan => (&a.plan, 0),
            Self::Email => (&a.email, 0),
            Self::Short => (&a.short.left, a.short.tint),
            Self::Week => (&a.week.left, a.week.tint),
            Self::ShortReset => (a.short.reset(dates), DIM),
            Self::WeekReset => (a.week.reset(dates), DIM),
            Self::Back => (
                if a.week.left == "0%" {
                    a.week.reset(dates)
                } else if a.short.left == "0%" {
                    a.short.reset(dates)
                } else {
                    ""
                },
                DIM,
            ),
        }
    }
}
struct View {
    rows: Vec<Account>,
    footer: Vec<String>,
    pending: bool,
    color: bool,
}
impl View {
    fn new(rows: &[Row], live: &Availability, ts: f64, color: bool) -> Self {
        let accounts: Vec<_> = rows.iter().map(|r| Account::new(r, live, ts)).collect();
        let errors: Vec<_> = rows
            .iter()
            .filter(|r| r.status.retry())
            .map(Row::name)
            .collect();
        let pending = rows.iter().filter(|r| r.status == State::Checking).count();
        let mut footer = vec![];
        if pending > 0 {
            footer.push(format!(
                "Checking accounts…  {}/{}",
                rows.len() - pending,
                rows.len()
            ));
        } else {
            let mut info = vec![live.ready.first().map_or_else(
                || "No ready accounts".to_owned(),
                |name| format!("Next → {name}"),
            )];
            if !live.current.is_empty() {
                info.push("* current".into())
            }
            for tag in ["READY", "BUSY", "LIMIT", "RESERVED"] {
                let n = accounts.iter().filter(|r| r.status.ends_with(tag)).count();
                if n > 0 {
                    info.push(format!(
                        "{n} {}",
                        if tag == "LIMIT" {
                            "limited".into()
                        } else {
                            tag.to_lowercase()
                        }
                    ));
                }
            }
            footer.push(info.join("  ·  "));
            if !errors.is_empty() {
                footer.push(format!("Limits unavailable for {}", errors.join(", ")));
            }
        }
        Self {
            rows: accounts,
            footer,
            pending: pending > 0,
            color,
        }
    }
    fn table(&self, width: usize, cursor: &Cursor) -> Vec<String> {
        use Col::*;
        let dates = cursor.dates;
        let has_project = self.rows.iter().any(|r| !r.project.is_empty());
        let layouts: &[(&[Col], bool)] = if cursor.accounts {
            &[
                (&[Id, Status, Plan, Email], false),
                (&[Id, Plan, Email], true),
                (&[Id, Email], true),
            ]
        } else {
            &[
                (
                    &[Id, Status, Project, Short, ShortReset, Week, WeekReset],
                    false,
                ),
                (
                    &[Id, Status, Project, Short, ShortReset, Week, WeekReset],
                    true,
                ),
                (&[Id, Status, Project, Short, Week, Back], true),
                (&[Id, Status, Short, Week, Back], true),
                (&[Id, Status, Short, Week], true),
                (&[Id, Status], true),
            ]
        };
        for (i, &(cols, compact)) in layouts.iter().enumerate() {
            let mut sizes: Vec<_> = cols
                .iter()
                .copied()
                .filter(|c| *c != Project || has_project)
                .map(|c| {
                    let label = c.label(compact, dates);
                    let mut w = self
                        .rows
                        .iter()
                        .map(|r| c.cell(r, dates).0.width())
                        .fold(label.len(), usize::max);
                    if c == Id {
                        w = w.min((width / 4).clamp(3, 18));
                    }
                    (c, label, w)
                })
                .collect();
            let total = sizes.iter().map(|c| c.2).sum::<usize>();
            let gaps = sizes.len() - 1;
            let gap = if total + gaps * 2 <= width { 2 } else { 1 };
            let extra = (total + gap * gaps).saturating_sub(width);
            if extra > 0 && i + 1 < layouts.len() {
                continue;
            }
            if extra > 0 {
                if sizes[0].2 + gap >= width {
                    sizes.truncate(1);
                    sizes[0].2 = width;
                } else if let Some(last) = sizes.last_mut() {
                    last.2 = last.2.saturating_sub(extra);
                }
            }
            let line = |row: Option<&Account>| {
                let mut parts = vec![];
                for &(col, label, w) in &sizes {
                    let (value, tint) = row.map_or((label, 1), |a| col.cell(a, dates));
                    let value = clip(value, w);
                    let pad = " ".repeat(w.saturating_sub(value.width()));
                    let cell = paint(&value, tint, self.color);
                    parts.push(if matches!(col, Status | Project | Plan | Email) {
                        cell + &pad
                    } else {
                        pad + &cell
                    });
                }
                parts.join(&" ".repeat(gap)).trim_end().to_owned()
            };
            return std::iter::once(line(None))
                .chain(self.rows.iter().map(|a| line(Some(a))))
                .collect();
        }
        unreachable!()
    }
    fn frame(&self, width: usize, height: usize, c: &Cursor, age: u64) -> Vec<String> {
        let current = &self.rows[c.index];
        let (mut title, mut help) = if c.detail {
            (
                format!("Account {}", current.id.trim_start_matches('*')),
                "↑↓ accounts   Enter back   r refresh   q quit".to_owned(),
            )
        } else {
            let tabs = if c.accounts {
                " Limits   [Accounts]"
            } else {
                "[Limits]   Accounts"
            };
            let toggle = if c.accounts {
                ""
            } else if c.dates {
                "w timers  "
            } else {
                "w dates  "
            };
            (
                format!("{tabs}   ·   {} profiles", self.rows.len()),
                format!("Tab switch  ↑↓ select  Enter details  {toggle}r refresh  q quit"),
            )
        };
        if !self.pending {
            let t = if age < 60 {
                format!("{age}s")
            } else {
                format!("{}m", age / 60)
            };
            for info in [format!("  ·  Checked {t} ago"), format!("  {t}")] {
                if title.width() + info.width() <= width {
                    title.push_str(&info);
                    break;
                }
            }
        }
        if help.width() > width {
            help = if c.detail {
                "↑↓  Enter back  r refresh  q quit".into()
            } else if c.accounts {
                "Tab  ↑↓  Enter  r refresh  q quit".into()
            } else {
                format!(
                    "Tab  ↑↓  Enter  w {}  r refresh  q quit",
                    if c.dates { "timers" } else { "dates" }
                )
            };
        }
        if help.width() > width {
            help = "q quit  Tab  ↑↓  Enter  w  r".into();
        }
        let mut out = vec![paint(&clip(&title, width), 1, self.color)];
        if height >= 7 {
            out.push(String::new());
        }
        if c.detail {
            out.extend(current.details(width, self.color));
        } else if width >= 3 {
            let table = self.table(width - 2, c);
            let count = height.saturating_sub(5 + self.footer.len()).max(1);
            let top = c
                .index
                .saturating_sub(count / 2)
                .min(self.rows.len().saturating_sub(count));
            if height >= 4 {
                out.push(format!("  {}", table[0]));
            }
            for (i, row) in table.iter().skip(1).enumerate().skip(top).take(count) {
                out.push(
                    if i == c.index {
                        paint("> ", CYAN, self.color)
                    } else {
                        "  ".into()
                    } + row,
                );
            }
            if height >= 7 {
                if out.len() + self.footer.len() + 1 < height {
                    out.push(String::new());
                }
                for (i, msg) in self.footer.iter().enumerate() {
                    let mut msg = msg.as_str();
                    if i == 0 {
                        while msg.width() > width {
                            let Some((shorter, _)) = msg.rsplit_once("  ·  ") else {
                                break;
                            };
                            msg = shorter;
                        }
                    }
                    out.push(paint(
                        &clip(msg, width),
                        if i > 0 {
                            YELLOW
                        } else if self.pending {
                            DIM
                        } else {
                            CYAN
                        },
                        self.color,
                    ));
                }
            }
        }
        out.truncate(height.saturating_sub(1).max(1));
        if height > 1 {
            out.push(paint(&clip(&help, width), DIM, self.color));
        }
        out
    }
}

fn live(app: &App, rows: &[Row], external: &activity::Busy) -> Availability {
    let entries = activity::entries(&app.locks, false);
    let catalog: Vec<_> = rows.iter().map(|r| r.profile.clone()).collect();
    let mut occupancy = activity::occupancy(app, &catalog, &entries, external);
    let _ = crate::bindings::protect(app, &mut occupancy.0, None);
    activity::available(
        rows,
        occupancy,
        &activity::ahead(&entries, f64::INFINITY),
        &HashSet::new(),
        activity::Preference::default(),
    )
}

// A background thread owns all slow work (including lsof). Only the main
// thread reads keys and paints the screen, even if a probe is stuck.
fn browse(app: &App) -> Result<()> {
    let cancel = AtomicBool::new(false);
    let (tx, rx) = mpsc::channel();
    let (request, refresh) = mpsc::sync_channel(1);
    let mut screen = Screen::new()?;
    thread::scope(|scope| -> Result<()> {
        let stop = &cancel;
        let worker = scope.spawn(move || -> Result<()> {
            let mut reload = true;
            let mut rows = vec![];
            let mut checked = Instant::now();
            let mut external = activity::Busy::new();
            let mut expires = checked;
            while !probe::cancelled(stop) {
                let catalog = app.catalog()?;
                ensure!(!catalog.is_empty(), "No profiles found.");
                if reload || expires <= Instant::now() {
                    external = activity::outside(app, &catalog, false)?;
                    expires = Instant::now() + Duration::from_secs(5);
                }
                let send = |data: &[Row], when: Instant| {
                    let _ = tx.send((data.to_vec(), live(app, data, &external), when));
                };
                if reload {
                    rows = probe::collect(app, &catalog, &HashSet::new(), false, stop, |chunk| {
                        send(chunk, Instant::now())
                    });
                    checked = Instant::now();
                }
                if probe::cancelled(stop) {
                    break;
                }
                send(&rows, checked);
                reload = match refresh.recv_timeout(Duration::from_secs(1)) {
                    Ok(()) => true,
                    Err(mpsc::RecvTimeoutError::Timeout) => false,
                    Err(_) => break,
                };
            }
            Ok(())
        });
        let handle = (|| -> Result<()> {
            let mut cursor = Cursor::default();
            let mut view: Option<(View, Instant)> = None;
            loop {
                runtime::check()?;
                while let Ok((data, activity, checked)) = rx.try_recv() {
                    let new = View::new(&data, &activity, now(), super::color());
                    if let Some((old, _)) = &view {
                        let selected = old.rows[cursor.index].id.trim_start_matches('*');
                        cursor.index = new
                            .rows
                            .iter()
                            .position(|r| r.id.trim_start_matches('*') == selected)
                            .unwrap_or(0);
                    }
                    view = Some((new, checked));
                }
                if worker.is_finished() {
                    break;
                }
                let (w, h) = super::size();
                let w = w.saturating_sub(1);
                let lines = view.as_ref().map_or_else(
                    || vec![clip("Checking accounts…", w)],
                    |(v, checked)| v.frame(w, h, &cursor, checked.elapsed().as_secs()),
                );
                screen.draw(&lines)?;
                let Some(key) = super::read_key(80)? else {
                    continue;
                };
                match key {
                    Key::Char('q' | 'Q') | Key::Cancel => break,
                    Key::Esc if !cursor.detail => break,
                    Key::Char('r') => {
                        let _ = request.try_send(());
                    }
                    _ => {
                        if let Some((v, _)) = &view {
                            cursor.handle(key, v.rows.len());
                        }
                    }
                }
            }
            Ok(())
        })();
        cancel.store(true, Ordering::Relaxed);
        drop(request);
        drop(screen);
        let result = worker.join().expect("account browser worker panicked");
        handle.and(result)
    })
}
pub fn show(app: &App) -> Result<i32> {
    if super::interactive() {
        browse(app)?;
    } else {
        let catalog = app.catalog()?;
        let rows = probe::collect(
            app,
            &catalog,
            &HashSet::new(),
            false,
            &AtomicBool::new(false),
            |_| {},
        );
        runtime::check()?;
        let external = activity::outside(app, &catalog, false)?;
        let view = View::new(&rows, &live(app, &rows, &external), now(), false);
        let width = if io::stdout().is_terminal() {
            super::size().0.saturating_sub(1)
        } else {
            512
        };
        writeln!(
            io::stdout(),
            "{}",
            view.table(width, &Cursor::default()).join("\n")
        )?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::sample;
    #[test]
    fn relative_times() {
        assert_eq!(duration(7300.), "2h 2m");
        assert_eq!(duration(0.), "now");
        assert_eq!(duration(255600.), "2d 23h");
        let w = Window {
            resets_at: Some(18000.),
            ..Window::default()
        };
        assert!(Period::new(Some(w), false, 0.).local.is_empty());
    }
    #[test]
    fn tabs_and_small_panes() {
        let mut data: Vec<_> = (1..=10).map(|i| sample(&i.to_string(), 0., 50.)).collect();
        data[0].profile.name = "a-long-profile".repeat(5);
        data[1].email = "long".repeat(40);
        data[3].status = State::Error;
        data[9].primary.as_mut().unwrap().resets_at = Some(6900.);
        let mut live = Availability {
            ready: vec!["5".into()],
            ..Default::default()
        };
        live.busy.insert("4".into(), "東京".into());
        let view = View::new(&data, &live, 0., false);
        let out = view.table(95, &Cursor::default()).join("\n");
        assert!(!out.contains("example.org"));
        assert!(out.contains("1h 55m") && out.contains("BUSY") && out.contains("READY"));
        assert!(view.footer[1].contains("unavailable for 4"));
        for w in 1..130 {
            for mode in 0..4 {
                let c = Cursor {
                    index: 9,
                    accounts: mode == 1,
                    detail: mode == 2,
                    dates: mode == 3,
                };
                for h in [1, 4, 7, 12, 24] {
                    let lines = view.frame(w, h, &c, 2);
                    assert!(
                        lines.len() <= h && lines.iter().all(|s| s.width() <= w),
                        "{w} {lines:?}"
                    );
                    if w >= 32 && h >= 7 && !c.detail {
                        assert!(lines.iter().any(|s| s.starts_with('>')));
                    }
                }
            }
        }
    }
}
