//! Local-only conversation picker, shared by project and global resume.
use super::{Key, Screen, clean, clip};
use crate::{App, activity, runtime, sessions::Conversation};
use anyhow::Result;
use chrono::{DateTime, Local};
use std::{
    collections::HashSet,
    path::Path,
    time::{Duration, Instant},
};
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
struct Picker {
    project: String,
    all: bool,
    index: usize,
    query: String,
    search: bool,
    naming: Option<String>,
    note: String,
    open: HashSet<String>,
}
fn clock(row: &Conversation) -> DateTime<Local> {
    DateTime::from_timestamp(row.modified as i64, 0)
        .unwrap_or_default()
        .with_timezone(&Local)
}
impl Picker {
    fn filter<'a>(&mut self, items: &'a [Conversation]) -> Vec<&'a Conversation> {
        let q = self.query.trim().to_lowercase();
        // Older generated titles often include the previous chat's ID.
        // A pasted ID must select its owner, not the continuation.
        let id = q.len() >= 6
            && q.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
            && items.iter().any(|r| r.id.contains(&q));
        let part = q
            .rsplit_once('#')
            .filter(|(s, _)| s.is_empty() || s.ends_with(' '))
            .and_then(|(_, n)| n.parse::<usize>().ok());
        let rows: Vec<_> = items
            .iter()
            .filter(|r| {
                if id {
                    return r.id.contains(&q);
                }
                if let Some(n) = part
                    && r.chain.part != n
                {
                    return r.chain.name.to_lowercase().contains(&q);
                }
                q.is_empty()
                    || r.chain.display().to_lowercase().contains(&q)
                    || r.title.to_lowercase().contains(&q)
                    || r.chain
                        .aliases
                        .iter()
                        .any(|s| s.to_lowercase().contains(&q))
                    || r.id.contains(&q)
                    || r.account.to_lowercase().contains(&q)
            })
            .collect();
        self.index = self.index.min(rows.len().saturating_sub(1));
        rows
    }
    fn frame(&self, app: &App, rows: &[&Conversation], width: usize, height: usize) -> Vec<String> {
        let fit = |s: &str| clip(s, width);
        let paint = |s: &str, tint: u8| {
            if super::color() {
                format!("\x1b[{tint}m{s}\x1b[0m")
            } else {
                s.to_owned()
            }
        };
        let selected = rows.get(self.index);
        let label = if width >= 45 {
            "Conversations"
        } else {
            "Resume"
        };
        let position = if selected.is_some() {
            self.index + 1
        } else {
            0
        };
        let title = fit(&format!(
            "{label}  ·  {}  ·  {position}/{}",
            self.project,
            rows.len()
        ));
        let mut out = vec![paint(&title, 1)];
        if self.search || !self.query.is_empty() {
            out.push(fit(&format!(
                "Search  {}{}",
                self.query,
                if self.search { "_" } else { "" }
            )));
        }
        let help = if let Some(name) = &self.naming {
            let prefix = if width >= 50 {
                "Name entire chain  "
            } else {
                "Name  "
            };
            // Keep the cursor and end of the input visible in narrow panes.
            let mut visible = name.as_str();
            let room = width.saturating_sub(prefix.width() + 1);
            while visible.width() > room && !visible.is_empty() {
                visible = &visible[visible.chars().next().unwrap().len_utf8()..];
            }
            out.push(fit(&format!("{prefix}{visible}_")));
            if name.trim().is_empty() && selected.is_some_and(|r| r.chain.custom) {
                "Enter restore original  Esc cancel"
            } else {
                "Enter save  Esc cancel"
            }
        } else if self.search {
            "Enter apply  Esc clear"
        } else if width >= 63 {
            "↑↓ choose  Enter resume  / search  n rename  r refresh  q quit"
        } else {
            "↑↓  Enter  / search  n name  r  q"
        };
        let wide = width >= 58;
        let mut detail = vec![];
        if height >= 9
            && let Some(row) = selected
        {
            let day = clock(row).format("%Y-%m-%d %H:%M").to_string();
            let mut meta = format!("Acc {}  ·  {day}  ·  {}", row.account, &row.id[..13]);
            meta += &format!("  ·  Chat {} of {}", row.chain.part, row.chain.last);
            if self.all {
                meta += &format!("  ·  {}", clean(&row.cwd.to_string_lossy()));
            }
            if self.open.contains(&row.id) {
                meta = format!("OPEN  ·  {meta}");
            }
            detail.extend([String::new(), fit(&meta)]);
            if height >= 13 {
                let mut title = row.chain.display();
                if row.chain.last > 1 && title.width() + 20 <= width {
                    title += &format!("  ·  Accounts  {}", row.chain.accounts);
                }
                let text = fit(&title);
                if height >= 15
                    && title.width() > width
                    && let Some(start) = text.strip_suffix('…')
                {
                    detail.push(start.into());
                    detail.push(fit(title[start.len()..].trim_start()));
                } else {
                    detail.push(text);
                }
            }
        }
        if !self.note.is_empty() {
            detail.push(fit(&self.note));
        }
        if height >= 7 {
            out.push(paint(
                &fit(if wide {
                    "  UPDATED       ACC  TITLE"
                } else {
                    "  WHEN   ACC  TITLE"
                }),
                2,
            ));
        }
        let room = height.saturating_sub(out.len() + detail.len() + 1).max(1);
        let top = self
            .index
            .saturating_sub(room / 2)
            .min(rows.len().saturating_sub(room));
        let today = Local::now().date_naive();
        for (i, row) in rows.iter().enumerate().skip(top).take(room) {
            let time = clock(row);
            let stamp = time.format(if wide {
                "%d %b %H:%M"
            } else if time.date_naive() == today {
                "%H:%M"
            } else {
                "%d/%m"
            });
            let acc = clip(&row.account, 3);
            let mut line = if i == self.index {
                "> ".to_owned()
            } else {
                "  ".to_owned()
            };
            if width >= 24 {
                line += &format!("{stamp}  {acc:>3}  ");
            }
            if self.open.contains(&row.id) {
                line += "OPEN  ";
            }
            if self.all {
                line += &format!("{}  ·  ", clean(&app.config.label(&row.cwd)));
            }
            if row.parent.is_some() {
                line += "↳ ";
            }
            let number = format!(" #{}", row.chain.part);
            let room = width.saturating_sub(line.width() + number.width());
            if room < 4 {
                line = if i == self.index { "> " } else { "  " }.into();
            }
            let room = width.saturating_sub(line.width() + number.width());
            line.push_str(&clip(&row.chain.name, room));
            line = fit(&(line + &number));
            if i == self.index {
                line += &" ".repeat(width.saturating_sub(line.width()));
                line = paint(&line, 7);
            }
            out.push(line);
        }
        if rows.is_empty() {
            out.push(fit(if self.query.is_empty() {
                "No conversations in this project."
            } else {
                "No conversations match."
            }));
        }
        out.extend(detail);
        out.truncate(height.saturating_sub(1).max(1));
        if height >= 2 {
            out.push(paint(&fit(help), 2));
        }
        out
    }

    fn type_key(&mut self, key: Key) {
        match key {
            Key::Enter => self.search = false,
            Key::Esc => {
                self.search = false;
                self.query.clear();
            }
            Key::Back => {
                self.query.pop();
            }
            Key::Char(c) if self.query.chars().count() < 160 => {
                self.query += &clean(&c.to_string())
            }
            _ => {}
        }
        self.index = 0;
    }
}

