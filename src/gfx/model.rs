//! Procedural wireframe + holographic shell of the players, one per board
//! and a few look-alikes rockslop doesn't install on, built from
//! measurements of the reference photos (the website's). Units are
//! centimetres, origin at the body centre, +y up, +z out of the screen, +x
//! to the player's right.

use super::lines::{LineBatch, TriBatch};
use super::pal;
use macroquad::prelude::*;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};

pub use rockslop::device::board::Board;
pub use rockslop::device::Kind;

/// Things the HUD points at, and the cable plugs into.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Feature {
    Usb,
    Headphone,
    Reset,
    Sd,
    Vol,
    Power,
    Down,
    Up,
    Left,
    Right,
    Select,
    Screen,
    Speaker,
    /// a power slide switch (YP3-S, YP3-A, US212D)
    Slide,
    /// a camera on the back (D30)
    Camera,
    /// separate M and Back keys (YP3-C: M alone; YP4, M7, TS28, US212D)
    Menu,
    Back,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Part {
    Edge,  // main silhouette loops
    Minor, // bevel / longitudinal wires
    Face,  // screen glass, panel lines
    Wheel,
    Glyph,
    Port,
    Button(Feature),
}

struct Poly {
    pts: Vec<Vec3>,
    closed: bool,
    part: Part,
}

#[derive(Clone, Copy)]
pub struct Anchor {
    pub feature: Feature,
    pub pos: Vec3,
    pub normal: Vec3,
}

pub struct Player {
    /// its family; for a look-alike, the family whose colours it wears
    pub kind: Kind,
    /// none for a player rockslop doesn't install on ([`Player::other`])
    pub board: Option<Board>,
    polys: Vec<Poly>,
    pub fill: TriBatch,
    pub anchors: Vec<Anchor>,
    pub lcd_center: Vec3,
    pub lcd_size: Vec2,
    pub dims: Vec3,
    /// y of the two-tone split (TS17), in local units
    pub split: Option<f32>,
}

pub struct Style {
    pub top: Color,
    pub bottom: Color,
    pub accent: Color,
    pub intensity: f32,
    /// 0..1: a scan plane sweeps down the model, materialising it
    pub reveal: f32,
    pub time: f32,
    /// features to make throb, with strength 0..1
    pub highlight: Vec<(Feature, f32)>,
    pub width: f32,
}

// ---------------------------------------------------------------- helpers

/// Rounded rectangle outline, CCW from the right-middle; `seg` per corner.
fn rrect(hw: f32, hh: f32, r: f32, seg: usize) -> Vec<(Vec2, Vec2)> {
    let r = r.min(hw).min(hh).max(0.0);
    let mut out = Vec::new();
    let corners =
        [(vec2(hw - r, hh - r), 0.0), (vec2(-hw + r, hh - r), FRAC_PI_2), (vec2(-hw + r, -hh + r), PI), (vec2(hw - r, -hh + r), 1.5 * PI)];
    for (c, a0) in corners {
        for i in 0..=seg {
            let a = a0 + FRAC_PI_2 * i as f32 / seg as f32;
            let n = vec2(a.cos(), a.sin());
            out.push((c + n * r, n));
        }
    }
    out
}

/// How far inside the rounded rectangle of half size `h`, its corners `r`
/// round, `p` is (negative: outside).
fn rrect_depth(p: Vec2, h: Vec2, r: f32) -> f32 {
    let q = p.abs() - h + Vec2::splat(r);
    r - q.max(Vec2::ZERO).length() - q.x.max(q.y).min(0.0)
}

// Outlines on a face, in its own axes (along it, across it).

/// A circle of radius `r`.
fn ring(r: f32, n: usize) -> Vec<Vec2> {
    let mut c = arc(r, 0.0, TAU, n);
    c.pop();
    c
}

/// An arc of radius `r` from angle `a0` to `a1`, both ends included.
fn arc(r: f32, a0: f32, a1: f32, n: usize) -> Vec<Vec2> {
    (0..=n)
        .map(|i| {
            let a = a0 + (a1 - a0) * i as f32 / n as f32;
            vec2(a.cos(), a.sin()) * r
        })
        .collect()
}

/// A stadium (pill) `len` long and `thick` across.
fn pill(len: f32, thick: f32, n: usize) -> Vec<Vec2> {
    let r = thick / 2.0;
    let half = (len / 2.0 - r).max(0.0);
    let end = |c: f32, a0: f32| arc(r, a0, a0 + PI, n).into_iter().map(move |p| p + vec2(c, 0.0));
    end(half, -FRAC_PI_2).chain(end(-half, FRAC_PI_2)).collect()
}

/// A box of half size `h`, its corners `r` round.
fn rbox(h: Vec2, r: f32) -> Vec<Vec2> {
    rrect(h.x, h.y, r, 3).into_iter().map(|(p, _)| p).collect()
}

/// An outline from its points' (along, across) pairs.
fn pts(p: &[(f32, f32)]) -> Vec<Vec2> {
    p.iter().map(|&(a, b)| vec2(a, b)).collect()
}

/// A stadium (pill) outline in a plane: `u`,`v` are the plane axes.
fn stadium(c: Vec3, u: Vec3, v: Vec3, len: f32, thick: f32, n: usize) -> Vec<Vec3> {
    pill(len, thick, n).into_iter().map(|p| c + u * p.x + v * p.y).collect()
}

// ---------------------------------------------------------------- marks

/// What is printed or moulded on a key, as strokes in units of about half
/// its height.
type Strokes = &'static [&'static [(f32, f32)]];

const PREV: Strokes = &[&[(1.1, 0.8), (0.1, 0.0), (1.1, -0.8)], &[(0.1, 0.8), (-0.9, 0.0), (0.1, -0.8)], &[(-1.1, 0.8), (-1.1, -0.8)]];
const NEXT: Strokes = &[&[(-1.1, 0.8), (-0.1, 0.0), (-1.1, -0.8)], &[(-0.1, 0.8), (0.9, 0.0), (-0.1, -0.8)], &[(1.1, 0.8), (1.1, -0.8)]];
const PLAY_PAUSE: Strokes = &[&[(-0.9, 0.7), (0.1, 0.0), (-0.9, -0.7), (-0.9, 0.7)], &[(0.5, 0.7), (0.5, -0.7)], &[(0.9, 0.7), (0.9, -0.7)]];
const PLAY: Strokes = &[&[(-0.55, 0.8), (0.75, 0.0), (-0.55, -0.8), (-0.55, 0.8)]];
/// a camera: its body with the bump for the finder, and the lens
const CAMERA: Strokes = &[
    &[(-0.9, -0.65), (-0.9, 0.5), (-0.45, 0.5), (-0.3, 0.75), (0.3, 0.75), (0.45, 0.5), (0.9, 0.5), (0.9, -0.65), (-0.9, -0.65)],
    &[(0.35, -0.05), (0.18, 0.25), (-0.18, 0.25), (-0.35, -0.05), (-0.18, -0.35), (0.18, -0.35), (0.35, -0.05)],
];
/// the open triangles of up and down keys
const UP: Strokes = &[&[(-0.75, -0.5), (0.75, -0.5), (0.0, 0.7), (-0.75, -0.5)]];
const DOWN: Strokes = &[&[(-0.75, 0.5), (0.75, 0.5), (0.0, -0.7), (-0.75, 0.5)]];
/// the U-turn arrow of a Back key
/// up, left, right, down
const CHEVRONS: [Strokes; 4] = [&[&[(-0.8, -0.4), (0.0, 0.6), (0.8, -0.4)]], &[&[(0.4, 0.8), (-0.6, 0.0), (0.4, -0.8)]], &[&[(-0.4, 0.8), (0.6, 0.0), (-0.4, -0.8)]], &[&[(-0.8, 0.4), (0.0, -0.6), (0.8, 0.4)]]];
const BACK: Strokes = &[
    &[(-0.5, 0.9), (-0.9, 0.5), (-0.5, 0.1)],
    &[(-0.9, 0.5), (0.25, 0.5), (0.53, 0.43), (0.73, 0.23), (0.8, -0.05), (0.73, -0.33), (0.53, -0.53), (0.25, -0.6), (-0.7, -0.6)],
];
/// the three bars of a menu key
const MENU: Strokes = &[&[(-0.8, 0.6), (0.8, 0.6)], &[(-0.8, 0.0), (0.8, 0.0)], &[(-0.8, -0.6), (0.8, -0.6)]];
/// power: a ring open at the top, and the bar through the gap
const POWER: Strokes = &[
    &[(0.45, 0.55), (0.7, 0.2), (0.7, -0.25), (0.45, -0.6), (0.0, -0.75), (-0.45, -0.6), (-0.7, -0.25), (-0.7, 0.2), (-0.45, 0.55)],
    &[(0.0, 0.85), (0.0, 0.05)],
];
const PLUS: Strokes = &[&[(-0.7, 0.0), (0.7, 0.0)], &[(0.0, -0.7), (0.0, 0.7)]];
const MINUS: Strokes = &[&[(-0.7, 0.0), (0.7, 0.0)]];
/// a headphone: the band and the two cups
const HEADPHONE: Strokes = &[
    &[(-0.7, -0.2), (-0.7, 0.2), (-0.5, 0.6), (0.0, 0.8), (0.5, 0.6), (0.7, 0.2), (0.7, -0.2)],
    &[(-0.75, -0.75), (-0.75, -0.15), (-0.45, -0.15), (-0.45, -0.75), (-0.75, -0.75)],
    &[(0.45, -0.75), (0.45, -0.15), (0.75, -0.15), (0.75, -0.75), (0.45, -0.75)],
];

/// The capitals key labels and brands use, in a box 1 high: width and
/// strokes.
fn letter(c: char) -> (f32, Strokes) {
    const O: &[(f32, f32)] = &[(0.25, 0.0), (0.55, 0.0), (0.8, 0.25), (0.8, 0.75), (0.55, 1.0), (0.25, 1.0), (0.0, 0.75), (0.0, 0.25), (0.25, 0.0)];
    const C: &[(f32, f32)] = &[(0.7, 0.82), (0.5, 1.0), (0.25, 1.0), (0.0, 0.75), (0.0, 0.25), (0.25, 0.0), (0.5, 0.0), (0.7, 0.18)];
    match c {
        'A' => (0.7, &[&[(0.0, 0.0), (0.35, 1.0), (0.7, 0.0)], &[(0.13, 0.38), (0.57, 0.38)]]),
        'B' => (0.6, &[&[(0.0, 0.53), (0.42, 0.53), (0.57, 0.65), (0.57, 0.88), (0.42, 1.0), (0.0, 1.0), (0.0, 0.0), (0.45, 0.0), (0.6, 0.12), (0.6, 0.41), (0.42, 0.53)]]),
        'C' => (0.7, &[C]),
        'D' => (0.7, &[&[(0.0, 0.0), (0.0, 1.0), (0.4, 1.0), (0.7, 0.72), (0.7, 0.28), (0.4, 0.0), (0.0, 0.0)]]),
        'E' => (0.6, &[&[(0.6, 1.0), (0.0, 1.0), (0.0, 0.0), (0.6, 0.0)], &[(0.0, 0.5), (0.5, 0.5)]]),
        'G' => (0.75, &[C, &[(0.7, 0.18), (0.72, 0.45), (0.42, 0.45)]]),
        'I' => (0.0, &[&[(0.0, 0.0), (0.0, 1.0)]]),
        'K' => (0.6, &[&[(0.0, 0.0), (0.0, 1.0)], &[(0.6, 1.0), (0.0, 0.4)], &[(0.2, 0.6), (0.62, 0.0)]]),
        'L' => (0.6, &[&[(0.0, 1.0), (0.0, 0.0), (0.6, 0.0)]]),
        'M' => (0.8, &[&[(0.0, 0.0), (0.0, 1.0), (0.4, 0.4), (0.8, 1.0), (0.8, 0.0)]]),
        'N' => (0.7, &[&[(0.0, 0.0), (0.0, 1.0), (0.7, 0.0), (0.7, 1.0)]]),
        'O' => (0.8, &[O]),
        'P' => (0.6, &[&[(0.0, 0.0), (0.0, 1.0), (0.42, 1.0), (0.6, 0.86), (0.6, 0.62), (0.42, 0.48), (0.0, 0.48)]]),
        'Q' => (0.8, &[O, &[(0.5, 0.25), (0.85, -0.1)]]),
        'R' => (0.6, &[&[(0.0, 0.0), (0.0, 1.0), (0.42, 1.0), (0.6, 0.86), (0.6, 0.62), (0.42, 0.48), (0.0, 0.48)], &[(0.3, 0.48), (0.62, 0.0)]]),
        'S' => (0.6, &[&[(0.6, 0.85), (0.45, 1.0), (0.15, 1.0), (0.0, 0.85), (0.0, 0.65), (0.6, 0.35), (0.6, 0.15), (0.45, 0.0), (0.15, 0.0), (0.0, 0.15)]]),
        'T' => (0.7, &[&[(0.0, 1.0), (0.7, 1.0)], &[(0.35, 1.0), (0.35, 0.0)]]),
        'U' => (0.7, &[&[(0.0, 1.0), (0.0, 0.25), (0.12, 0.05), (0.35, 0.0), (0.58, 0.05), (0.7, 0.25), (0.7, 1.0)]]),
        'F' => (0.6, &[&[(0.6, 1.0), (0.0, 1.0), (0.0, 0.0)], &[(0.0, 0.5), (0.5, 0.5)]]),
        'W' => (1.0, &[&[(0.0, 1.0), (0.25, 0.0), (0.5, 0.8), (0.75, 0.0), (1.0, 1.0)]]),
        'Z' => (0.65, &[&[(0.0, 1.0), (0.65, 1.0), (0.0, 0.0), (0.65, 0.0)]]),
        '/' => (0.45, &[&[(0.0, 0.0), (0.45, 1.0)]]),
        'V' => (0.75, &[&[(0.0, 1.0), (0.375, 0.0), (0.75, 1.0)]]),
        _ => (0.6, &[]),
    }
}

