//! All terminal escape sequences stay at the presentation boundary.
pub mod accounts;
pub mod picker;
pub mod status;

use crate::runtime;
use anyhow::Result;
use std::{
    env,
    io::{self, IsTerminal, Write},
    time::Duration,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub fn clean(s: &str) -> String {
    s.chars().filter(|c|!c.is_control() && !matches!(*c,'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{200b}'|'\u{feff}')).collect()
}
pub fn clip(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if text.width() <= width {
        return text.to_owned();
    }
    let mut used = 0;
    let mut result = String::new();
    for c in text.chars() {
        used += c.width().unwrap_or(0);
        if used >= width {
            break;
        }
        result.push(c);
    }
    result.push('…');
    result
}
pub fn terminal_size() -> codex_relay::cinder::screen::Size {
    use codex_relay::cinder::screen::Size;
    Size::read().unwrap_or_else(|| {
        let dim = |key| {
            env::var(key)
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|n| *n > 0 && *n < 65536)
        };
        Size {
            width: dim("COLUMNS").unwrap_or(80),
            height: dim("LINES").unwrap_or(24),
            aspect_milli: 2000,
        }
    })
}
pub fn size() -> (usize, usize) {
    let size = terminal_size();
    (size.width, size.height)
}
pub fn interactive() -> bool {
    io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && env::var("TERM").as_deref() != Ok("dumb")
}
pub fn color() -> bool {
    env::var_os("NO_COLOR").is_none()
}
pub fn err(s: &str) {
    let mut stream = io::stderr().lock();
    let _ = stream.write_all(s.as_bytes());
    let _ = stream.flush();
}
/// Erase the visible screen only. Never send ED 3 (erase scrollback).
pub fn clear_viewport() {
    err("\x1b[0m\x1b[H\x1b[2J");
}
pub fn title(label: &str) {
    if io::stdout().is_terminal()
        && io::stderr().is_terminal()
        && env::var("TERM").as_deref() != Ok("dumb")
    {
        let label = clean(label);
        if env::var("TERM_PROGRAM").as_deref() == Ok("Apple_Terminal") {
            err(&format!("\x1b]1;{label}\x07\x1b]2;\x07"));
        } else {
            err(&format!("\x1b]0;{label}\x07"))
        }
    }
}
pub struct Terminal(libc::termios, libc::c_int);
impl Terminal {
    pub fn save() -> io::Result<Self> {
        let mut t = std::mem::MaybeUninit::<libc::termios>::uninit();
        if unsafe { libc::tcgetattr(0, t.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(unsafe { t.assume_init() }, libc::TCSANOW))
    }
    pub fn cbreak() -> io::Result<Self> {
        let mut saved = Self::save()?;
        // Flush unfinished menu keystrokes and avoid leaving PENDIN set on macOS.
        saved.1 = libc::TCSAFLUSH;
        let mut t = saved.0;
        t.c_lflag &= !(libc::ECHO | libc::ICANON);
        t.c_cc[libc::VMIN] = 1;
        t.c_cc[libc::VTIME] = 0;
        if unsafe { libc::tcsetattr(0, libc::TCSANOW, &t) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(saved)
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(0, self.1, &self.0);
        }
    }
}

pub const ENTER: &str = "\x1b[?1049h\x1b[?25l";
pub const EXIT: &str = "\x1b[?25h\x1b[?1049l";
pub const RESET: &str = concat!(
    "\x1b[?2026l\x1b[<u\x1b[?2004l\x1b[?1004l",
    "\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?1015l",
    "\x1b[?1049l\x1b[?25h\x1b[0m"
);
pub struct Screen {
    term: Option<Terminal>,
    previous: String,
}
impl Screen {
    pub fn new() -> io::Result<Self> {
        let term = Terminal::cbreak()?;
        io::stdout().write_all(ENTER.as_bytes())?;
        io::stdout().flush()?;
        Ok(Self {
            term: Some(term),
            previous: String::new(),
        })
    }
    pub fn draw(&mut self, rows: &[String]) -> io::Result<()> {
        let out = format!("\x1b[H\x1b[2J{}", rows.join("\r\n"));
        if out != self.previous {
            let mut stream = io::stdout().lock();
            stream.write_all(out.as_bytes())?;
            stream.flush()?;
            self.previous = out;
        }
        Ok(())
    }
}
impl Drop for Screen {
    fn drop(&mut self) {
        // Restore input before writing the last frame. On Darwin TCSAFLUSH
        // waits for outstanding output to drain, including in a background PTY.
        drop(self.term.take());
        let mut stream = io::stdout().lock();
        let _ = stream.write_all(EXIT.as_bytes());
        let _ = stream.flush();
    }
}
#[derive(Debug, PartialEq)]
pub enum Key {
    Char(char),
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Tab,
    Enter,
    Esc,
    Back,
    Cancel,
    Other,
}
fn byte(ms: u64) -> Result<Option<u8>> {
    runtime::check()?;
    if !runtime::ready(0, Duration::from_millis(ms))? {
        runtime::check()?;
        return Ok(None);
    }
    let mut b = 0u8;
    match unsafe { libc::read(0, (&mut b as *mut u8).cast(), 1) } {
        1 => Ok(Some(b)),
        0 => Ok(Some(4)),
        _ => Err(io::Error::last_os_error().into()),
    }
}
pub fn read_key(ms: u64) -> Result<Option<Key>> {
    let Some(b) = byte(ms)? else { return Ok(None) };
    Ok(Some(match b {
        3 | 4 => Key::Cancel,
        8 | 127 => Key::Back,
        9 => Key::Tab,
        10 | 13 => Key::Enter,
        27 => {
            match byte(25)? {
                None => return Ok(Some(Key::Esc)),
                Some(b'[' | b'O') => {}
                _ => return Ok(Some(Key::Other)),
            }
            let mut seq = Vec::new();
            while let Some(c) = byte(20)? {
                seq.push(c);
                if (0x40..=0x7e).contains(&c) || seq.len() > 16 {
                    break;
                }
            }
            match seq.as_slice() {
                b"A" => Key::Up,
                b"B" => Key::Down,
                b"C" => Key::Right,
                b"D" => Key::Left,
                b"H" | b"1~" => Key::Home,
                b"F" | b"4~" => Key::End,
                b"5~" => Key::PageUp,
                b"6~" => Key::PageDown,
                b"Z" => Key::Tab,
                _ => Key::Other,
            }
        }
        32..=126 => Key::Char(b as char),
        194..=244 => {
            let n = match b {
                194..=223 => 2,
                224..=239 => 3,
                _ => 4,
            };
            let mut data = vec![b];
            for _ in 1..n {
                if let Some(c) = byte(30)? {
                    data.push(c)
                }
            }
            std::str::from_utf8(&data)
                .ok()
                .and_then(|s| s.chars().next())
                .map_or(Key::Other, Key::Char)
        }
        _ => Key::Other,
    }))
}
