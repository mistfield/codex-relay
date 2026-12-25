use super::*;
use render::Canvas;

fn cinder_frame(clock: Cinder) -> Frame {
    Frame {
        edition: Edition::Infall,
        model: black_hole::infall::CINDER,
        palette: 0,
        seconds: clock.orbit(),
        paused: false,
        cinder: Some(clock),
    }
}

#[test]
fn cinder_draws_only_braille_foregrounds_and_clears_them_on_exit() {
    let mut clock = Cinder::default();
    clock.advance(1.2);
    let mut f = cinder_frame(clock);
    f.paused = true;
    let mut d = Display::for_edition(
        Size {
            width: 174,
            height: 45,
            aspect_milli: 2231,
        },
        Edition::Infall,
    );
    let dots = |s: &str| s.chars().filter(|c| ('⠁'..='⣿').contains(c)).count();
    let white = d.play(&f, 1.);
    assert!(white.contains("Cinder · Sky White") && !white.contains("\x1b[48;"));
    assert!(white.contains("\x1b[38;2;255;255;255m"));
    assert!(dots(&white) > 1000);
    for palette in 0..6 {
        f.palette = palette;
        assert_eq!(f.colors(), ("Sky White", cinder::INK));
        assert_eq!(d.play(&f, 1.), "\x1b[?2026h\x1b[0m\x1b[?2026l");
    }
    clock.select();
    clock.advance(2.);
    let dark = d.play(&cinder_frame(clock), 1.);
    assert_eq!(dots(&dark), 0);
    assert!(!dark.contains("\x1b[48;"));
    assert!(dark.contains("\x1b[2K"));
}

#[test]
fn cinder_waits_for_a_result_across_multiple_orbits() {
    let size = Size {
        width: 44,
        height: 16,
        aspect_milli: 2231,
    };
    let mut cached = Display::for_edition(size, Edition::Infall);
    let mut direct = Display::for_edition(size, Edition::Infall);
    let mut first = None;
    for tick in 0..=720 {
        let mut clock = Cinder::default();
        clock.advance(2. + tick as f64 / 20.);
        assert_eq!(clock.stage(), Stage::Waiting);
        assert_eq!(clock.motion(), 0.);
        let mut f = cinder_frame(clock);
        let output = cached.play(&f, 1.);
        f.seconds = (f.seconds * 30.).round() % 360. / 30.;
        assert!(output == direct.paint(&f), "different cached frame {tick}");
        assert!(!output.contains("6 → 12"));
        let dots = output.chars().filter(|c| ('⠁'..='⣿').contains(c)).count();
        assert!(dots > 0, "frozen or blank frame {tick}");
        if tick == 0 {
            first = Some(f.seconds);
        } else if tick % 360 == 0 {
            assert_eq!(Some(f.seconds), first);
        }
    }
}

#[test]
fn selection_starts_in_place_at_any_angle_and_ends_once() {
    use black_hole::infall::{CINDER, draw_at};
    let mut canvas = Canvas::new(65, 19, 2.234);
    for elapsed in [0.81, 1.2, 2., 5.6, 8.55, 13.75, 17., 86_410.125] {
        let mut c = Cinder::default();
        c.advance(elapsed);
        let angle = c.orbit();
        draw_at(&mut canvas, CINDER, angle, c.motion(), 1.);
        let before = canvas.cells.clone();
        assert!(before.iter().filter(|v| v.mask != 0).count() > 120);
        c.select();
        assert_eq!(c.orbit(), angle);
        assert_eq!(c.stage(), Stage::Switching);
        draw_at(&mut canvas, CINDER, c.orbit(), c.motion(), 1.);
        assert!(
            before == canvas.cells,
            "discontinuous selection at {elapsed}"
        );
        c.advance(1.2);
        c.select();
        draw_at(&mut canvas, CINDER, c.orbit(), c.motion(), 1.);
        assert!(before != canvas.cells && canvas.cells.iter().any(|v| v.mask != 0));
        c.advance(0.61);
        assert_eq!(c.stage(), Stage::Dark);
        let end = c.orbit();
        c.advance(86_400.);
        assert_eq!(c.stage(), Stage::Dark);
        assert_eq!(c.orbit(), end);
        draw_at(&mut canvas, CINDER, c.orbit(), c.motion(), 1.);
        assert!(canvas.cells.iter().all(|v| v.mask == 0));
    }
}