/// The mark on one key.
#[derive(Clone, Copy)]
enum Mark {
    Text(&'static str),
    /// text a size up (the YP3-A look-alike's MENU)
    Big(&'static str),
    Sym(Strokes),
    /// a small triangle pointing away from the pad's centre
    Arrow,
    Blank,
}

// ---------------------------------------------------------------- building

/// A face of the body.
#[derive(Clone, Copy)]
enum Side {
    Front,
    Left,
    Right,
    Top,
    Bottom,
    Back,
}

/// A point on the body's surface, its outward normal, and the face's axes
/// there: `u` along the face, `v` across it.
#[derive(Clone, Copy)]
struct Spot {
    p: Vec3,
    n: Vec3,
    u: Vec3,
    v: Vec3,
}

impl Spot {
    /// moved out of the surface by `d`
    fn out(self, d: f32) -> Spot {
        Spot { p: self.p + self.n * d, ..self }
    }

    /// moved along the face's axes
    fn shift(self, a: f32, b: f32) -> Spot {
        Spot { p: self.p + self.u * a + self.v * b, ..self }
    }

    /// turned by `a` about the normal: `FRAC_PI_2` makes a slot across the
    /// face of one along it
    fn rotated(self, a: f32) -> Spot {
        let (s, c) = a.sin_cos();
        Spot { u: self.u * c + self.v * s, v: self.v * c - self.u * s, ..self }
    }
}

/// The shape of a body.
#[derive(Clone, Copy)]
enum Shape {
    /// Flat front and back, the outline's corners `corner` round, and the
    /// edge round each face a quarter circle: `front` and `back` its radii.
    Slab { corner: f32, front: f32, back: f32 },
    /// A tube along y with flat end caps, of section |x/hw|^n + |z/hd|^n =
    /// 1: a lens with soft ends for an `n` a little over 2 (an iPod nano's).
    Tube { n: f32 },
}

impl Shape {
    /// A slab whose edge is as round at the back as at the front.
    fn slab(corner: f32, bevel: f32) -> Shape {
        Shape::Slab { corner, front: bevel, back: bevel }
    }
}

/// A body and its screen, measured from its photos.
struct Body {
    size: Vec3,
    shape: Shape,
    /// the glass on the front: centre, half size, corner radius
    glass: (Vec2, Vec2, f32),
    /// the panel's lit area: centre and size
    lcd: (Vec2, Vec2),
    /// a two-tone split, as a fraction of the height from the top (TS17)
    split: Option<f32>,
}

/// A model under construction.
/// Straight pieces a bowed edge is drawn in.
const BOW_STEPS: usize = 12;

/// How far in from its middle a bowed edge is, `x` of the way to the side.
fn sag(bow: f32, x: f32) -> f32 {
    bow * x * x
}

struct Build {
    half: Vec3,
    /// how much lower the top edge (and higher the bottom one) is at the
    /// sides than in the middle: a slab's
    bow: f32,
    shape: Shape,
    polys: Vec<Poly>,
    fill: TriBatch,
    anchors: Vec<Anchor>,
    lcd_center: Vec3,
    lcd_size: Vec2,
    split: Option<f32>,
}

impl Build {
    fn new(body: &Body) -> Build {
        Build::bowed(body, 0.0)
    }

    /// The shell, the glass and the panel's frame.
    fn bowed(body: &Body, bow: f32) -> Build {
        let half = body.size / 2.0;
        let shape = match body.shape {
            Shape::Slab { corner, front, back } => Shape::Slab { corner, front: front.min(half.z), back: back.min(half.z) },
            s => s,
        };
        let split = body.split.map(|f| half.y - f * body.size.y);
        let mut b =
            Build { half, bow, shape, polys: Vec::new(), fill: TriBatch::default(), anchors: Vec::new(), lcd_center: Vec3::ZERO, lcd_size: body.lcd.1, split };
        match shape {
            Shape::Slab { corner, front, back } => b.slab(corner, front, back),
            Shape::Tube { n } => b.tube(n),
        }

        // --- the glass, and the panel's frame, laid on the front
        let (gc, gh, gr) = body.glass;
        // (its top follows the body's)
        let mut glass: Vec<Vec2> = rrect(gh.x, gh.y, gr, 4).into_iter().map(|(p, _)| p).collect();
        if bow > 0.0 {
            let (r, l) = (glass[4], glass[5]);
            glass.splice(5..5, (1..BOW_STEPS).map(|k| r.lerp(l, k as f32 / BOW_STEPS as f32)));
            for p in glass.iter_mut().filter(|p| p.y > 0.0) {
                p.y -= sag(bow, (p.x + gc.x) / half.x);
            }
        }
        b.trace(b.at(Side::Front, gc.x, gc.y), &glass, 0.004, true, Part::Face);
        let (lc, size) = body.lcd;
        let s = b.at(Side::Front, lc.x, lc.y);
        // the panel itself is flat: at the front's crown on a curved one
        b.lcd_center = s.out(0.006).p;
        let frame: Vec<Vec2> = rrect(size.x / 2.0 + 0.05, size.y / 2.0 + 0.05, 0.03, 1).into_iter().map(|(p, _)| p).collect();
        b.trace(s, &frame, 0.006, true, Part::Face);
        let a = b.at(Side::Front, lc.x + size.x * 0.5, lc.y + size.y * 0.3);
        b.anchor(Feature::Screen, a.p, a.n);
        b
    }

    /// A slab's shell: loops round it through its edge's cross-section, and
    /// wires across the edge at the corners.
    fn slab(&mut self, corner: f32, front: f32, back: f32) {
        let Vec3 { x: hw, y: hh, z: hd } = self.half;
        // the edge's cross-section, front to back: (outward offset, z,
        // normal, step into its quarter, its radius)
        let steps = 6;
        let quarter = |i: usize, side: f32, r: f32| {
            let t = FRAC_PI_2 * i as f32 / steps as f32;
            (-r * (1.0 - t.sin()), side * (hd - r + r * t.cos()), vec2(t.sin(), side * t.cos()), i, r)
        };
        let mut cross: Vec<(f32, f32, Vec2, usize, f32)> = (0..=steps).map(|i| quarter(i, 1.0, front)).collect();
        // (with no flat band between them the quarters meet)
        let last = if front + back >= 2.0 * hd - 1e-4 { steps - 1 } else { steps };
        cross.extend((0..=last).rev().map(|i| quarter(i, -1.0, back)));
        let seg = 7;
        let bent = if self.bow > 0.0 { BOW_STEPS - 1 } else { 0 };
        let bow = self.bow;
        let loop_at = |o: f32| -> Vec<(Vec2, Vec2)> {
            let mut l = rrect(hw + o, hh + o, corner + o, seg);
            // points along the bottom and top edges, for the bow
            for i in [3 * (seg + 1), seg + 1] {
                let (a, b) = (l[i - 1], l[i]);
                l.splice(i..i, (1..=bent).map(|k| (a.0.lerp(b.0, k as f32 / BOW_STEPS as f32), a.1)));
            }
            l.into_iter().map(|(p, n)| (vec2(p.x, p.y - p.y.signum() * sag(bow, p.x / hw)), n)).collect()
        };
        let loops: Vec<Vec<(Vec2, Vec2)>> = cross.iter().map(|&(o, ..)| loop_at(o)).collect();
        let mut rings: Vec<Vec<u16>> = Vec::new();
        for (ring, &(_, z, n2, i, r)) in loops.iter().zip(&cross) {
            let mut ids = Vec::new();
            for &(p, n) in ring {
                let nn = vec3(n.x * n2.x, n.y * n2.x, n2.y).normalize();
                ids.push(self.fill.vert(vec3(p.x, p.y, z), nn, WHITE));
            }
            rings.push(ids);
            // (a tight round gets its face's edge only)
            if i % 3 == 0 && (r >= 0.1 || i == 0) {
                let edge = i == 0 || i == steps;
                self.line(ring.iter().map(|(p, _)| vec3(p.x, p.y, z)).collect(), true, if edge { Part::Edge } else { Part::Minor });
            }
        }
        for k in 0..rings.len() - 1 {
            let (a, b) = (&rings[k], &rings[k + 1]);
            for i in 0..a.len() {
                let j = (i + 1) % a.len();
                self.fill.quad(a[i], a[j], b[j], b[i]);
            }
        }
        // front and back caps
        for (z, nz, r) in [(hd, 1.0f32, front), (-hd, -1.0, back)] {
            let c = self.fill.vert(vec3(0.0, 0.0, z), vec3(0.0, 0.0, nz), WHITE);
            let ids: Vec<u16> = loop_at(-r).iter().map(|(p, _)| self.fill.vert(vec3(p.x, p.y, z), vec3(0.0, 0.0, nz), WHITE)).collect();
            for i in 0..ids.len() {
                self.fill.tri(c, ids[i], ids[(i + 1) % ids.len()]);
            }
        }
        // longitudinal wires at corner arc samples and edge midpoints
        for i in 0..4 * (seg + 1) {
            let in_corner = i % (seg + 1);
            if !(in_corner == 0 || in_corner == seg || in_corner == seg / 2 + 1) {
                continue;
            }
            let i = i + if i > seg { bent } else { 0 } + if i >= 3 * (seg + 1) { bent } else { 0 };
            let pts = loops.iter().zip(&cross).map(|(l, &(_, z, ..))| vec3(l[i].0.x, l[i].0.y, z)).collect();
            self.line(pts, false, Part::Minor);
        }
        // two-tone split ring (TS17)
        if let Some(sy) = self.split {
            let mut pts = Vec::new();
            for &(o, z, ..) in cross.iter() {
                pts.push(vec3(hw + o, sy, z));
            }
            for &(o, z, ..) in cross.iter().rev() {
                pts.push(vec3(-hw - o, sy, z));
            }
            self.line(pts, true, Part::Edge);
        }
    }

    /// A tube's shell: its section at both ends, the plastic caps inside
    /// the metal there, and wires along it: the silhouette at the sides,
    /// lighter ones round them.
    fn tube(&mut self, n: f32) {
        let Vec3 { x: hw, y: hh, z: hd } = self.half;
        let m = 48;
        let section = |w: f32, d: f32| -> Vec<Vec2> {
            (0..m)
                .map(|i| {
                    let (s, c) = (TAU * i as f32 / m as f32).sin_cos();
                    vec2(w * c.signum() * c.abs().powf(2.0 / n), d * s.signum() * s.abs().powf(2.0 / n))
                })
                .collect()
        };
        let normal = |p: Vec2| {
            let slope = |a: f32, h: f32| a.signum() * (a.abs() / h).powf(n - 1.0) / h;
            vec3(slope(p.x, hw), 0.0, slope(p.y, hd)).normalize()
        };
        let (outer, cap) = (section(hw, hd), section(hw - 0.06, hd - 0.06));
        let mut rings = Vec::new();
        for y in [hh, -hh] {
            rings.push(outer.iter().map(|p| self.fill.vert(vec3(p.x, y, p.y), normal(*p), WHITE)).collect::<Vec<u16>>());
            let ny = vec3(0.0, y.signum(), 0.0);
            let c = self.fill.vert(vec3(0.0, y, 0.0), ny, WHITE);
            let ids: Vec<u16> = outer.iter().map(|p| self.fill.vert(vec3(p.x, y, p.y), ny, WHITE)).collect();
            for i in 0..m {
                self.fill.tri(c, ids[i], ids[(i + 1) % m]);
            }
            self.line(outer.iter().map(|p| vec3(p.x, y, p.y)).collect(), true, Part::Edge);
            self.line(cap.iter().map(|p| vec3(p.x, y + ny.y * 0.002, p.y)).collect(), true, Part::Minor);
        }
        for i in 0..m {
            let j = (i + 1) % m;
            self.fill.quad(rings[0][i], rings[0][j], rings[1][j], rings[1][i]);
        }
        for i in [0, 2, 4, m - 2, m - 4, m / 2, m / 2 - 2, m / 2 - 4, m / 2 + 2, m / 2 + 4] {
            let p = outer[i];
            let k = 16;
            let pts = (0..=k).map(|j| vec3(p.x, hh - 2.0 * hh * j as f32 / k as f32, p.y)).collect();
            self.line(pts, false, if i % (m / 2) == 0 { Part::Edge } else { Part::Minor });
        }
    }

    fn line(&mut self, pts: Vec<Vec3>, closed: bool, part: Part) {
        self.polys.push(Poly { pts, closed, part });
    }

    fn anchor(&mut self, feature: Feature, pos: Vec3, normal: Vec3) {
        self.anchors.push(Anchor { feature, pos, normal });
    }

    /// The y a fraction `f` of the height down from the top.
    fn down(&self, f: f32) -> f32 {
        self.half.y * (1.0 - 2.0 * f)
    }

    /// Where the surface is along `axis` (0: x, 1: y, 2: z), on the side
    /// `sign`, at `q`'s other two coordinates.
    fn reach(&self, q: Vec3, axis: usize, sign: f32) -> f32 {
        let h = self.half;
        let r = match self.shape {
            Shape::Slab { corner, front, back } if axis == 2 => {
                // in from the outline, up the edge's round onto the face
                let r = if sign > 0.0 { front } else { back };
                let s = (1.0 - rrect_depth(vec2(q.x, q.y), vec2(h.x, h.y), corner).max(0.0) / r).max(0.0);
                h.z - r + r * (1.0 - s * s).sqrt()
            }
            Shape::Slab { corner, front, back } => {
                // the outline, drawn in by the edge's round at this depth
                let r = if q.z >= 0.0 { front } else { back };
                let c = ((q.z.abs() - (h.z - r)) / r).clamp(0.0, 1.0);
                let i = r * (1.0 - (1.0 - c * c).sqrt());
                let r = (corner - i).max(0.0);
                let (along, across, a) = if axis == 0 { (h.x, h.y, q.y) } else { (h.y, h.x, q.x) };
                let k = (a.abs() - (across - i - r)).max(0.0);
                along - i - r + (r * r - k * k).max(0.0).sqrt() - if axis == 1 { sag(self.bow, q.x / h.x) } else { 0.0 }
            }
            Shape::Tube { n } => {
                let round = |a: f32, ha: f32, hb: f32| hb * (1.0 - (a.abs() / ha).min(1.0).powf(n)).powf(1.0 / n);
                match axis {
                    0 => round(q.z, h.z, h.x),
                    1 => h.y,
                    _ => round(q.x, h.x, h.z),
                }
            }
        };
        sign * r
    }

    /// Where a line through `q` along `n`'s main axis meets the surface on
    /// `n`'s side, and the outward normal there.
    fn surface(&self, q: Vec3, n: Vec3) -> (Vec3, Vec3) {
        let a = n.abs();
        let axis = if a.x >= a.y && a.x >= a.z { 0 } else if a.y >= a.z { 1 } else { 2 };
        let sign = n[axis].signum();
        let mut p = q;
        p[axis] = self.reach(q, axis, sign);
        // the normal, from the surface's slopes
        let mut normal = Vec3::ZERO;
        normal[axis] = 1.0;
        for k in [(axis + 1) % 3, (axis + 2) % 3] {
            let mut e = Vec3::ZERO;
            e[k] = 1e-3;
            normal[k] = -(self.reach(q + e, axis, sign) - self.reach(q - e, axis, sign)) / 2e-3;
        }
        (p, (normal * sign).normalize())
    }

    /// A spot on a face: `a` along it (x on the front, top, bottom and back,
    /// y on the left and right edges), `b` across it (y on the front and
    /// back, z on the edges).
    fn at(&self, side: Side, a: f32, b: f32) -> Spot {
        let (q, n, u, v) = match side {
            Side::Front => (vec3(a, b, 0.0), Vec3::Z, Vec3::X, Vec3::Y),
            Side::Left => (vec3(0.0, a, b), -Vec3::X, Vec3::Y, Vec3::Z),
            Side::Right => (vec3(0.0, a, b), Vec3::X, Vec3::Y, Vec3::Z),
            Side::Top => (vec3(a, 0.0, b), Vec3::Y, Vec3::X, Vec3::Z),
            Side::Bottom => (vec3(a, 0.0, b), -Vec3::Y, Vec3::X, Vec3::Z),
            // u to the right as seen from behind, so what is printed there reads
            Side::Back => (vec3(a, b, 0.0), -Vec3::Z, -Vec3::X, Vec3::Y),
        };
        let (p, n) = self.surface(q, n);
        // the face's axes, along the surface
        let u = (u - n * u.dot(n)).normalize();
        let v = (v - n * v.dot(n) - u * v.dot(u)).normalize();
        Spot { p, n, u, v }
    }

    /// A point `q` (along u, along v) of the face at `s`, on the surface,
    /// lifted `lift` off it.
    fn lay(&self, s: Spot, q: Vec2, lift: f32) -> Vec3 {
        let (p, n) = self.surface(s.p + s.u * q.x + s.v * q.y, s.n);
        p + n * lift
    }

    /// An outline on the face at `s`, laid on the surface, flat or curved,
    /// and lifted `lift` off it.
    fn trace(&mut self, s: Spot, pts: &[Vec2], lift: f32, closed: bool, part: Part) {
        let n = pts.len();
        let mut fine = Vec::new();
        for i in 0..if closed { n } else { n - 1 } {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            let k = (a.distance(b) / 0.15).ceil().max(1.0) as usize;
            fine.extend((0..k).map(|j| a.lerp(b, j as f32 / k as f32)));
        }
        if !closed {
            fine.push(pts[n - 1]);
        }
        let line = fine.into_iter().map(|q| self.lay(s, q, lift)).collect();
        self.line(line, closed, part);
    }

    // --- ports, keys and grills on the sides and back

    /// USB-C: a rounded slot round its tongue.
    fn usb_c(&mut self, s: Spot) {
        self.trace(s, &pill(0.9, 0.32, 8), 0.004, true, Part::Port);
        self.trace(s, &pill(0.66, 0.12, 6), 0.004, true, Part::Minor);
        self.anchor(Feature::Usb, s.p, s.n);
    }

    /// micro-USB: a trapezoid, its wide side to the front, and the tongue.
    fn micro_usb(&mut self, s: Spot) {
        self.usb_b(s, &[(-0.38, 0.13), (0.38, 0.13), (0.27, -0.13), (-0.27, -0.13)], 0.24);
    }

    /// mini-USB: wider and taller than micro-USB, its lower corners cut.
    fn mini_usb(&mut self, s: Spot) {
        self.usb_b(s, &[(-0.42, 0.18), (0.42, 0.18), (0.42, 0.02), (0.26, -0.18), (-0.26, -0.18), (-0.42, 0.02)], 0.28);
    }

    /// The older USB ports: an outline, the wide side to the front, and a
    /// tongue `tongue` either side of the middle.
    fn usb_b(&mut self, s: Spot, outline: &[(f32, f32)], tongue: f32) {
        self.trace(s, &pts(outline), 0.004, true, Part::Port);
        self.trace(s, &[vec2(-tongue, 0.03), vec2(tongue, 0.03)], 0.004, false, Part::Minor);
        self.anchor(Feature::Usb, s.p, s.n);
    }

    /// 3.5 mm headphone jack.
    fn jack(&mut self, s: Spot) {
        self.trace(s, &ring(0.2, 20), 0.004, true, Part::Port);
        self.trace(s, &ring(0.12, 16), 0.004, true, Part::Minor);
        self.anchor(Feature::Headphone, s.p, s.n);
    }

    /// microSD slot, `len` long.
    fn sd(&mut self, s: Spot, len: f32) {
        self.trace(s, &pill(len, 0.16, 5), 0.004, true, Part::Port);
        self.anchor(Feature::Sd, s.p, s.n);
    }

    /// Reset pinhole.
    fn pinhole(&mut self, s: Spot) {
        self.trace(s, &ring(0.07, 14), 0.004, true, Part::Button(Feature::Reset));
        self.trace(s, &ring(0.16, 18), 0.004, true, Part::Minor);
        self.anchor(Feature::Reset, s.p, s.n);
    }

    /// A small hole or slot with no part to play (a mic, a vent), or a screw.
    fn hole(&mut self, s: Spot, len: f32, thick: f32) {
        self.trace(s, &pill(len, thick, 4), 0.004, true, Part::Minor);
    }

    /// A side key `len` along its edge, proud of it.
    fn key(&mut self, s: Spot, len: f32, thick: f32, f: Feature) {
        self.pill_key(s, len, thick, f);
        self.anchor(f, s.out(0.05).p, s.n);
    }

    /// The same, not pointed at: its twin is.
    fn pill_key(&mut self, s: Spot, len: f32, thick: f32, f: Feature) {
        self.trace(s, &pill(len, thick, 6), 0.05, true, Part::Button(f));
        self.trace(s, &pill(len + 0.1, thick + 0.08, 6), 0.004, true, Part::Minor);
    }

    /// Round side keys that do one thing (Vol+ and Vol-): pointed at
    /// between them. Keys for nothing the HUD points at only show.
    fn buttons(&mut self, at: &[Spot], r: f32, f: Option<Feature>) {
        for &s in at {
            self.trace(s, &ring(r, 20), 0.05, true, f.map_or(Part::Face, Part::Button));
            self.trace(s, &ring(r + 0.05, 20), 0.004, true, Part::Minor);
        }
        if let Some(f) = f {
            let mid = at.iter().map(|s| s.out(0.05).p).sum::<Vec3>() / at.len() as f32;
            self.anchor(f, mid, at[0].n);
        }
    }

    /// A mark moulded on a side key (proud of the edge as the key is),
    /// `k` cm a unit.
    fn raised(&mut self, s: Spot, k: f32, st: Strokes) {
        for l in st {
            let line: Vec<Vec2> = l.iter().map(|&(x, y)| vec2(x, y) * k).collect();
            self.trace(s, &line, 0.054, false, Part::Glyph);
        }
    }

    /// Where a front shell meets a back lid: round the edge's flat band,
    /// `from_back` up it.
    fn seam(&mut self, from_back: f32) {
        let Shape::Slab { corner, .. } = self.shape else { return };
        let Vec3 { x: hw, y: hh, z: hd } = self.half;
        let line = rrect(hw, hh, corner, 7).into_iter().map(|(p, _)| vec3(p.x, p.y, from_back - hd)).collect();
        self.line(line, true, Part::Minor);
    }

    /// A volume rocker `len` long: two keys end to end.
    fn rocker(&mut self, s: Spot, len: f32, thick: f32) {
        for k in [-1.0, 1.0] {
            self.trace(s.shift(k * len / 4.0, 0.0), &pill(len / 2.0 - 0.04, thick, 6), 0.05, true, Part::Button(Feature::Vol));
        }
        self.trace(s, &pill(len + 0.1, thick + 0.08, 6), 0.004, true, Part::Minor);
        self.anchor(Feature::Vol, s.out(0.05).p, s.n);
    }

    /// A power slide switch: its track, and the knob at one end of it.
    /// Returns where the knob is, on the surface under it.
    fn slide(&mut self, s: Spot, track: f32, knob: f32) -> Spot {
        self.trace(s, &rbox(vec2(track / 2.0, 0.11), 0.08), 0.004, true, Part::Minor);
        let k = s.shift(-(track - knob) / 2.0, 0.0);
        self.trace(k, &rbox(vec2(knob / 2.0, 0.08), 0.06), 0.04, true, Part::Button(Feature::Slide));
        self.anchor(Feature::Slide, k.out(0.04).p, k.n);
        k
    }

    /// A speaker grill: round holes at `at` round `s`.
    fn grill_at(&mut self, s: Spot, at: &[Vec2]) {
        for q in at {
            self.trace(s.shift(q.x, q.y), &ring(0.03, 6), 0.004, true, Part::Minor);
        }
        self.anchor(Feature::Speaker, s.p, s.n);
    }

    /// A speaker grill of `cols` x `rows` holes `pitch` apart; `trim` leaves
    /// out the corner holes.
    fn grill(&mut self, s: Spot, cols: usize, rows: usize, pitch: f32, trim: bool) {
        let mut at = Vec::new();
        for j in 0..rows {
            for i in 0..cols {
                if !(trim && (i == 0 || i == cols - 1) && (j == 0 || j == rows - 1)) {
                    at.push(vec2(i as f32 - (cols - 1) as f32 / 2.0, j as f32 - (rows - 1) as f32 / 2.0) * pitch);
                }
            }
        }
        self.grill_at(s, &at);
    }

    /// A camera lens.
    fn camera(&mut self, s: Spot) {
        self.trace(s, &ring(0.34, 32), 0.004, true, Part::Button(Feature::Camera));
        self.trace(s, &ring(0.2, 24), 0.004, true, Part::Face);
        self.trace(s, &ring(0.07, 12), 0.004, true, Part::Minor);
        self.anchor(Feature::Camera, s.p, s.n);
    }

    /// A label stuck on: its edge, and the brand printed on it.
    fn sticker(&mut self, s: Spot, half: Vec2, brand: &str) {
        self.trace(s, &rbox(half, 0.08), 0.004, true, Part::Minor);
        self.text(s.shift(0.0, half.y * 0.15), 0.18, brand, Part::Glyph);
    }

    /// A belt clip down the back: a plate sprung from a bend near the top,
    /// `wide` across there and `tip` at its end.
    fn clip(&mut self, wide: f32, tip: f32) {
        let Vec3 { y: hh, z: hd, .. } = self.half;
        // its middle line (y, z): the bend, the arm pressing in, the lip
        let r = 0.2;
        let mut mid: Vec<Vec2> = arc(r, 0.0, PI, 8).into_iter().map(|p| vec2(hh - 0.32 + p.y, -hd - r + p.x)).collect();
        let (top, low, end) = (mid[mid.len() - 1], vec2(-hh + 0.55, -hd - 0.1), vec2(-hh + 0.2, -hd - 0.26));
        mid.extend((1..=8).map(|j| top.lerp(low, j as f32 / 8.0)));
        mid.push(end);
        let n = mid.len() - 1;
        let width = |y: f32| tip + (wide - tip) * (y - end.x) / (top.x - end.x);
        // the plate's outer and inner faces, each edged both sides
        let face = |off: f32, side: f32| -> Vec<Vec3> {
            (0..=n)
                .map(|k| {
                    let m = mid[k] + (mid[(k + 1).min(n)] - mid[k.saturating_sub(1)]).perp().normalize() * off;
                    vec3(side * width(m.x) / 2.0, m.x, m.y)
                })
                .collect()
        };
        for (off, part) in [(0.05, Part::Face), (-0.05, Part::Minor)] {
            let (l, rr) = (face(off, -1.0), face(off, 1.0));
            for k in [10, 14, n] {
                self.line(vec![l[k], rr[k]], false, part);
            }
            self.line(l, false, part);
            self.line(rr, false, part);
        }
        // the lip's end, across the plate
        for side in [-1.0, 1.0] {
            self.line(vec![face(0.05, side)[n], face(-0.05, side)[n]], false, Part::Face);
        }
        // where it is fixed to the back
        let s = self.at(Side::Back, 0.0, hh - 0.42);
        self.trace(s, &rbox(vec2(wide / 2.0 + 0.1, 0.28), 0.1), 0.004, true, Part::Minor);
    }

    // --- the front

    /// A round pad at `c`: four keys in a ring of radius `r` round a centre
    /// key of radius `btn`, with more edges at `rims` (a groove, a gap).
    /// The ring's keys light as quarter arcs. Returns the radius their
    /// marks sit at.
    fn pad(&mut self, c: Vec2, r: f32, btn: f32, rims: &[f32]) -> f32 {
        let s = self.at(Side::Front, c.x, c.y);
        self.trace(s, &ring(r, 72), 0.004, true, Part::Wheel);
        for &rr in rims {
            self.trace(s, &ring(rr, 72), 0.004, true, Part::Minor);
        }
        self.trace(s, &ring(btn, 40), 0.004, true, Part::Button(Feature::Select));
        self.anchor(Feature::Select, s.p, s.n);
        let at = (r + btn) / 2.0 + 0.03;
        for (f, a) in [(Feature::Right, 0.0), (Feature::Up, FRAC_PI_2), (Feature::Left, PI), (Feature::Down, -FRAC_PI_2)] {
            self.trace(s, &arc(r - 0.14, a - 0.55, a + 0.55, 14), 0.004, false, Part::Button(f));
            let k = self.at(Side::Front, c.x + a.cos() * at, c.y + a.sin() * at);
            self.anchor(f, k.p, k.n);
        }
        at
    }

    /// The marks on a pad's keys, `at` from its centre: top, left, right,
    /// bottom, centre.
    fn marks(&mut self, c: Vec2, at: f32, marks: [Mark; 5]) {
        let dirs = [vec2(0.0, 1.0), vec2(-1.0, 0.0), vec2(1.0, 0.0), vec2(0.0, -1.0), Vec2::ZERO];
        for (d, m) in dirs.into_iter().zip(marks) {
            let p = c + d * at;
            self.mark(self.at(Side::Front, p.x, p.y), d, m);
        }
    }

    fn mark(&mut self, s: Spot, dir: Vec2, m: Mark) {
        match m {
            Mark::Text(t) => self.text(s, 0.16, t, Part::Glyph),
            Mark::Big(t) => self.text(s, 0.21, t, Part::Glyph),
            Mark::Sym(st) => self.strokes(s, 0.13, st, Part::Glyph),
            Mark::Arrow => {
                let (d, n) = (dir * 0.14, dir.perp() * 0.14);
                self.trace(s, &[d * 0.55, -d * 0.45 + n * 0.6, -d * 0.45 - n * 0.6, d * 0.55], 0.004, false, Part::Glyph);
            }
            Mark::Blank => {}
        }
    }

    /// Strokes round `s`, `k` cm a unit.
    fn strokes(&mut self, s: Spot, k: f32, st: Strokes, part: Part) {
        for l in st {
            let line: Vec<Vec2> = l.iter().map(|&(x, y)| vec2(x, y) * k).collect();
            self.trace(s, &line, 0.004, false, part);
        }
    }

    /// A label or brand in capitals `h` high, centred on `s`.
    fn text(&mut self, s: Spot, h: f32, text: &str, part: Part) {
        let gap = 0.3;
        let w = text.chars().map(|ch| letter(ch).0 + gap).sum::<f32>() - gap;
        let mut x = -w / 2.0;
        for ch in text.chars() {
            let (lw, st) = letter(ch);
            self.strokes(s.shift(x * h, -h / 2.0), h, st, part);
            x += lw + gap;
        }
    }

    /// A round key on the front, with its mark.
    fn front_key(&mut self, c: Vec2, r: f32, f: Feature, m: Mark) {
        let s = self.at(Side::Front, c.x, c.y);
        self.trace(s, &ring(r, 32), 0.004, true, Part::Button(f));
        self.mark(s, Vec2::ZERO, m);
        self.anchor(f, s.p, s.n);
    }

    /// A key with corners on the front, `half` its size, with its mark.
    fn box_key(&mut self, c: Vec2, half: Vec2, f: Feature, m: Mark) {
        let s = self.at(Side::Front, c.x, c.y);
        self.trace(s, &rbox(half, 0.1), 0.004, true, Part::Button(f));
        self.mark(s, Vec2::ZERO, m);
        self.anchor(f, s.p, s.n);
    }

    /// A touch key: only its icon, which lights.
    fn touch_key(&mut self, c: Vec2, st: Strokes, f: Feature) {
        let s = self.at(Side::Front, c.x, c.y);
        self.strokes(s, 0.13, st, Part::Button(f));
        self.anchor(f, s.p, s.n);
    }

    /// The pad's centre key powers the player too: its inner edge lights
    /// for Power.
    fn centre_power(&mut self, c: Vec2, r: f32) {
        let s = self.at(Side::Front, c.x, c.y);
        self.trace(s, &ring(r, 40), 0.004, true, Part::Button(Feature::Power));
        self.anchor(Feature::Power, s.p, s.n);
    }

    fn player(self, kind: Kind, board: Option<Board>) -> Player {
        Player {
            kind,
            board,
            polys: self.polys,
            fill: self.fill,
            anchors: self.anchors,
            lcd_center: self.lcd_center,
            lcd_size: self.lcd_size,
            dims: self.half * 2.0,
            split: self.split,
        }
    }
}

// ---------------------------------------------------------------- boards
// From the photos on the website (assets/images/<id>/), scaled by the
// USB-C port or the panel's size; sides as seen from the front. Brands
// are printed where the photos show them, else small on the back.

/// YP3: black and grippy; a D-pad wheel with its symbols moulded in, whose
/// centre key is power too; reset pinhole on the right, microSD on the
/// left, the speaker on the back near the top.
fn yp3() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(3.97, 8.89, 0.95),
        shape: Shape::slab(0.6, 0.3),
        glass: (vec2(0.0, 1.935), vec2(1.68, 2.18), 0.22),
        lcd: (vec2(0.0, 2.185), vec2(2.72, 3.4)),
        split: None,
    });
    let c = vec2(0.0, b.down(0.759));
    let at = b.pad(c, 1.32, 0.53, &[1.26]);
    b.marks(c, at, [Mark::Text("M"), Mark::Sym(PREV), Mark::Sym(NEXT), Mark::Text("VOL"), Mark::Sym(PLAY_PAUSE)]);
    b.centre_power(c, 0.46);
    let y = b.down(0.77);
    b.pinhole(b.at(Side::Right, y, 0.0));
    b.sd(b.at(Side::Left, y, 0.0), 1.15);
    b.usb_c(b.at(Side::Bottom, 0.85, 0.0));
    b.jack(b.at(Side::Bottom, -0.95, 0.0));
    b.grill(b.at(Side::Back, 0.0, b.down(0.147)), 8, 5, 0.196, true);
    b
}

