//! TrueType contours in a 1000-unit terminal cell. A contour closes back
//! to its first point, so the last point can be a quadratic control point.
use super::glyphs::{POUR_FRAMES, TURN_FRAMES};
use std::f64::consts::{PI, TAU};
use write_fonts::{read::tables::glyf::CurvePoint, tables::glyf::Contour};

fn point(x: f64, y: f64) -> CurvePoint {
    CurvePoint::on_curve(x.round_ties_even() as i16, y.round_ties_even() as i16)
}

fn control(p: CurvePoint) -> CurvePoint {
    CurvePoint::off_curve(p.x, p.y)
}

fn rotate(x: f64, y: f64, angle: f64) -> (f64, f64) {
    let (s, c) = angle.sin_cos();
    (x * c - y * s, x * s + y * c)
}

fn pulse(phase: f64) -> f64 {
    (0.5 + 0.5 * phase.cos()).powi(2)
}

fn sparkle(x: f64, y: f64, radius: f64, tilt: f64) -> Contour {
    let at = |dx, dy| {
        let (u, v) = rotate(radius * dx, radius * dy, tilt);
        point(x + u, y + v)
    };
    let mut points = Vec::with_capacity(8);
    for (dx, dy) in [(0., 1.), (1., 0.), (0., -1.), (-1., 0.)] {
        points.push(at(dx, dy));
        points.push(control(at(0.16 * (dx + dy), 0.16 * (dy - dx))));
    }
    points.into()
}

pub fn moon(crescent: &[CurvePoint], phase: f64) -> Vec<Contour> {
    let angle = 8_f64.to_radians() * phase.sin();
    let place = |x, y| {
        let (u, v) = rotate(x - 445., y - 340., angle);
        point(
            445. + u + 16. * phase.sin(),
            340. + v + 38. * (phase - 0.6).sin(),
        )
    };
    let arc: Vec<_> = crescent
        .iter()
        .map(|p| place(p.x.into(), p.y.into()))
        .collect();
    let mut contours = vec![arc.into()];
    for (x, y, base, amplitude, offset) in [
        (649., 520., 65., 82., 0.1),
        (477., 754., 22., 75., 2.2),
        (854., 352., 22., 80., 4.3),
    ] {
        let t = phase - offset;
        let p = place(x, y);
        contours.push(sparkle(
            p.x.into(),
            p.y.into(),
            base + amplitude * pulse(t),
            0.24 * t.sin(),
        ));
    }
    contours
}

pub fn star(phase: f64) -> Vec<Contour> {
    vec![
        sparkle(421., 334., 205. + 117. * pulse(phase), 0.23 * phase.sin()),
        sparkle(
            713.,
            625.,
            16. + 84. * pulse(phase - 2.5),
            -0.3 * phase.sin(),
        ),
    ]
}

pub fn hourglass(frame: u32) -> Vec<Contour> {
    // Ease a rigid half-turn into the next cycle's first pouring pose.
    let turn = f64::from(frame.saturating_sub(POUR_FRAMES)) / f64::from(TURN_FRAMES);
    let angle = -PI * turn.powi(2) * (3. - 2. * turn);
    let at = |x, y| {
        let (u, v) = rotate(x, y, angle);
        point(500. + 0.98 * u, 355. + 0.98 * v)
    };

    // Trace the rim clockwise and the opening counterclockwise.
    let mut rim = Vec::new();
    let mut opening = Vec::new();
    for d in [1., -1.] {
        let p = |x, y| at(x * d, y * d);
        let c = |x, y| control(p(x, y));
        rim.extend([
            p(-270., 398.),
            p(270., 398.),
            c(310., 398.),
            p(310., 358.),
            c(310., 318.),
            p(270., 318.),
            p(264., 318.),
            c(264., 170.),
            p(148., 73.),
            c(34., 0.),
            p(148., -73.),
            c(264., -170.),
            p(264., -318.),
            p(270., -318.),
            c(310., -318.),
            p(310., -358.),
            c(310., -398.),
        ]);
        opening.extend([
            p(197., 318.),
            p(-197., 318.),
            c(-197., 200.),
            p(-105., 122.),
            c(-32., 60.),
            p(-32., 0.),
            c(-32., -60.),
            p(-105., -122.),
            c(-197., -200.),
        ]);
    }
    let mut contours = vec![rim.into(), opening.into()];

    // Scale lengths by sqrt(fraction) to move a constant area of sand per frame.
    let progress = (f64::from(frame) / f64::from(POUR_FRAMES)).min(1.);
    for (d, fraction) in [(1., 1. - progress), (-1., progress)] {
        if fraction == 0. {
            continue;
        }
        let size = fraction.sqrt();
        let w = d * 151. * size;
        let base = if d > 0. { 54. + 194. * size } else { -248. };
        let tip = base - d * 194. * size;
        let mut pile = vec![at(-w, base)];
        if d > 0. && progress > 0. {
            pile.push(control(at(0., base - 22. * (PI * progress).sin())));
        }
        pile.extend([
            at(w, base),
            control(at(0.74 * w, tip + d * 83. * size)),
            at(0., tip),
            control(at(-0.74 * w, tip + d * 83. * size)),
        ]);
        contours.push(pile.into());
    }

    // A grain disappears as soon as it reaches the rising lower pile.
    for start in (1..=frame.min(POUR_FRAMES - 1)).step_by(4) {
        let y = 28. - 5. * f64::from(frame - start + 1).powi(2);
        if y <= -248. + 194. * progress.sqrt() + 22. {
            continue;
        }
        contours.push(
            vec![
                at(0., y + 22.),
                control(at(22., y + 22.)),
                control(at(22., y - 22.)),
                at(0., y - 22.),
                control(at(-22., y - 22.)),
                control(at(-22., y + 22.)),
            ]
            .into(),
        );
    }
    if (5..POUR_FRAMES).contains(&frame) {
        let t = f64::from(frame - 4) / f64::from(POUR_FRAMES - 4);
        contours.push(sparkle(
            846.,
            396. + 90. * t,
            105. * (PI * t).sin().powi(2),
            0.25 * (TAU * t).sin(),
        ));
    }
    contours
}
