//! A single transient frame between clients. Never clear the user's main buffer.
use super::{ENTER, EXIT, clean, clip, color, err, interactive, size};
use crate::runtime::{home, pause};
use anyhow::Result;
use std::{
    env,
    io::{self, IsTerminal},
    time::{Duration, Instant},
};

pub const TICK: Duration = Duration::from_millis(125);
const CHECKING: &str = "checking accounts";

fn hud_font() -> bool {
    match env::var("CODEX_HUD_FONT") {
        Ok(setting) => setting == "1",
        Err(_) => {
            (env::var_os("KITTY_WINDOW_ID").is_some()
                || env::var("TERM").is_ok_and(|term| term.contains("kitty")))
                && home().join("Library/Fonts/CodexHUDv4.ttf").is_file()
        }
    }
}
struct Frame {
    width: usize,
    height: usize,
    tick: u32,
    color: bool,
    icons: bool,
}
impl Frame {
    fn rows(&self, action: &str, awake: bool) -> Vec<String> {
        let mut rows = vec![];
        let mut line = |icon: char, text: &str, tint: u8| {
            let row = if self.width > 13 {
                format!("{icon}  {text}")
            } else {
                text.to_owned()
            };
            let row = clip(&row, self.width.saturating_sub(1));
            if !row.is_empty() {
                rows.push(if self.color {
                    format!("\x1b[{tint}m{row}\x1b[0m")
                } else {
                    row
                });
            }
        };
        if awake && (self.height > 1 || action.is_empty()) {
            let moon = if self.icons {
                if action == CHECKING {
                    char::from_u32(0xe900 + self.tick / 2 % 12).unwrap()
                } else {
                    '\u{e90c}'
                }
            } else {
                '☾'
            };
            line(moon, "no-sleep active", 32);
        }
        if action.starts_with("switching") {
            line('✦', action, 36);
        } else if !action.is_empty() {
            let clock = if self.icons {
                char::from_u32(0xe910 + self.tick % 288).unwrap()
            } else {
                ['◷', '◶', '◵', '◴'][self.tick as usize % 4]
            };
            line(clock, action, 33);
        }
        rows
    }
}
pub struct Status {
    pub enabled: bool,
    pub awake: bool,
    inline: bool,
    icons: bool,
    color: bool,
    action: String,
    since: Instant,
    awake_since: Option<Instant>,
    previous: Option<(usize, usize, Vec<String>)>,
}
impl Status {
    pub fn new(enabled: bool, inline: bool) -> Self {
        let enabled = enabled && interactive() && io::stderr().is_terminal();
        Self {
            enabled,
            awake: false,
            inline,
            icons: enabled && hud_font(),
            color: color(),
            action: String::new(),
            since: Instant::now(),
            awake_since: None,
            previous: None,
        }
    }
    pub fn visible(&self) -> bool {
        self.previous.is_some()
    }
    pub fn checking(&mut self) {
        self.show(CHECKING)
    }
    pub fn switching(&mut self, from: &str, to: &str) {
        if from.is_empty() || to.is_empty() {
            self.show("switching")
        } else {
            self.show(&format!("switching  {} → {}", clean(from), clean(to)))
        }
    }
    fn show(&mut self, action: &str) {
        if !self.enabled {
            return;
        }
        let now = Instant::now();
        if action != self.action || !self.visible() {
            self.since = now;
            self.action = action.to_owned();
        }
        let (width, height) = size();
        if self.awake && !self.inline {
            self.awake_since.get_or_insert(now);
        }
        let frame = Frame {
            width,
            height: if self.inline { 1 } else { height },
            tick: (now.duration_since(self.since).as_millis() / TICK.as_millis()) as u32,
            color: self.color,
            icons: self.icons,
        };
        let rows = frame.rows(action, self.awake);
        if rows.is_empty() {
            self.close();
            return;
        }
        let snapshot = (width, height, rows);
        if self.previous.as_ref() == Some(&snapshot) {
            return;
        }
        if self.inline {
            err(&format!("\r\x1b[2K{}", snapshot.2[0]));
        } else {
            let enter = if self.visible() { "" } else { ENTER };
            let lines = snapshot.2.join("\x1b[K\x1b[2;1H");
            err(&format!("{enter}\x1b[H{lines}\x1b[K\x1b[J"));
        }
        self.previous = Some(snapshot);
    }
    pub fn close(&mut self) {
        if self.previous.take().is_some() {
            err(if self.inline { "\r\x1b[2K" } else { EXIT });
        }
        self.action.clear();
        self.awake_since = None;
    }
    pub fn launch(&mut self) {
        if self.action.starts_with("switching") {
            self.show(&self.action.clone())
        } else if self.awake && !self.inline {
            self.checking()
        }
    }
    pub fn before_client(&mut self) -> Result<()> {
        let mut end = Instant::now();
        if self.action.starts_with("switching") {
            end = end.max(self.since + Duration::from_millis(400))
        }
        if let Some(start) = self.awake_since {
            end = end.max(start + Duration::from_millis(250));
        }
        pause(end.saturating_duration_since(Instant::now()))?;
        self.close();
        Ok(())
    }
}
impl Drop for Status {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn demo() -> Result<i32> {
    let mut hud = Status::new(true, false);
    if !hud.enabled {
        let f = Frame {
            width: 80,
            height: 2,
            tick: 0,
            color: false,
            icons: false,
        };
        println!("{}", f.rows(CHECKING, true).join("\n"));
        return Ok(0);
    }
    hud.awake = true;
    for _ in 0..20 {
        hud.checking();
        pause(TICK)?;
    }
    hud.switching("2", "3");
    pause(Duration::from_millis(1500))?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use unicode_width::UnicodeWidthStr;
    #[test]
    fn never_wraps_even_in_split_panes() {
        for width in 1..85 {
            for height in [1, 2, 24] {
                let f = Frame {
                    width,
                    height,
                    tick: 0,
                    color: false,
                    icons: true,
                };
                for action in ["", CHECKING, "switching  1 → long-profile-name"] {
                    let rows = f.rows(action, true);
                    assert!(rows.len() <= height.min(2));
                    assert!(
                        rows.iter()
                            .all(|r| r.width() < width && !r.contains('\x1b'))
                    );
                }
                assert!(
                    f.rows(CHECKING, false)
                        .iter()
                        .all(|row| !row.contains("no-sleep"))
                );
            }
        }
    }
    #[test]
    fn full_clock_cycle() {
        let frames: Vec<_> = (0..=288)
            .map(|tick| {
                Frame {
                    width: 80,
                    height: 10,
                    tick,
                    icons: true,
                    color: false,
                }
                .rows(CHECKING, true)
            })
            .collect();
        assert_eq!(frames[0], frames[288]);
        for (i, count) in [(0, 12), (1, 288)] {
            assert_eq!(
                frames
                    .iter()
                    .map(|rows| &rows[i])
                    .collect::<HashSet<_>>()
                    .len(),
                count
            );
        }
    }
}