/// YP3-V (sold as MP3-01F; the owner's photos on rockbox#22): a black
/// slab, a front shell and a shallow back lid; a ring of arrows round a
/// play/pause centre key; power and a +/- rocker high on the right edge
/// and a notch at the seam low on it; the reset pinhole and microSD on
/// the left; the jack and USB-C on the bottom. On the back the speaker
/// grill at the top, RESET by the pinhole, and the small print over the
/// ports' icons. Scaled by its 1.8" panel.
fn yp3_v() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(3.83, 8.74, 1.0),
        shape: Shape::Slab { corner: 0.25, front: 0.22, back: 0.18 },
        glass: (vec2(0.0, 2.07), vec2(1.74, 2.2), 0.19),
        lcd: (vec2(0.0, 2.12), vec2(2.8, 3.5)),
        split: None,
    });
    b.seam(0.23);
    let c = vec2(0.0, b.down(0.761));
    let at = b.pad(c, 1.345, 0.53, &[0.6]);
    b.marks(c, at, [Mark::Arrow, Mark::Arrow, Mark::Arrow, Mark::Arrow, Mark::Sym(PLAY_PAUSE)]);
    let p = b.at(Side::Right, b.down(0.229), 0.0);
    b.key(p, 0.59, 0.3, Feature::Power);
    b.raised(p, 0.09, POWER);
    let (r, len) = (b.at(Side::Right, b.down(0.416), 0.0), 1.63);
    b.rocker(r, len, 0.32);
    b.raised(r.shift(len / 4.0, 0.0), 0.08, PLUS);
    b.raised(r.shift(-len / 4.0, 0.0), 0.08, MINUS);
    b.hole(b.at(Side::Right, b.down(0.899), -0.27), 0.27, 0.16);
    b.pinhole(b.at(Side::Left, b.down(0.6), -0.06));
    b.sd(b.at(Side::Left, b.down(0.745), -0.28), 1.22);
    b.jack(b.at(Side::Bottom, -0.96, 0.0));
    b.usb_c(b.at(Side::Bottom, 0.77, 0.0));
    // the back: the grill, RESET along the left edge (as seen from the
    // front) by the pinhole, the small print (faint lines), the jack's
    // icon over it
    b.grill(b.at(Side::Back, -0.11, b.down(0.09)), 9, 5, 0.185, true);
    b.text(b.at(Side::Back, -1.53, b.down(0.58)).rotated(-FRAC_PI_2), 0.13, "RESET", Part::Glyph);
    for (f, x0, x1) in [(0.766, 1.52, -0.11), (0.8, 1.52, -0.79), (0.835, 1.52, -1.47), (0.866, 0.68, -0.51)] {
        let s = b.at(Side::Back, 0.0, b.down(f));
        b.trace(s, &[vec2(-x0, 0.0), vec2(-x1, 0.0)], 0.004, false, Part::Minor);
    }
    b.strokes(b.at(Side::Back, -0.96, b.down(0.93)), 0.1, HEADPHONE, Part::Glyph);
    b
}

