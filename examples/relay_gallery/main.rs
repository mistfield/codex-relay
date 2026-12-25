//! Offline preview, independent of Relay, Codex, profile state and power settings.
mod black_hole;
mod cinder;
mod display;
mod planets;
use codex_relay::cinder::render;
mod scene;
mod stellar;
#[cfg(test)]
mod tests;

use cinder::{Cinder, Stage};
use display::{Display, Edition, Frame, Size};
use std::{
    env,
    io::{self, IsTerminal, Write},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const HELP: &str = "cargo run --locked --release --example relay_gallery -- [--cinder]
Cinder · Sky White (default)    Enter account found / start again
R replay from limit    +/- zoom

Galleries: [--infall|--black-hole|--stellar|--planets|--classic] [shape 1-6] [color 1-6]
←/→ browse    1–6 pin color (except Cinder)    Tab next status    Enter replay switch

↑/↓ speed    Space pause    0 reset    Esc/Q quit";

struct Terminal(libc::termios);
impl Terminal {
    fn enter() -> io::Result<Self> {
        // SAFETY: fd 0 is the controlling terminal. The guard restores exactly
        // the attributes saved here, including after a failed write.
        let saved = unsafe {
            let mut old = std::mem::zeroed();
            if libc::tcgetattr(0, &mut old) != 0 {
                return Err(io::Error::last_os_error());
            }
            let mut raw = old;
            libc::cfmakeraw(&mut raw);
            if libc::tcsetattr(0, libc::TCSANOW, &raw) != 0 {
                return Err(io::Error::last_os_error());
            }
            Self(old)
        };
        io::stdout().write_all(b"\x1b[22;0t\x1b[?1049h\x1b[?25l")?;
        Ok(saved)
    }

    fn size(&self) -> Size {
        Size::read().unwrap_or(Size {
            width: 80,
            height: 24,
            aspect_milli: 2000,
        })
    }
}
impl Drop for Terminal {
    fn drop(&mut self) {
        // SAFETY: restore attributes saved from this fd. Flush pending keys so
        // Darwin doesn't mark them for reprocessing in the shell (PENDIN).
        unsafe {
            libc::tcsetattr(0, libc::TCSAFLUSH, &self.0);
        }
        let _ = io::stdout().write_all(b"\x1b[?2026l\x1b[0m\x1b[?25h\x1b[?1049l\x1b[23;0t");
        let _ = io::stdout().flush();
    }
}

fn byte(timeout_ms: i32) -> io::Result<Option<u8>> {
    let mut fd = libc::pollfd {
        fd: 0,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: the pollfd and single-byte buffer are valid for the specified lengths.
    let ready = unsafe { libc::poll(&mut fd, 1, timeout_ms) };
    if ready == 0 {
        return Ok(None);
    }
    if ready < 0 {
        let err = io::Error::last_os_error();
        return if err.kind() == io::ErrorKind::Interrupted {
            Ok(None)
        } else {
            Err(err)
        };
    }
    let mut b = 0u8;
    match unsafe { libc::read(0, (&mut b as *mut u8).cast(), 1) } {
        1 => Ok(Some(b)),
        0 => Ok(Some(4)),
        _ => Err(io::Error::last_os_error()),
    }
}

fn index(arg: Option<String>, default: usize) -> io::Result<usize> {
    let Some(value) = arg else { return Ok(default) };
    match value.parse::<usize>() {
        Ok(n @ 1..=6) => Ok(n - 1),
        _ => Err(io::Error::new(io::ErrorKind::InvalidInput, HELP)),
    }
}

fn initial_time(edition: Edition) -> f64 {
    // The single-window gallery always opens with a visible disk. Older
    // side-by-side studies still start on the same beat across processes.
    if edition == Edition::Infall {
        return 1.25;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        % scene::SECONDS as f64
}

fn browse(frame: &mut Frame, step: usize, pinned: bool) {
    if frame.cinder.is_some() {
        return;
    }
    frame.model = (frame.model + step) % 6;
    if frame.edition == Edition::Infall && !pinned {
        frame.palette = frame.model;
    }
}

fn main() -> io::Result<()> {
    let mut args = env::args().skip(1);
    let first = args.next();
    if matches!(first.as_deref(), Some("--help" | "-h")) {
        println!("{HELP}");
        return Ok(());
    }
    let live = matches!(first.as_deref(), None | Some("--cinder"));
    let (edition, shape) = match first.as_deref() {
        Some("--classic") => (Edition::Classic, args.next()),
        Some("--planets") => (Edition::Planets, args.next()),
        Some("--stellar") => (Edition::Stellar, args.next()),
        Some("--black-hole") => (Edition::BlackHole, args.next()),
        Some("--infall") => (Edition::Infall, args.next()),
        _ => (Edition::Infall, first),
    };
    let (model, palette, custom_color) = if live {
        (black_hole::infall::CINDER, 0, false)
    } else {
        let model = index(shape, if edition == Edition::Infall { 4 } else { 0 })?;
        let color = args.next();
        let custom = color.is_some();
        (model, index(color, model)?, custom)
    };
    let mut pinned = custom_color;
    if args.next().is_some() || !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, HELP));
    }
    let terminal = Terminal::enter()?;
    let mut display = Display::for_edition(terminal.size(), edition);
    let mut frame = Frame {
        edition,
        model,
        palette,
        seconds: 0.,
        paused: false,
        cinder: live.then(Cinder::default),
    };
    let mut t = initial_time(edition);
    let mut speed = 1_f64;
    let mut last: Option<Instant> = None;
    let mut next = Instant::now();
    let mut dirty = true;
    loop {
        let now = Instant::now();
        let moving = !frame.paused && !frame.cinder.is_some_and(|c| c.stage() == Stage::Dark);
        // Always draw the exact initial pose after a launch or seek. Even
        // a few microseconds can move a black frame into the first fade.
        if let Some(previous) = last.replace(now)
            && moving
        {
            let delta = (now - previous).as_secs_f64() * speed;
            if let Some(c) = &mut frame.cinder {
                c.advance(delta);
            } else {
                t = (t + delta) % scene::SECONDS as f64;
            }
        }
        let size = terminal.size();
        if size != display.size {
            let zoom = display.zoom;
            display = Display::for_edition(size, edition);
            display.zoom = zoom;
            dirty = true;
        }
        if dirty || moving {
            frame.seconds = frame.cinder.map_or(t as f32, |c| c.orbit());
            let mut out = io::stdout().lock();
            out.write_all(display.play(&frame, speed).as_bytes())?;
            out.flush()?;
        }
        let interval = if !moving {
            Duration::from_millis(150)
        } else if frame.cinder.is_some_and(|c| c.stage() == Stage::Waiting) {
            Duration::from_secs_f64(1.5 / display::FPS as f64)
        } else if edition != Edition::Classic {
            Duration::from_secs_f64(1. / display::FPS as f64)
        } else {
            Duration::from_millis(40)
        };
        next = (next + interval).max(now);
        let timeout = next
            .saturating_duration_since(Instant::now())
            .as_micros()
            .div_ceil(1000) as i32;
        dirty = false;
        let Some(b) = byte(timeout)? else { continue };
        let mut reset_clock = frame.paused;
        let previous_model = frame.model;
        match b {
            b'q' | b'Q' | 3 | 4 => break,
            27 => {
                if !matches!(byte(18)?, Some(b'[' | b'O')) {
                    break;
                }
                match byte(18)? {
                    Some(b'D') => browse(&mut frame, 5, pinned),
                    Some(b'C') => browse(&mut frame, 1, pinned),
                    Some(b'A') => speed = (speed * 1.25).min(2.5),
                    Some(b'B') => speed = (speed / 1.25).max(0.25),
                    _ => (),
                }
            }
            b' ' => frame.paused = !frame.paused,
            b'\r' | b'\n' => {
                if let Some(c) = &mut frame.cinder {
                    if c.stage() == Stage::Dark {
                        *c = Cinder::default();
                        reset_clock = true;
                    } else {
                        reset_clock |= c.select();
                    }
                } else {
                    t = 5.55;
                    reset_clock = true;
                }
                frame.paused = false;
            }
            b'r' | b'R' if live => {
                frame.cinder = Some(Cinder::default());
                frame.paused = false;
                reset_clock = true;
            }
            b'\t' if !live => {
                t = ((t / 3.).floor() * 3. + 3.3) % scene::SECONDS as f64;
                reset_clock = true;
            }
            b'1'..=b'6' if !frame.is_cinder() => {
                frame.palette = (b - b'1') as usize;
                pinned = true;
            }
            b'+' | b'=' if edition == Edition::Infall => display.zoom = (display.zoom + 1).min(5),
            b'-' | b'_' if edition == Edition::Infall => display.zoom = (display.zoom - 1).max(-4),
            b'0' => {
                pinned = custom_color;
                display.zoom = 0;
                frame.model = model;
                frame.palette = palette;
                frame.paused = false;
                frame.cinder = live.then(Cinder::default);
                speed = 1.;
                t = initial_time(edition);
                reset_clock = true;
            }
            _ => (),
        }
        dirty = true;
        next = Instant::now();
        if edition == Edition::Infall && !frame.paused && frame.model != previous_model {
            t = initial_time(edition);
            reset_clock = true;
        }
        // Waiting for a key while paused is not playback time. Likewise a
        // seek or a synchronized reset has already established a new clock.
        if reset_clock {
            last = None;
        }
    }
    Ok(())
}