#[test]
fn fast_result_finishes_the_reveal_instead_of_skipping_it() {
    let mut a = Cinder::default();
    let mut b = Cinder::default();
    a.select();
    for _ in 0..7 {
        a.advance(0.1);
        b.advance(0.1);
        assert_eq!(a.stage(), Stage::Checking);
        assert_eq!(a.motion(), b.motion());
        assert_eq!(a.orbit(), b.orbit());
    }
    a.advance(0.11);
    assert_eq!(a.stage(), Stage::Switching);
    a.advance(1.8);
    assert_eq!(a.stage(), Stage::Dark);
}

#[test]
fn switching_between_ticks_never_rewinds_the_visible_disk() {
    let mut d = Display::for_edition(
        Size {
            width: 91,
            height: 28,
            aspect_milli: 2231,
        },
        Edition::Infall,
    );
    let mut c = Cinder::default();
    c.advance(3603.927);
    let waiting = d.play(&cinder_frame(c), 1.);
    let styling = regex::Regex::new(r"\x1b\[[0-9;]+m").unwrap();
    assert!(styling.replace_all(&waiting, "").contains("1:00:01"));
    assert!(c.select());
    assert!(!c.select());
    let result = d.play(&cinder_frame(c), 1.);
    assert!(result.contains("6 → 12 · Cinder"));
    let body = result.split_once('\x07').unwrap().1;
    assert!(!body.chars().any(|c| ('⠁'..='⣿').contains(&c)));
}

#[test]
fn cinder_ignores_browsing_and_leaves_a_clean_terminal() {
    let styling = regex::Regex::new(r"\x1b\[[0-9;]+m").unwrap();
    for (width, height) in [(1, 1), (20, 8), (166, 12), (174, 45), (215, 56)] {
        let mut d = Display::for_edition(
            Size {
                width,
                height,
                aspect_milli: 2231,
            },
            Edition::Infall,
        );
        let mut c = Cinder::default();
        let blank = |s: &str| !s.chars().any(|ch| ('⠁'..='⣿').contains(&ch));
        let start = d.play(&cinder_frame(c), 1.);
        assert!(blank(&start));
        c.advance(0.55);
        let opening = d.play(&cinder_frame(c), 1.);
        assert!(opening.contains("Cinder · Sky White"));
        c.advance(76.);
        let mut f = cinder_frame(c);
        let waiting = d.play(&f, 1.);
        if width > 35 {
            assert!(
                styling
                    .replace_all(&waiting, "")
                    .contains("Waiting for an account · 01:14")
            );
        }
        for step in [1, 5] {
            browse(&mut f, step, false);
            assert_eq!(f.model, black_hole::infall::CINDER);
            assert_eq!(f.seconds, c.orbit());
            assert_eq!(d.play(&f, 1.), "\x1b[?2026h\x1b[0m\x1b[?2026l");
        }
        c.select();
        c.advance(1.5);
        let switching = d.play(&cinder_frame(c), 1.);
        assert!(switching.contains("6 → 12 · Cinder · Sky White"));
        c.advance(0.4);
        let end = d.play(&cinder_frame(c), 1.);
        assert!(blank(&end) && end.contains("\x1b]0;codex-relay\x07"));
        assert!(end.contains("\x1b[2K") && !end.contains("\x1b[3J"));
        assert_eq!(
            d.play(&cinder_frame(c), 1.),
            "\x1b[?2026h\x1b[0m\x1b[?2026l"
        );
    }
}

#[test]
fn all_studies_loop_and_stay_inside_the_stage() {
    let mut c = Canvas::new(65, 19, 2.234);
    for (model, name) in scene::NAMES.iter().enumerate() {
        scene::draw(&mut c, model, 0.);
        let first = c.cells.clone();
        for i in 1..=24 {
            scene::draw(&mut c, model, i as f32 * scene::SECONDS / 24.);
            let dots = c
                .cells
                .iter()
                .map(|cell| cell.mask.count_ones())
                .sum::<u32>();
            assert!(dots > 800, "{name}, frame {i} disappeared");
            for (idx, cell) in c.cells.iter().enumerate() {
                if idx < 65 {
                    assert_eq!(cell.mask & 9, 0, "{name} touches top");
                }
                if idx >= 65 * 18 {
                    assert_eq!(cell.mask & 192, 0, "{name} touches bottom");
                }
                if matches!(idx % 65, 0 | 64) {
                    assert_eq!(cell.mask, 0, "{name} touches side");
                }
            }
            if i == 1 {
                assert_ne!(first, c.cells);
            }
        }
        assert_eq!(first, c.cells, "{name} loop is open");
    }
}