/// YP3-C (no name on it; the owner's photos on rockbox issue 60): a small
/// black slab with three keys in a row under the glass, the middle one
/// round and its power key; the volume keys and M down the right edge,
/// microSD and the reset pinhole on the left, the jack on top, USB-C on
/// the bottom, a clip down the back and the speaker beside its hinge.
/// The top and bottom edges bow outwards. Scaled by its 1.8" panel.
fn yp3_c() -> Build {
    let mut b = Build::bowed(&Body {
        size: vec3(3.8, 6.3, 1.2),
        shape: Shape::Slab { corner: 0.4, front: 0.15, back: 0.3 },
        glass: (vec2(0.0, 0.88), vec2(1.72, 2.1), 0.2),
        lcd: (vec2(0.0, 0.98), vec2(2.8, 3.5)),
        split: None,
    }, 0.29);
    let y = b.down(0.855);
    b.box_key(vec2(-1.12, y), vec2(0.38, 0.33), Feature::Left, Mark::Sym(PREV));
    b.front_key(vec2(0.0, y), 0.4, Feature::Select, Mark::Sym(PLAY_PAUSE));
    b.centre_power(vec2(0.0, y), 0.34);
    b.box_key(vec2(1.12, y), vec2(0.38, 0.33), Feature::Right, Mark::Sym(NEXT));
    let (r, len) = (b.at(Side::Right, b.down(0.38), 0.0), 1.75);
    b.rocker(r, len, 0.32);
    b.raised(r.shift(len / 4.0, 0.0), 0.08, PLUS);
    b.raised(r.shift(-len / 4.0, 0.0), 0.08, MINUS);
    let m = b.at(Side::Right, b.down(0.645), 0.0);
    b.key(m, 0.62, 0.32, Feature::Menu);
    b.sd(b.at(Side::Left, b.down(0.55), 0.0), 1.2);
    b.pinhole(b.at(Side::Left, b.down(0.84), 0.0));
    b.jack(b.at(Side::Top, 1.1, 0.0));
    b.usb_c(b.at(Side::Bottom, 0.0, 0.0));
    b.clip(3.0, 3.0);
    b.grill(b.at(Side::Back, 1.1, b.down(0.1)), 4, 3, 0.15, false);
    b
}