pub fn pick(
    app: &App,
    scope: Option<&Path>,
    load: impl Fn() -> Result<Vec<Conversation>>,
) -> Result<Option<Conversation>> {
    if !super::interactive() {
        invalid!("Open the conversation picker in a terminal, or use resume <ID>.")
    }
    let project = scope.map_or_else(|| "all projects".into(), |p| clean(&app.config.label(p)));
    let mut items = load()?;
    if items.is_empty() {
        invalid!("No local conversations for {project}.")
    }
    let opened = || activity::open(&activity::entries(&app.locks, false));
    let mut picker = Picker {
        project,
        all: scope.is_none(),
        open: opened(),
        ..Default::default()
    };
    let mut last = Instant::now();
    let mut screen = Screen::new()?;
    loop {
        runtime::check()?;
        if last.elapsed() >= Duration::from_secs(1) {
            picker.open = opened();
            last = Instant::now();
        }
        let rows = picker.filter(&items);
        let (w, h) = super::size();
        screen.draw(&picker.frame(app, &rows, w.saturating_sub(1), h))?;
        let Some(key) = super::read_key(160)? else {
            continue;
        };
        picker.note.clear();
        if key == Key::Cancel {
            return Ok(None);
        }
        if let Some(name) = &mut picker.naming {
            match key {
                Key::Esc => picker.naming = None,
                Key::Back => {
                    name.pop();
                }
                Key::Char(c) if name.chars().count() < 100 => name.push_str(&clean(&c.to_string())),
                Key::Enter => {
                    let row = rows[picker.index];
                    if name.trim().is_empty() && !row.chain.custom {
                        picker.naming = None;
                        continue;
                    }
                    if let Err(error) = row.chain.rename(&app.base, name) {
                        picker.note = clean(&format!("Could not save name. {error}"));
                        continue;
                    }
                    let id = row.id.clone();
                    picker.naming = None;
                    items = load()?;
                    if let Some(next) = picker.filter(&items).iter().position(|r| r.id == id) {
                        picker.index = next;
                    } else {
                        picker.query.clear();
                        picker.index = items.iter().position(|r| r.id == id).unwrap_or(0);
                    }
                    picker.note = "Chain name updated in Relay.".into();
                }
                _ => {}
            }
            continue;
        }
        if picker.search {
            picker.type_key(key);
            continue;
        }
        let n = rows.len();
        let step = h.saturating_sub(8).max(1);
        match key {
            Key::Esc if !picker.query.is_empty() => {
                picker.query.clear();
                picker.index = 0;
            }
            Key::Char('q' | 'Q') | Key::Esc => return Ok(None),
            Key::Char('/') => picker.search = true,
            Key::Char('r') => {
                let old = rows.get(picker.index).map(|r| r.id.clone());
                items = load()?;
                picker.open = opened();
                picker.index = picker
                    .filter(&items)
                    .iter()
                    .position(|r| Some(&r.id) == old.as_ref())
                    .unwrap_or(0);
            }
            _ if rows.is_empty() => {}
            Key::Char('n') => picker.naming = Some(String::new()),
            Key::Down | Key::Char('j') => picker.index = (picker.index + 1) % n,
            Key::Up | Key::Char('k') => picker.index = (picker.index + n - 1) % n,
            Key::PageUp => picker.index = picker.index.saturating_sub(step),
            Key::PageDown => picker.index = (picker.index + step).min(n - 1),
            Key::Home => picker.index = 0,
            Key::End => picker.index = n - 1,
            Key::Enter => {
                let row = rows[picker.index];
                if opened().contains(&row.id) {
                    picker.note = "Already open. Return to that window.".into();
                } else {
                    return Ok(Some(row.clone()));
                }
            }
            _ => {}
        }
    }
}