#[test]
fn every_palette_works_with_every_model_and_unchanged_cells_are_skipped() {
    for model in 0..scene::NAMES.len() {
        let mut display = Display::new(Size {
            width: 66,
            height: 23,
            aspect_milli: 2234,
        });
        for (palette, (name, _)) in display::PALETTES.iter().enumerate() {
            let f = Frame {
                edition: Edition::Classic,
                model,
                palette,
                seconds: 4.,
                paused: true,
                cinder: None,
            };
            let out = display.paint(&f);
            assert!(out.contains(name) && out.contains(scene::NAMES[model]));
            assert!(out.contains(['⣿', '⣷', '⣾']));
            assert_eq!(out.contains("\x1b[2J"), palette == 0);
            assert_eq!(display.paint(&f), "\x1b[?2026h\x1b[0m\x1b[?2026l");
        }
    }
}

#[test]
fn changing_caption_never_clears_scrollback_or_wraps_a_row() {
    let commands = regex::Regex::new(r"\x1b\[(\d+);(\d+)H").unwrap();
    let styling = regex::Regex::new(r"\x1b\[[0-9;]+m").unwrap();
    for (width, height) in [(1, 1), (4, 3), (20, 8), (35, 16), (66, 23), (166, 78)] {
        let mut display = Display::new(Size {
            width,
            height,
            aspect_milli: 2000,
        });
        for (i, caption) in [
            "Checking accounts",
            "Account 6 selected",
            "Switching accounts · 6 → 12",
            "Account 12 selected",
        ]
        .into_iter()
        .enumerate()
        {
            let f = Frame {
                edition: Edition::Classic,
                model: 1,
                palette: 2,
                seconds: 3. * i as f32 + 1.,
                paused: false,
                cinder: None,
            };
            let out = display.paint(&f);
            assert!(!out.contains("\x1b[3J") && !out.contains('\n'));
            if width > caption.chars().count() {
                assert!(styling.replace_all(&out, "").contains(caption));
            }
            for caps in commands.captures_iter(&out) {
                assert!((1..=height).contains(&caps[1].parse().unwrap()));
                assert!((1..=width).contains(&caps[2].parse().unwrap()));
            }
        }
    }
}

#[test]
fn each_planet_has_a_distinct_handoff_and_loops_back_to_search() {
    let mut canvas = Canvas::new(65, 19, 2.234);
    for (model, name) in planets::NAMES.iter().enumerate() {
        planets::draw(&mut canvas, model, 0.);
        let start = canvas.cells.clone();
        planets::draw(&mut canvas, model, 7.6);
        assert_ne!(canvas.cells, start, "{name} didn't move");
        for step in 0..=48 {
            let t = step as f32 / 4.;
            planets::draw(&mut canvas, model, t);
            let blank = canvas.cells.iter().all(|cell| cell.mask == 0);
            assert_eq!(
                blank,
                model == 0 && (8.73..=9.17).contains(&t),
                "{name} at {t}"
            );
        }
        assert_eq!(canvas.cells, start, "{name} didn't loop");
    }
}

