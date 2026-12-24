//! What a click shows in the studio picture: functions of the time since the click.

use crate::look::{ClickFx, Look};
use crate::studio::Click;
use crate::studio_comp::{Canvas, Map, color, rrect};
use std::f32::consts::{PI, TAU};
use tiny_skia::{GradientStop, Paint, PathBuilder, Point, RadialGradient, SpreadMode, Transform};

const LONGEST: f32 = 0.8;
/// Seconds the cursor stays pressed.
const PRESS: f32 = 0.22;

fn out_cubic(p: f32) -> f32 {
    1.0 - (1.0 - p.clamp(0.0, 1.0)).powi(3)
}

/// 0..1 for the `n`-th number of click `i`, always the same.
fn chance(i: usize, n: usize) -> f32 {
    let h = (i as u32 + 1).wrapping_mul(0x9E37_79B1) ^ (n as u32 + 1).wrapping_mul(0x85EB_CA77);
    let h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    ((h ^ (h >> 13)) & 0xFFFF) as f32 / 65535.0
}

/// How far the cursor is pressed at `t`, 0..1.
pub(crate) fn press(clicks: &[Click], t: f32) -> f32 {
    let i = clicks.partition_point(|c| c.t <= t);
    let Some(c) = i.checked_sub(1).map(|i| clicks[i]) else {
        return 0.0;
    };
    let p = (t - c.t) / PRESS;
    if p < 1.0 { (p * PI).sin() } else { 0.0 }
}

pub(crate) fn draw(cv: &mut Canvas, clicks: &[Click], look: &Look, map: &Map, t: f32) {
    let first = clicks.partition_point(|c| c.t < t - LONGEST);
    for (i, c) in clicks.iter().enumerate().skip(first) {
        if c.t > t {
            break;
        }
        let (x, y) = map.at((c.x, c.y));
        let u = map.unit * look.click_power;
        effect(cv, look, i, (x, y, u), t - c.t);
    }
}

fn ring(cv: &mut Canvas, tint: [u8; 3], (x, y, u): (f32, f32, f32), dt: f32, len: f32, most: f32) {
    let p = dt / len;
    if !(0.0..1.0).contains(&p) {
        return;
    }
    if let Some(c) = PathBuilder::from_circle(x, y, (4.0 + 32.0 * out_cubic(p)) * u) {
        let id = Transform::identity();
        cv.stroke(&c, tint, most * (1.0 - p), 3.0 * u, id);
    }
}

fn effect(cv: &mut Canvas, look: &Look, i: usize, at: (f32, f32, f32), dt: f32) {
    let (x, y, u) = at;
    let tint = look.click_tint;
    let id = Transform::identity();
    match look.click {
        ClickFx::Ring => ring(cv, tint, at, dt, 0.55, 1.0),
        ClickFx::Ripple => {
            ring(cv, tint, at, dt, 0.56, 1.0);
            ring(cv, tint, at, dt - 0.14, 0.56, 0.8);
        }
        ClickFx::Sparks => {
            let p = dt / 0.5;
            if p >= 1.0 {
                return;
            }
            let head = 14.0 + 14.0 * out_cubic(p * 1.6);
            let tail = 14.0 + 14.0 * out_cubic((p - 0.3) / 0.7);
            if head - tail < 0.2 {
                return;
            }
            let mut rays = PathBuilder::new();
            for k in 0..8 {
                let (s, c) = (k as f32 * TAU / 8.0).sin_cos();
                rays.move_to(x + c * tail * u, y + s * tail * u);
                rays.line_to(x + c * head * u, y + s * head * u);
            }
            if let Some(r) = rays.finish() {
                cv.stroke(&r, tint, 1.0, 3.4 * u, id);
            }
        }
        ClickFx::Confetti => {
            let p = dt / 0.7;
            if p >= 1.0 {
                return;
            }
            let colours = [
                tint,
                [0x4F, 0xB3, 0xA5],
                [0xF7, 0xD3, 0x4A],
                [0xE4, 0x57, 0x3D],
            ];
            const N: usize = 14;
            for k in 0..N {
                let r = |n: usize| chance(i, k * 4 + n);
                let angle = (k as f32 + r(0)) / N as f32 * TAU;
                let far = 6.0 + (22.0 + 20.0 * r(1)) * out_cubic(p);
                let (s, c) = angle.sin_cos();
                let (px, py) = (c * far, s * far - 10.0 * p + 34.0 * p * p);
                let turn = (r(2) + p * (r(3) - 0.5) * 3.0) * 360.0;
                let Some(bit) = rrect(-2.5, -2.5, 5.0, 5.0, 1.0) else {
                    return;
                };
                let to = Transform::from_scale(u, u)
                    .post_concat(Transform::from_rotate(turn))
                    .post_translate(x + px * u, y + py * u);
                cv.fill(&bit, colours[k % 4], ((1.0 - p) / 0.4).min(1.0), to);
            }
        }
        ClickFx::Flash => {
            let p = dt / 0.45;
            if p >= 1.0 {
                return;
            }
            let r = (12.0 + 16.0 * out_cubic(p * 2.0)) * u;
            let a = 0.6 * (1.0 - p) * (dt / 0.03).min(1.0);
            let ink = |a| color(tint, a, cv.bgr);
            let mid = Point::from_xy(x, y);
            let shader = RadialGradient::new(
                mid,
                0.0,
                mid,
                r,
                vec![
                    GradientStop::new(0.0, ink(a)),
                    GradientStop::new(0.6, ink(a * 0.9)),
                    GradientStop::new(1.0, ink(0.0)),
                ],
                SpreadMode::Pad,
                id,
            );
            if let (Some(shader), Some(spot)) = (shader, PathBuilder::from_circle(x, y, r)) {
                let paint = Paint {
                    shader,
                    ..Paint::default()
                };
                cv.paint(&spot, &paint, id);
            }
        }
        ClickFx::Press | ClickFx::None => {}
    }
}