/// YP3-S: plastic in six colours, glass almost edge to edge; a round pad
/// with M, VOL and arrows printed on; the power slide switch between the
/// jack and USB-C on the bottom, microSD on the right edge, the speaker
/// grill mid-back. No reset hole. A plain rounded rectangle from the
/// front; its edge nearly square at the front, round the glass, and
/// thickly rounded at the back (the user's word; the end photos make the
/// round about a third of the thickness).
fn yp3_s() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(3.97, 8.9, 0.85),
        shape: Shape::Slab { corner: 0.3, front: 0.05, back: 0.3 },
        glass: (vec2(0.0, 1.98), vec2(1.8, 2.32), 0.12),
        lcd: (vec2(0.0, 2.06), vec2(2.8, 3.5)),
        split: None,
    });
    let c = vec2(0.0, b.down(0.766));
    let at = b.pad(c, 1.38, 0.47, &[1.43]);
    b.marks(c, at, [Mark::Text("M"), Mark::Sym(PREV), Mark::Sym(NEXT), Mark::Text("VOL"), Mark::Sym(PLAY_PAUSE)]);
    b.sd(b.at(Side::Right, b.down(0.7), 0.0), 1.15);
    b.jack(b.at(Side::Bottom, -1.19, 0.0));
    b.slide(b.at(Side::Bottom, 0.0, 0.0), 0.55, 0.36);
    b.usb_c(b.at(Side::Bottom, 1.17, 0.0));
    b.grill(b.at(Side::Back, 0.0, b.down(0.42)), 12, 3, 0.13, false);
    b
}

/// The YP3-A's body, which its look-alike shares: an aluminium tube of
/// lens section with flat plastic end caps (an iPod nano's), the exponent
/// fitted to the end photos; the YP3's size (the user's measure), as thick
/// as the end photos make it.
fn nano(glass: (Vec2, Vec2, f32), lcd: (Vec2, Vec2)) -> Body {
    Body { size: vec3(3.97, 8.89, 0.85), shape: Shape::Tube { n: 2.7 }, glass, lcd, split: None }
}

/// The bottom cap they share, but for the USB port on the left: the mic
/// and the jack, between two screws.
fn nano_bottom(b: &mut Build) {
    b.hole(b.at(Side::Bottom, 0.0, 0.0), 0.3, 0.1);
    b.jack(b.at(Side::Bottom, 0.99, 0.0));
    for x in [-1.53, 1.53] {
        b.hole(b.at(Side::Bottom, x, 0.0), 0.14, 0.14);
    }
}

/// YP3-A: a white ring marked MENU, VOL and arrows round a plain centre
/// key; on top the power slide switch (left, front up) and microSD
/// (towards the back: the screen fills the front); micro-USB on the
/// bottom. No reset hole, no speaker, no brand on the player (ZYZY is on
/// its box).
fn yp3_a() -> Build {
    let mut b = Build::new(&nano((vec2(0.0, 2.1), vec2(1.61, 2.0), 0.08), (vec2(0.0, 2.1), vec2(2.8, 3.5))));
    let c = vec2(0.0, b.down(0.737));
    let at = b.pad(c, 1.46, 0.62, &[0.67]);
    b.marks(c, at, [Mark::Text("MENU"), Mark::Sym(PREV), Mark::Sym(NEXT), Mark::Text("VOL"), Mark::Blank]);
    b.slide(b.at(Side::Top, -0.94, -0.06), 0.8, 0.56);
    b.sd(b.at(Side::Top, 0.21, -0.28), 1.16);
    b.micro_usb(b.at(Side::Bottom, -0.98, 0.0));
    nano_bottom(&mut b);
    b
}

/// YP3-T28M: a metal frame round a 2.8" touchscreen; power, Vol+, Vol- and
/// the reset pinhole down the right edge, microSD on the left, the speaker
/// on the top edge, two slots between USB-C and the jack.
fn yp3_t28m() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(5.6, 7.8, 1.0),
        shape: Shape::slab(0.5, 0.25),
        glass: (vec2(0.0, 0.0), vec2(2.51, 3.61), 0.3),
        lcd: (vec2(0.0, 0.5), vec2(4.32, 5.6)),
        split: None,
    });
    b.buttons(&[b.at(Side::Right, b.down(0.35), 0.0)], 0.25, Some(Feature::Power));
    b.buttons(&[b.at(Side::Right, b.down(0.502), 0.0), b.at(Side::Right, b.down(0.646), 0.0)], 0.25, Some(Feature::Vol));
    b.pinhole(b.at(Side::Right, b.down(0.77), 0.0));
    b.sd(b.at(Side::Left, b.down(0.74), 0.0), 1.15);
    b.grill(b.at(Side::Top, 0.0, 0.0), 7, 1, 0.17, false);
    b.usb_c(b.at(Side::Bottom, -1.57, 0.0));
    for x in [-0.34, 0.34] {
        b.hole(b.at(Side::Bottom, x, 0.0).rotated(FRAC_PI_2), 0.26, 0.1);
    }
    b.jack(b.at(Side::Bottom, 1.4, 0.0));
    b
}

/// YP3-T24MS (the Zenwire K1; its owner's photos and
/// words on rockbox issue 66): a black aluminium frame, glass on both sides,
/// a 2.4" touchscreen high in the glass, so the border below it is wide;
/// Vol+, lock and Vol- down the right edge, microSD high on the left, an
/// ON/OFF slide switch on the bottom between USB-C and the jack; on the
/// back three staggered rows of speaker holes and the brand. Scaled by its
/// panel; the thickness is a guess.
fn yp3_t24ms() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(4.9, 6.9, 0.95),
        shape: Shape::slab(0.5, 0.22),
        glass: (vec2(0.0, 0.0), vec2(2.2, 3.2), 0.32),
        lcd: (vec2(0.0, 0.3), vec2(3.66, 4.88)),
        split: None,
    });
    // (Vol+ is the one pointed at: it is the download key)
    b.key(b.at(Side::Right, b.down(0.43), 0.0), 0.67, 0.3, Feature::Vol);
    b.key(b.at(Side::Right, b.down(0.6), 0.0), 0.67, 0.3, Feature::Power);
    b.pill_key(b.at(Side::Right, b.down(0.77), 0.0), 0.67, 0.3, Feature::Vol);
    b.sd(b.at(Side::Left, b.down(0.335), 0.0), 1.15);
    b.usb_c(b.at(Side::Bottom, -0.9, 0.0));
    b.slide(b.at(Side::Bottom, 0.3, 0.0), 0.6, 0.32);
    b.jack(b.at(Side::Bottom, 1.3, 0.0));
    // the back's glass, as large as the front's
    let plate: Vec<Vec2> = rrect(2.2, 3.2, 0.32, 7).into_iter().map(|(p, _)| p).collect();
    b.trace(b.at(Side::Back, 0.0, 0.0), &plate, 0.004, true, Part::Face);
    let mut at = Vec::new();
    for j in -1..=1 {
        let cols = if j == 0 { 7 } else { 6 };
        at.extend((0..cols).map(|i| vec2((i as f32 - (cols - 1) as f32 / 2.0) * 0.24, j as f32 * 0.2)));
    }
    b.grill_at(b.at(Side::Back, 0.0, b.down(0.097)), &at);
    b.text(b.at(Side::Back, 0.0, b.down(0.41)), 0.26, "ZENWIRE", Part::Glyph);
    b.text(b.at(Side::Back, 0.3, b.down(0.905)), 0.17, "ON/OFF", Part::Glyph);
    b
}