#[test]
fn totality_stops_the_spinner_and_clears_the_caption_until_sunrise() {
    let styling = regex::Regex::new(r"\x1b\[[0-9;]+m").unwrap();
    for (edition, model, title) in [
        (Edition::Planets, 0, "01 Eclipse · Corona"),
        (Edition::Stellar, 3, "04 Eclipse · Honey"),
        (Edition::Stellar, 4, "05 Horizon · Opal"),
        (Edition::Stellar, 5, "06 Umbra · Ruby"),
        (Edition::BlackHole, 5, "06 Dive · Opal"),
        (Edition::Infall, 5, "← 06 Cinder · Sky White →"),
    ] {
        let mut d = Display::new(Size {
            width: 66,
            height: 23,
            aspect_milli: 2234,
        });
        let mut f = Frame {
            edition,
            model,
            palette: model,
            seconds: 7.96,
            paused: false,
            cinder: None,
        };
        let before = d.paint(&f);
        assert!(before.contains(&format!("6 → 12 · {title}")));
        f.seconds = 8.9;
        let dark = d.paint(&f);
        assert!(dark.contains("\x1b]0;codex-relay\x07"));
        assert!(dark.contains("\x1b[2K") && !dark.contains("Account"));
        assert!(!dark.chars().any(|c| ('\u{2800}'..='\u{28ff}').contains(&c)));
        f.seconds = 9.1;
        assert_eq!(d.paint(&f), "\x1b[?2026h\x1b[0m\x1b[?2026l");
        f.seconds = 9.9;
        let after = d.paint(&f);
        let text = styling.replace_all(&after, "");
        assert!(text.contains(title) && text.contains("Account 12 selected"));
    }
}

fn check_palettes(edition: Edition, names: [&str; 6], colors: &[(&str, [u32; 6]); 6]) {
    for (model, name) in names.iter().enumerate() {
        let mut d = Display::new(Size {
            width: 66,
            height: 23,
            aspect_milli: 2234,
        });
        let mut inks = std::collections::HashSet::new();
        for (palette, (color, stops)) in colors.iter().enumerate() {
            let f = Frame {
                edition,
                model,
                palette,
                seconds: 7.62,
                paused: true,
                cinder: None,
            };
            let output = d.paint(&f);
            let expected = if edition == Edition::Infall && model == black_hole::infall::CINDER {
                ("Sky White", cinder::INK)
            } else {
                (*color, *stops)
            };
            assert_eq!(f.colors(), expected);
            if inks.insert(expected.1) {
                assert!(output.contains(&format!("{name} · {}", expected.0)));
                assert!(
                    output
                        .chars()
                        .any(|c| ('\u{2801}'..='\u{28ff}').contains(&c))
                );
            } else {
                assert_eq!(output, "\x1b[?2026h\x1b[0m\x1b[?2026l");
            }
            assert_eq!(d.paint(&f), "\x1b[?2026h\x1b[0m\x1b[?2026l");
        }
        assert_eq!(inks.len(), if *name == "Cinder" { 1 } else { 6 });
    }
}

#[test]
fn every_stellar_study_works_in_all_six_palettes() {
    check_palettes(Edition::Stellar, stellar::NAMES, &display::STELLAR);
}

#[test]
fn every_black_hole_view_works_in_all_six_palettes() {
    check_palettes(Edition::BlackHole, black_hole::NAMES, &display::DISK);
}

#[test]
fn infall_can_browse_in_both_directions_with_or_without_a_pinned_color() {
    check_palettes(Edition::Infall, black_hole::infall::NAMES, &display::INFALL);
    let mut f = Frame {
        edition: Edition::Infall,
        model: 4,
        palette: 4,
        seconds: initial_time(Edition::Infall) as f32,
        paused: true,
        cinder: None,
    };
    let mut d = Display::for_edition(
        Size {
            width: 174,
            height: 45,
            aspect_milli: 2231,
        },
        f.edition,
    );
    let initial = d.play(&f, 1.);
    assert!(initial.contains("05 Infall · Gold"));
    let commands = regex::Regex::new(r"\x1b\[(\d+);(\d+)H").unwrap();
    assert!(
        commands
            .captures_iter(&initial)
            .any(|m| m[2].parse::<usize>().unwrap() > 148)
    );
    assert!(
        commands
            .captures_iter(&initial)
            .any(|m| m[1].parse::<usize>().unwrap() > 36)
    );
    assert_eq!(d.play(&f, 1.), "\x1b[?2026h\x1b[0m\x1b[?2026l");
    d.zoom = 1;
    assert!(d.play(&f, 1.).len() > 500);
    for n in [5, 0, 1] {
        browse(&mut f, 1, false);
        assert_eq!((f.model, f.palette), (n, n));
    }
    for n in [0, 5, 4] {
        browse(&mut f, 5, true);
        assert_eq!((f.model, f.palette), (n, 1));
    }
    assert!(d.play(&f, 1.).contains("05 Infall · Pearl"));
}