/// TS17: two-tone, the top part round the glass in a colour; a ring of M,
/// prev, next and Back round play; power between USB-C and the jack on
/// the bottom, the volume rocker on the right, microSD on the left, the
/// reset pinhole on the back, Tengsen in the small print over it.
fn ts17() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(3.97, 8.89, 0.95),
        shape: Shape::slab(0.5, 0.3),
        glass: (vec2(0.0, 2.065), vec2(1.68, 2.2), 0.22),
        lcd: (vec2(0.0, 2.205), vec2(2.72, 3.36)),
        split: Some(0.535),
    });
    // "HiFi Player" under the panel
    let s = b.at(Side::Front, 0.0, b.lcd_center.y - b.lcd_size.y / 2.0 - 0.38);
    for (x0, x1) in [(-0.75, 0.45), (0.62, 0.9)] {
        b.trace(s, &[vec2(x0, 0.0), vec2(x1, 0.0)], 0.004, false, Part::Glyph);
    }
    let c = vec2(0.0, b.down(0.757));
    let at = b.pad(c, 1.45, 0.5, &[1.39]);
    b.marks(c, at, [Mark::Text("M"), Mark::Sym(PREV), Mark::Sym(NEXT), Mark::Sym(BACK), Mark::Sym(PLAY_PAUSE)]);
    b.usb_c(b.at(Side::Bottom, -1.0, 0.0));
    b.key(b.at(Side::Bottom, 0.0, 0.0), 0.5, 0.22, Feature::Power);
    b.jack(b.at(Side::Bottom, 1.0, 0.0));
    b.rocker(b.at(Side::Right, b.down(0.735), 0.0), 1.75, 0.3);
    b.sd(b.at(Side::Left, b.down(0.73), 0.0), 0.9);
    b.text(b.at(Side::Back, 0.0, b.down(0.765)), 0.13, "TENGSEN", Part::Glyph);
    b.pinhole(b.at(Side::Back, 0.0, b.down(0.93)));
    b
}

/// TS28: the TS17's guts behind a touchscreen, in white; Back, play and M
/// down the left edge over microSD, prev/Vol+ and next/Vol- on the right,
/// power between USB-C and the jack on the bottom, two mic slots on top;
/// the reset pinhole and the speaker grill on the back. Sold as CONODO,
/// which the player doesn't show: small on the back, by the small print.
fn ts28() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(4.4, 6.15, 0.95),
        shape: Shape::slab(0.45, 0.28),
        glass: (vec2(0.0, 0.0), vec2(1.88, 2.75), 0.15),
        lcd: (vec2(0.0, 0.2), vec2(3.6, 4.8)),
        split: None,
    });
    b.buttons(&[b.at(Side::Left, b.down(0.19), 0.0)], 0.2, Some(Feature::Back));
    b.key(b.at(Side::Left, b.down(0.31), 0.0), 0.55, 0.36, Feature::Select);
    b.buttons(&[b.at(Side::Left, b.down(0.44), 0.0)], 0.2, Some(Feature::Menu));
    b.sd(b.at(Side::Left, b.down(0.81), -0.18), 1.1);
    b.buttons(&[b.at(Side::Right, b.down(0.21), 0.0), b.at(Side::Right, b.down(0.355), 0.0)], 0.2, Some(Feature::Vol));
    b.usb_c(b.at(Side::Bottom, -0.57, 0.0));
    b.key(b.at(Side::Bottom, 0.48, 0.0), 0.45, 0.2, Feature::Power);
    b.jack(b.at(Side::Bottom, 1.28, 0.0));
    for x in [-0.13, 0.13] {
        b.hole(b.at(Side::Top, x, 0.0).rotated(FRAC_PI_2), 0.2, 0.08);
    }
    b.text(b.at(Side::Back, 0.0, b.down(0.585)), 0.15, "CONODO", Part::Glyph);
    b.pinhole(b.at(Side::Back, 1.73, -0.68));
    b.grill(b.at(Side::Back, 1.19, -1.47), 5, 4, 0.17, false);
    b
}

/// YP4: white and softly rounded, with a rounded screen; separate M and
/// Back keys over a pad whose centre is power; microSD on the left, the
/// reset pinhole on the right, USB-C and the jack on the bottom.
fn yp4() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(3.7, 8.55, 0.75),
        shape: Shape::slab(0.85, 0.3),
        glass: (vec2(0.0, 2.1), vec2(1.5, 1.86), 0.42),
        lcd: (vec2(0.0, 2.1), vec2(2.66, 3.36)),
        split: None,
    });
    b.front_key(vec2(-1.03, -0.475), 0.39, Feature::Menu, Mark::Text("M"));
    b.front_key(vec2(1.06, -0.475), 0.39, Feature::Back, Mark::Sym(BACK));
    let c = vec2(0.0, -2.3);
    let at = b.pad(c, 1.46, 0.61, &[1.4, 0.67]);
    b.marks(c, at, [Mark::Arrow, Mark::Arrow, Mark::Arrow, Mark::Arrow, Mark::Sym(PLAY_PAUSE)]);
    b.centre_power(c, 0.53);
    b.sd(b.at(Side::Left, b.down(0.8), 0.0), 1.1);
    b.pinhole(b.at(Side::Right, b.down(0.83), 0.0));
    b.usb_c(b.at(Side::Bottom, -0.65, 0.0));
    b.jack(b.at(Side::Bottom, 0.85, 0.0));
    b
}

/// M7 (AGPTEK): aluminium, the front all glass with touch keys printed on
/// it (menu, back, a pad round play); power and microSD on the left edge,
/// the volume rocker on the right, a small hole between USB-C and the jack
/// (not a reset: probably the mic), the speaker grill on the back near the
/// top, AGPTEK under it.
fn m7() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(4.1, 8.9, 0.8),
        shape: Shape::slab(0.3, 0.25),
        glass: (vec2(0.0, 0.0), vec2(1.78, 4.17), 0.1),
        lcd: (vec2(0.0, 2.15), vec2(3.02, 3.75)),
        split: None,
    });
    b.touch_key(vec2(-1.01, -0.78), MENU, Feature::Menu);
    b.touch_key(vec2(0.98, -0.78), BACK, Feature::Back);
    let c = vec2(0.0, -2.32);
    let at = b.pad(c, 1.37, 0.48, &[]);
    b.marks(c, at, [Mark::Arrow, Mark::Arrow, Mark::Arrow, Mark::Arrow, Mark::Sym(PLAY)]);
    b.key(b.at(Side::Left, b.down(0.59), 0.0), 0.7, 0.3, Feature::Power);
    b.sd(b.at(Side::Left, b.down(0.825), 0.0), 1.1);
    b.rocker(b.at(Side::Right, b.down(0.665), 0.0), 2.0, 0.3);
    b.usb_c(b.at(Side::Bottom, -0.94, 0.0));
    b.hole(b.at(Side::Bottom, 0.0, 0.0), 0.13, 0.13);
    b.jack(b.at(Side::Bottom, 1.03, 0.0));
    b.grill(b.at(Side::Back, 0.0, b.down(0.097)), 13, 4, 0.155, false);
    b.text(b.at(Side::Back, 0.0, b.down(0.25)), 0.38, "AGPTEK", Part::Glyph);
    b
}

/// YP3-M800 (its owner's photos on rockbox issue 72): a flat black metal
/// slab, a long slot for a strap through its top left corner, the glass
/// below that; the M7's touch keys without its pad, a ring in the middle;
/// USB-C at the left of the bottom edge; on the right edge a short key level
/// with Menu and Back, and one or two level with the ring; on the back the
/// brand and two rows of speaker holes. Scaled by its 1.77" panel.
/// TODO: the photos show only its front and back. Guesses: that the short key
/// is Power and the rest Vol+ and Vol-, and the card's and the jack's places.
fn yp3_m800() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(3.8, 9.2, 0.8),
        shape: Shape::slab(0.15, 0.1),
        glass: (vec2(0.0, -0.22), vec2(1.78, 4.3), 0.1),
        lcd: (vec2(0.0, 2.05), vec2(2.8, 3.5)),
        split: None,
    });
    for (x, y, st, f) in [
        (-1.01, -0.6, MENU, Feature::Menu),
        (1.01, -0.6, BACK, Feature::Back),
        (0.0, -1.2, CHEVRONS[0], Feature::Up),
        (-1.03, -2.2, CHEVRONS[1], Feature::Left),
        (1.03, -2.2, CHEVRONS[2], Feature::Right),
        (0.0, -3.2, CHEVRONS[3], Feature::Down),
    ] {
        b.touch_key(vec2(x, y), st, f);
    }
    b.front_key(vec2(0.0, -2.2), 0.16, Feature::Select, Mark::Blank);
    for side in [Side::Front, Side::Back] {
        b.hole(b.at(side, -1.12, 4.36), 0.98, 0.2);
    }
    b.key(b.at(Side::Right, -0.6, 0.0), 0.6, 0.3, Feature::Power);
    b.sd(b.at(Side::Left, b.down(0.825), 0.0), 1.1);
    b.rocker(b.at(Side::Right, -2.2, 0.0), 1.6, 0.3);
    b.usb_c(b.at(Side::Bottom, -0.94, 0.0));
    b.jack(b.at(Side::Bottom, 1.03, 0.0));
    b.grill(b.at(Side::Back, 0.0, b.down(0.43)), 9, 2, 0.22, false);
    b.text(b.at(Side::Back, 0.0, b.down(0.2)), 0.3, "DODOSOUL", Part::Glyph);
    b
}

/// D30: watch-sized (2" by 1 5/8", the user's measure), a metal frame
/// round a 2" touchscreen; a small hole (not a reset: probably the mic),
/// power and microSD on the left edge, the volume rocker (13/16") on the
/// right; a camera, the NVPONE label and the speaker grill on the back.
fn d30() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(4.13, 5.08, 1.0),
        shape: Shape::slab(0.55, 0.3),
        glass: (vec2(0.0, 0.0), vec2(1.72, 2.2), 0.35),
        lcd: (vec2(0.0, 0.0), vec2(3.05, 4.06)),
        split: None,
    });
    b.hole(b.at(Side::Left, b.down(0.167), 0.0).rotated(FRAC_PI_2), 0.13, 0.13);
    b.key(b.at(Side::Left, b.down(0.333), 0.0), 0.9, 0.3, Feature::Power);
    b.sd(b.at(Side::Left, b.down(0.64), 0.0), 1.1);
    b.rocker(b.at(Side::Right, b.down(0.42), 0.0), 2.06, 0.3);
    b.usb_c(b.at(Side::Bottom, -0.6, 0.0));
    b.jack(b.at(Side::Bottom, 1.16, 0.0));
    b.camera(b.at(Side::Back, 0.9, b.down(0.13)));
    b.sticker(b.at(Side::Back, 0.0, b.down(0.39)), vec2(1.03, 0.8), "NVPONE");
    // the speaker: two blocks of slots in a rounded frame, low on the back
    let s = b.at(Side::Back, 0.0, b.down(0.86));
    b.trace(s, &rbox(vec2(0.55, 0.3), 0.2), 0.004, true, Part::Minor);
    for (x, y) in [(-0.25, -0.13), (-0.25, 0.0), (-0.25, 0.13), (0.25, -0.13), (0.25, 0.0), (0.25, 0.13)] {
        b.hole(s.shift(x, y), 0.38, 0.06);
    }
    b.anchor(Feature::Speaker, s.p, s.n);
    b
}

/// P20 (no name on it; its owner's photos on rockbox issue 67): a black
/// pill, a 2" touchscreen with round corners under a glass rounder still,
/// and a round key with a camera on it below. On the back the camera in a
/// flap that folds up over the top edge, and two rows of speaker holes.
/// Scaled by its panel. No photo shows the edges: the thickness, the keys,
/// the card slot and the ports are where the D30 has them, a guess.
fn p20() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(4.05, 6.9, 1.1),
        shape: Shape::slab(1.2, 0.35),
        glass: (vec2(0.0, 0.95), vec2(1.84, 2.32), 1.05),
        lcd: (vec2(0.0, 1.1), vec2(3.2, 3.95)),
        split: None,
    });
    b.front_key(vec2(0.0, b.down(0.85)), 0.55, Feature::Select, Mark::Sym(CAMERA));
    b.key(b.at(Side::Left, b.down(0.333), 0.0), 0.9, 0.3, Feature::Power);
    b.sd(b.at(Side::Left, b.down(0.6), 0.0), 1.1);
    b.rocker(b.at(Side::Right, b.down(0.42), 0.0), 2.06, 0.3);
    b.usb_c(b.at(Side::Bottom, -0.5, 0.0));
    b.jack(b.at(Side::Bottom, 0.65, 0.0));
    let s = b.at(Side::Back, 0.0, b.down(0.155));
    b.camera(s);
    // the flap round it, from the top edge down
    b.trace(s, &[vec2(-0.7, 0.7), vec2(-0.7, -0.66), vec2(0.7, -0.66), vec2(0.7, 0.7)], 0.004, false, Part::Face);
    b.grill(b.at(Side::Back, 0.0, b.down(0.795)), 6, 2, 0.19, false);
    b
}

// ---------------------------------------------------------------- others
// Players rockslop doesn't install on (the website's failed ports), for
// telling a unit from them.

/// YP3-A look-alike (the NVPONE M01 of its back sticker): the YP3-A's body,
/// with a narrower, taller screen, a smaller wheel with bigger MENU
/// lettering, a longer ridged switch, mini-USB, and a star of slots round
/// dots for a speaker grill low on the back.
fn yp3_a_lookalike() -> Build {
    let mut b = Build::new(&nano((vec2(0.0, 1.99), vec2(1.52, 2.1), 0.08), (vec2(0.0, 1.99), vec2(2.8, 3.6))));
    let c = vec2(0.0, b.down(0.757));
    let at = b.pad(c, 1.37, 0.6, &[0.65]);
    b.marks(c, at, [Mark::Big("MENU"), Mark::Sym(PREV), Mark::Sym(NEXT), Mark::Text("VOL"), Mark::Blank]);
    let knob = b.slide(b.at(Side::Top, -0.8, -0.06), 1.0, 0.86);
    for a in [-0.24, -0.08, 0.08, 0.24] {
        b.trace(knob, &[vec2(a, -0.06), vec2(a, 0.06)], 0.045, false, Part::Minor);
    }
    b.sd(b.at(Side::Top, 0.22, -0.28), 1.16);
    b.mini_usb(b.at(Side::Bottom, -0.95, 0.0));
    nano_bottom(&mut b);
    let s = b.at(Side::Back, 0.0, b.down(0.92));
    b.grill_at(s, &[Vec2::ZERO, vec2(0.28, 0.0), vec2(-0.28, 0.0), vec2(0.0, 0.28), vec2(0.0, -0.28)]);
    for k in 0..4 {
        let a = FRAC_PI_4 + FRAC_PI_2 * k as f32;
        b.hole(s.shift(a.cos() * 0.37, a.sin() * 0.37).rotated(a), 0.21, 0.06);
    }
    b.sticker(b.at(Side::Back, -0.19, b.down(0.625)), vec2(0.96, 1.03), "NVPONE");
    b
}

/// S5 (QNGEE): watch-sized with a clip on the back (the user's word); a
/// rounded pebble round a 128x160 touchscreen, three keys down the right
/// edge. From one marketing photo, scaled by the panel (taken as 1.8"):
/// the thickness (the side view's 2 cm thinned), the keys' jobs, the
/// clip's width and the ports' places are guesses.
fn s5() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(3.8, 5.73, 1.6),
        shape: Shape::slab(0.75, 0.4),
        glass: (vec2(0.0, 0.0), vec2(1.76, 2.72), 0.62),
        lcd: (vec2(0.0, 0.31), vec2(2.8, 3.5)),
        split: None,
    });
    b.buttons(&[b.at(Side::Right, b.down(0.34), 0.0)], 0.22, Some(Feature::Power));
    b.buttons(&[b.at(Side::Right, b.down(0.485), 0.0), b.at(Side::Right, b.down(0.635), 0.0)], 0.22, Some(Feature::Vol));
    b.jack(b.at(Side::Bottom, -0.8, 0.0));
    b.micro_usb(b.at(Side::Bottom, 0.6, 0.0));
    b.sd(b.at(Side::Left, b.down(0.6), 0.0), 1.1);
    b.text(b.at(Side::Back, 0.0, b.down(0.5)), 0.2, "QNGEE", Part::Glyph);
    b.clip(1.5, 1.0);
    b
}

/// US212D (sold as Skibiles): aluminium, black glass over the whole front
/// with touch keys printed on it (back, menu, and a cross round play);
/// ScreenSave over REC on the left edge (named on the back), USB-C and
/// the ON/OFF switch on the bottom, the speaker grill mid-back. From one
/// marketing photo, scaled by the panel (taken as 1.8"): the thickness,
/// whether the switch slides, and the jack's place are guesses.
fn us212d() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(3.8, 8.6, 0.8),
        shape: Shape::slab(0.35, 0.12),
        glass: (vec2(0.0, 0.0), vec2(1.8, 4.2), 0.26),
        lcd: (vec2(0.0, 2.11), vec2(2.8, 3.45)),
        split: None,
    });
    for (x, y, st, f) in [
        (-1.21, -0.88, BACK, Feature::Back),
        (1.21, -0.88, MENU, Feature::Menu),
        (0.0, -1.2, UP, Feature::Up),
        (-1.21, -2.5, PREV, Feature::Left),
        (0.0, -2.5, PLAY_PAUSE, Feature::Select),
        (1.21, -2.5, NEXT, Feature::Right),
        (0.0, -3.75, DOWN, Feature::Down),
    ] {
        b.touch_key(vec2(x, y), st, f);
    }
    b.buttons(&[b.at(Side::Left, -1.35, 0.0), b.at(Side::Left, -2.55, 0.0)], 0.15, None);
    b.usb_c(b.at(Side::Bottom, -0.9, 0.0));
    b.slide(b.at(Side::Bottom, 0.0, 0.0), 0.55, 0.3);
    b.jack(b.at(Side::Bottom, 0.9, 0.0));
    // three staggered rows of holes
    let mut at = Vec::new();
    for j in -1..=1 {
        let cols = if j == 0 { 7 } else { 6 };
        at.extend((0..cols).map(|i| vec2((i as f32 - (cols - 1) as f32 / 2.0) * 0.26, j as f32 * 0.13)));
    }
    b.grill_at(b.at(Side::Back, 0.0, b.down(0.456)), &at);
    b.text(b.at(Side::Back, 0.0, b.down(0.3)), 0.16, "SKIBILES", Part::Glyph);
    b
}

/// The model of a board.
fn build(board: Board) -> Build {
    match board {
        Board::Yp3 => yp3(),
        Board::Yp3S => yp3_s(),
        // (the MP230's own look isn't known: its keys are the YP3-A's)
        Board::Yp3A | Board::Yp3A2 | Board::Mp230 => yp3_a(),
        // (TODO: a picture of its own: 2.4" screen, metal case)
        Board::Yp3T28m | Board::Yp3T24m => yp3_t28m(),
        Board::Yp3T24ms => yp3_t24ms(),
        Board::Yp3V => yp3_v(),
        Board::Yp3C => yp3_c(),
        Board::Yp3M800 | Board::Yp3B27 => yp3_m800(),
        Board::Ts17 => ts17(),
        Board::Ts28 => ts28(),
        Board::Yp4 => yp4(),
        Board::M7 => m7(),
        Board::D30 => d30(),
        Board::P20 => p20(),
    }
}

/// The model of a player that isn't a board, by its website id, and the
/// family whose colours it wears: what it looks like, or its chip's maker
/// (the Actions players wear the Lark's).
fn build_other(id: &str) -> Option<(Kind, Build)> {
    Some(match id {
        "yp3-a-lookalike" => (Kind::Yp3, yp3_a_lookalike()),
        "s5" => (Kind::Ts17, s5()),
        "us212d" => (Kind::Ts17, us212d()),
        _ => return None,
    })
}

impl Player {
    /// The first board of a family (the select screen's three).
    pub fn new(kind: Kind) -> Player {
        Player::of(Board::of(kind).next().expect("every family has a board"))
    }

    /// This board's own model.
    pub fn of(board: Board) -> Player {
        build(board).player(board.kind(), Some(board))
    }

    /// A player rockslop doesn't install on, by its website id: "s5",
    /// "us212d" or "yp3-a-lookalike".
    pub fn other(id: &str) -> Option<Player> {
        build_other(id).map(|(kind, b)| b.player(kind, None))
    }

    pub fn anchor(&self, f: Feature) -> Option<Anchor> {
        self.anchors.iter().copied().find(|a| a.feature == f)
    }

    /// Emit this frame's wires into `batch` (local space).
    pub fn emit(&self, batch: &mut LineBatch, st: &Style) {
        let hh = self.dims.y / 2.0;
        // the scan plane, from top (reveal 0) to bottom (1), with overshoot
        let scan_y = hh + 0.4 - st.reveal * (self.dims.y + 0.8);
        let hl = |f: Feature| st.highlight.iter().find(|(g, _)| *g == f).map(|x| x.1).unwrap_or(0.0);
        for p in &self.polys {
            let (k, wmul) = match p.part {
                Part::Edge => (1.0, 1.25),
                Part::Minor => (0.32, 0.8),
                Part::Face => (0.75, 1.0),
                Part::Wheel => (0.9, 1.1),
                Part::Glyph => (0.8, 0.85),
                Part::Port => (0.9, 1.0),
                Part::Button(_) => (0.9, 1.0),
            };
            let mut boost = 0.0;
            let mut accent = 0.0;
            if let Part::Button(f) = p.part {
                let s = hl(f);
                if s > 0.0 {
                    let throb = 0.5 + 0.5 * (st.time * 7.0).sin();
                    boost = s * (1.2 + 1.3 * throb);
                    accent = s;
                }
            }
            if matches!(p.part, Part::Port) {
                let f = self
                    .anchors
                    .iter()
                    .filter(|a| matches!(a.feature, Feature::Usb | Feature::Sd | Feature::Headphone))
                    .min_by(|a, b| a.pos.distance(p.pts[0]).total_cmp(&b.pos.distance(p.pts[0])));
                if let Some(a) = f {
                    let s = hl(a.feature);
                    if s > 0.0 {
                        boost = s * (1.0 + (st.time * 7.0).sin().max(0.0));
                        accent = s;
                    }
                }
            }
            let n = p.pts.len();
            let segs = if p.closed { n } else { n.saturating_sub(1) };
            for i in 0..segs {
                let a = p.pts[i];
                let b = p.pts[(i + 1) % n];
                // materialise: only above the scan plane
                let top = a.y.max(b.y);
                if top < scan_y {
                    continue;
                }
                let base = |q: Vec3| -> Color {
                    let c = match self.split {
                        Some(sy) if q.y < sy - 0.001 => st.bottom,
                        _ => st.top,
                    };
                    let c = pal::mix(c, st.accent, accent);
                    let near = 1.0 - ((q.y - scan_y).abs() / 0.35).min(1.0);
                    let c = pal::mix(c, WHITE, near * (1.0 - st.reveal.floor().min(1.0)));
                    pal::scale(c, (k + boost) * st.intensity)
                };
                let (ca, cb) = (base(a), base(b));
                let cap_a = !p.closed && i == 0;
                let cap_b = !p.closed && i + 1 == segs;
                batch.seg_ex(a, b, ca, cb, st.width * wmul * (1.0 + boost * 0.35), cap_a, cap_b);
            }
        }
        // throbbing rings around highlighted features
        for &(f, s) in &st.highlight {
            if s <= 0.0 {
                continue;
            }
            if let Some(a) = self.anchor(f) {
                if matches!(f, Feature::Screen) {
                    continue;
                }
                for k in 0..3 {
                    let ph = ((st.time * 0.9 + k as f32 / 3.0) % 1.0) as f32;
                    let r = 0.15 + ph * 0.9;
                    let c = pal::scale(st.accent, s * (1.0 - ph) * 1.6);
                    let pts = ring_facing(a.pos + a.normal * 0.01, a.normal, r, 40);
                    batch.poly(&pts, c, st.width * 0.9, true);
                }
            }
        }
    }