#[test]
fn infall_studies_loop_and_only_cinder_goes_dark() {
    use black_hole::infall;
    let mut c = Canvas::new(67, 20, 2.23);
    for (model, name) in infall::NAMES.iter().enumerate() {
        infall::draw(&mut c, model, 0., 1.);
        let first = c.cells.clone();
        for t in [1.25, 6.9, 7.9, 8.55, 9.28, 10.7] {
            infall::draw(&mut c, model, t, 1.);
            let dark = model == 5 && (8.55..=9.28).contains(&t);
            assert_eq!(c.cells.iter().all(|p| p.mask == 0), dark, "{name} at {t}");
            assert_ne!(first, c.cells);
        }
        infall::draw(&mut c, model, scene::SECONDS, 1.);
        assert_eq!(first, c.cells, "{name} restarts mid-frame");
    }
}

#[test]
fn replay_matches_live_drawing_after_color_speed_and_view_changes() {
    let size = Size {
        width: 42,
        height: 17,
        aspect_milli: 2200,
    };
    let mut playback = Display::new(size);
    let mut live = Display::new(size);
    for (model, palette, tick, speed) in [
        (1, 1, 62., 1.),
        (1, 1, 63., 1.),
        (1, 0, 62., 1.),
        (1, 0, 62.5, 0.5),
        (1, 0, 63., 1.),
        (5, 0, 63., 1.),
        (5, 0, 267., 1.),
        (5, 5, 63., 1.),
        (5, 5, 267., 1.),
        (1, 1, 63., 1.),
    ] {
        let frame = Frame {
            edition: Edition::BlackHole,
            model,
            palette,
            seconds: tick / display::FPS as f32,
            paused: false,
            cinder: None,
        };
        assert!(
            playback.play(&frame, speed) == live.paint(&frame),
            "view {model} at frame {tick}"
        );
    }
}

#[test]
fn black_hole_views_loop_and_only_dive_goes_dark_even_in_a_wide_split() {
    for (cols, rows, aspect) in [(96, 8, 2.), (65, 19, 2.234), (96, 28, 2.4)] {
        let mut c = Canvas::new(cols, rows, aspect);
        for (model, name) in black_hole::NAMES.iter().enumerate() {
            black_hole::draw(&mut c, model, 0.);
            let first = c.cells.clone();
            for t in [1.5, 6.3, 7.39, 8.55, 8.9, 9.28, 10.65] {
                black_hole::draw(&mut c, model, t);
                let dark = model == 5 && (8.55..=9.28).contains(&t);
                assert_eq!(black_hole::exposure(model, t) == 0., dark);
                assert_eq!(
                    c.cells.iter().all(|cell| cell.mask == 0),
                    dark,
                    "{name} at {t}, {cols}×{rows}"
                );
                assert_ne!(c.cells, first, "{name} didn't move");
            }
            black_hole::draw(&mut c, model, scene::SECONDS);
            assert_eq!(first, c.cells, "{name} restarts mid-frame");
        }
    }
}

#[test]
fn totality_leaves_no_pixels_at_any_resolution_and_the_loop_recovers() {
    for (cols, rows, aspect) in [(35, 11, 1.7), (65, 19, 2.234), (96, 28, 2.4)] {
        let mut c = Canvas::new(cols, rows, aspect);
        for (model, name) in stellar::NAMES.iter().enumerate() {
            stellar::draw(&mut c, model, 0.);
            let first = c.cells.clone();
            for t in [5.55, 7.62, 8.55, 8.8, 9., 9.28, 10.5] {
                stellar::draw(&mut c, model, t);
                let dark = model >= 3 && (8.55..=9.28).contains(&t);
                assert_eq!(
                    c.cells.iter().all(|cell| cell.mask == 0),
                    dark,
                    "{name} at {t}"
                );
                assert_eq!(stellar::exposure(model, t) == 0., dark);
                assert_ne!(first, c.cells);
            }
            stellar::draw(&mut c, model, scene::SECONDS);
            assert_eq!(first, c.cells, "{name} restarts mid-frame");
        }
    }
}