    /// Model matrix for a pose.
    pub fn matrix(pos: Vec3, rot: Quat, scale: f32) -> Mat4 {
        Mat4::from_scale_rotation_translation(Vec3::splat(scale), rot, pos)
    }
}

/// A ring of radius r around `c`, in the plane facing `n`.
pub fn ring_facing(c: Vec3, n: Vec3, r: f32, segs: usize) -> Vec<Vec3> {
    let n = n.normalize();
    let t = if n.y.abs() < 0.9 { n.cross(Vec3::Y).normalize() } else { n.cross(Vec3::X).normalize() };
    let b = n.cross(t);
    (0..segs)
        .map(|i| {
            let a = TAU * i as f32 / segs as f32;
            c + (t * a.cos() + b * a.sin()) * r
        })
        .collect()
}

/// USB-C plug and cable. The plug's tip sits at the origin pointing +y
/// (into the port); the cable leaves along -y and bends towards the viewer.
pub struct Cable {
    plug: Vec<Vec<Vec3>>,
    pub spine: Vec<Vec3>,
}

impl Cable {
    pub fn new() -> Cable {
        let mut plug = Vec::new();
        // metal shell
        for y in [0.0, -0.32, -0.62] {
            plug.push(stadium(vec3(0.0, y, 0.0), Vec3::X, Vec3::Z, 0.83, 0.26, 6));
        }
        plug.push(stadium(vec3(0.0, -0.02, 0.0), Vec3::X, Vec3::Z, 0.56, 0.07, 4));
        // overmold
        for (y, l, t) in [(-0.66, 1.1, 0.5), (-0.9, 1.18, 0.56), (-1.9, 1.18, 0.56), (-2.45, 1.1, 0.5), (-2.75, 0.55, 0.4)] {
            plug.push(stadium(vec3(0.0, y, 0.0), Vec3::X, Vec3::Z, l, t, 7));
        }
        // longitudinal wires along the overmold
        for (x, z) in [(0.59, 0.0), (-0.59, 0.0), (0.0, 0.28), (0.0, -0.28), (0.31, 0.28), (-0.31, 0.28), (0.31, -0.28), (-0.31, -0.28)] {
            plug.push(vec![vec3(x * 0.93, -0.66, z * 0.9), vec3(x, -0.9, z), vec3(x, -1.9, z), vec3(x * 0.93, -2.45, z * 0.9)]);
        }
        for (x, z) in [(0.415, 0.0), (-0.415, 0.0)] {
            plug.push(vec![vec3(x, 0.0, z), vec3(x, -0.62, z)]);
        }
        // cable: a gentle S towards the viewer and down
        let mut spine = Vec::new();
        let n = 48;
        for i in 0..=n {
            let t = i as f32 / n as f32;
            let y = -2.75 - t * 9.0;
            let z = 1.6 * (t * 2.2).sin() * t + t * t * 5.0;
            let x = 0.9 * (t * 3.0).sin() * t;
            spine.push(vec3(x, y, z));
        }
        Cable { plug, spine }
    }

    /// Emit in plug space. `flow` animates data packets along the cable.
    pub fn emit(&self, batch: &mut LineBatch, color: Color, hot: Color, flow: f32, w: f32, time: f32) {
        for (i, p) in self.plug.iter().enumerate() {
            let closed = p.len() > 2 && p.first() != p.last() && i < 9;
            let k = if i < 4 { 1.0 } else { 0.8 };
            batch.poly(p, pal::scale(color, k), w, closed);
        }
        // the cable as three twisted strands
        for s in 0..3 {
            let ph = s as f32 * TAU / 3.0;
            let pts: Vec<Vec3> = self
                .spine
                .iter()
                .enumerate()
                .map(|(i, &p)| {
                    let a = ph + i as f32 * 0.55;
                    p + vec3(a.cos() * 0.13, 0.0, a.sin() * 0.13)
                })
                .collect();
            let cols: Vec<(Vec3, Color)> = pts
                .iter()
                .enumerate()
                .map(|(i, &p)| {
                    let t = i as f32 / (pts.len() - 1) as f32;
                    (p, pal::scale(color, 0.7 * (1.0 - t * 0.85)))
                })
                .collect();
            batch.poly_colors(&cols, w * 0.8, false);
        }
        // data packets travelling up the cable into the device
        if flow > 0.0 {
            let n = self.spine.len();
            for k in 0..6 {
                let t = 1.0 - ((time * 0.55 + k as f32 / 6.0) % 1.0);
                let f = t * (n - 1) as f32;
                let i = f as usize;
                let p = self.spine[i].lerp(self.spine[(i + 1).min(n - 1)], f.fract());
                batch.point(p, pal::scale(hot, flow * 1.4 * (1.0 - t * 0.7)), w * 3.0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a model points at: `needs` at least, every part that lights,
    /// one anchor a feature, each on the surface (or on a key proud of it)
    /// and facing out of it.
    fn check(id: &str, b: &Build, p: &Player, needs: &[Feature]) {
        for f in needs {
            assert!(p.anchor(*f).is_some(), "{id}: no {f:?}");
        }
        for q in &p.polys {
            if let Part::Button(f) = q.part {
                assert!(p.anchor(f).is_some(), "{id}: {f:?} lights but has no anchor");
            }
        }
        for (i, a) in p.anchors.iter().enumerate() {
            let f = a.feature;
            assert!(!p.anchors[..i].iter().any(|o| o.feature == f), "{id}: two {f:?}");
            assert!((a.normal.length() - 1.0).abs() < 1e-4, "{id}: {f:?}'s normal");
            let (s, n) = b.surface(a.pos, a.normal);
            assert!(a.pos.distance(s) < 0.06, "{id}: {f:?} off the body");
            assert!(n.dot(a.normal) > 0.99, "{id}: {f:?} doesn't face out of the body");
            // and within its other outlines (a slot on an end cap)
            for k in 0..3 {
                assert!(a.pos[k].abs() <= b.reach(a.pos, k, 1.0) + 0.06, "{id}: {f:?} beside the body");
            }
        }
    }

    /// A model's lines as pictures for the website, front, right and back:
    /// `ROCKSLOP_SVG=yp3-c,DIR cargo test --bin rockslop svg_of_a_model -- --ignored`
    #[test]
    #[ignore]
    fn svg_of_a_model() {
        let var = std::env::var("ROCKSLOP_SVG").expect("ROCKSLOP_SVG=yp3-c,DIR");
        let (id, dir) = var.split_once(',').unwrap();
        let p = Player::of(Board::from_id(id).unwrap());
        for (name, turn) in [("front", -0.35f32), ("right", -1.2), ("back", PI - 0.35)] {
            let q = Quat::from_rotation_x(0.12) * Quat::from_rotation_y(turn);
            let at = |v: Vec3| q * v * 100.0;
            let all: Vec<Vec3> = p.polys.iter().flat_map(|l| l.pts.iter().map(|&v| at(v))).collect();
            let far = all.iter().fold((Vec3::MAX, Vec3::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
            let (lo, size) = (far.0 - 8.0, far.1 - far.0 + 16.0);
            let mut svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {:.1} {:.1}\" height=\"1000\" fill=\"none\" stroke=\"#3df\" stroke-linejoin=\"round\">\n", size.x, size.y);
            for l in &p.polys {
                let pts: Vec<Vec3> = l.pts.iter().map(|&v| at(v)).collect();
                let near = (pts.iter().map(|v| v.z).sum::<f32>() / pts.len() as f32 - far.0.z) / (far.1.z - far.0.z).max(0.01);
                let line: Vec<String> = pts.iter().map(|v| format!("{:.1},{:.1}", v.x - lo.x, size.y - (v.y - lo.y))).collect();
                let tag = if l.closed { "polygon" } else { "polyline" };
                let faint = if matches!(l.part, Part::Minor) { 0.4 } else { 1.0 };
                svg += &format!("<{tag} points=\"{}\" stroke-width=\"1.4\" opacity=\"{:.2}\"/>\n", line.join(" "), (0.15 + 0.85 * near) * faint);
            }
            std::fs::write(std::path::Path::new(dir).join(format!("{id}-{name}.svg")), svg + "</svg>\n").unwrap();
        }
    }

    #[test]
    fn boards_point_at_what_they_have() {
        for b in Board::ALL {
            let p = Player::of(b);
            assert_eq!((p.kind, p.board), (b.kind(), Some(b)));
            check(b.id(), &build(b), &p, &[Feature::Usb, Feature::Headphone, Feature::Sd, Feature::Screen]);
            // and the keys its steps to download mode light
            use rockslop::device::board::{BootKey, Off};
            let (boot, off) = b.keys();
            let (boot, off) = (
                match boot {
                    BootKey::Down => Feature::Down,
                    BootKey::Left | BootKey::LeftElseRight => Feature::Left,
                    BootKey::Right => Feature::Right,
                    BootKey::M => Feature::Menu,
                    BootKey::FrontBothVol => Feature::Select,
                    BootKey::VolUp | BootKey::VolDown | BootKey::PowerVolDown => Feature::Vol,
                },
                match off {
                    // (the YP4's centre is its power key)
                    Off::Centre if b == Board::Yp4 => Feature::Power,
                    Off::Centre => Feature::Select,
                    Off::Switch => Feature::Slide,
                    Off::Power => Feature::Power,
                },
            );
            check(b.id(), &build(b), &p, &[boot, off]);
        }
        assert_eq!(Player::new(Kind::Yp4).board, Some(Board::Yp4));
        use Feature::*;
        // the YP3-V's own, from its photos: not the YP3's
        let v = Board::Yp3V;
        check(v.id(), &build(v), &Player::of(v), &[Power, Vol, Reset, Speaker, Select, Up, Down, Left, Right]);
        assert!(Player::of(v).dims != Player::of(Board::Yp3).dims);
        let c = Board::Yp3C;
        check(c.id(), &build(c), &Player::of(c), &[Power, Vol, Menu, Reset, Speaker, Select, Left, Right]);
        for (b, needs) in [(Board::Yp3T24ms, &[Slide, Power, Vol, Speaker][..]), (Board::P20, &[Select, Camera, Vol, Speaker])] {
            check(b.id(), &build(b), &Player::of(b), needs);
        }
        for (id, needs) in [
            ("s5", &[Usb, Headphone, Sd, Screen, Vol, Power][..]),
            ("us212d", &[Usb, Headphone, Screen, Speaker, Slide, Menu, Back, Select]),
            ("yp3-a-lookalike", &[Usb, Headphone, Sd, Screen, Speaker, Slide, Select]),
        ] {
            let p = Player::other(id).expect(id);
            assert_eq!(p.board, None);
            check(id, &build_other(id).unwrap().1, &p, needs);
        }
        assert!(Player::other("yp3").is_none());
    }
}
