//! Procedural wireframe + holographic shell of the players, one per board,
//! built from measurements of the reference photos (the website's). Units
//! are centimetres, origin at the body centre, +y up, +z out of the screen,
//! +x to the player's right.

use super::lines::{LineBatch, TriBatch};
use super::pal;
use macroquad::prelude::*;
use std::f32::consts::{FRAC_PI_2, PI, TAU};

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
    /// a power slide switch (YP3-S, YP3-A)
    Slide,
    /// a camera on the back (D30)
    Camera,
    /// separate M and Back keys (YP4, M7, TS28)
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
    pub kind: Kind,
    pub board: Board,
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

/// A circle round `c` in the plane of `u` and `v`.
fn disc(c: Vec3, u: Vec3, v: Vec3, r: f32, n: usize) -> Vec<Vec3> {
    (0..n)
        .map(|i| {
            let a = TAU * i as f32 / n as f32;
            c + u * (a.cos() * r) + v * (a.sin() * r)
        })
        .collect()
}

/// An arc in the front plane.
fn arc(c: Vec3, r: f32, a0: f32, a1: f32, n: usize) -> Vec<Vec3> {
    (0..=n)
        .map(|i| {
            let a = a0 + (a1 - a0) * i as f32 / n as f32;
            c + vec3(a.cos() * r, a.sin() * r, 0.0)
        })
        .collect()
}

/// A stadium (pill) outline in a plane: `u`,`v` are the plane axes.
fn stadium(c: Vec3, u: Vec3, v: Vec3, len: f32, thick: f32, n: usize) -> Vec<Vec3> {
    let r = thick / 2.0;
    let half = (len / 2.0 - r).max(0.0);
    let mut out = Vec::new();
    for i in 0..=n {
        let a = -FRAC_PI_2 + PI * i as f32 / n as f32;
        out.push(c + u * (half + a.cos() * r) + v * (a.sin() * r));
    }
    for i in 0..=n {
        let a = FRAC_PI_2 + PI * i as f32 / n as f32;
        out.push(c + u * (-half + a.cos() * r) + v * (a.sin() * r));
    }
    out
}

/// A rounded box of half size `hu` x `hv` in the plane of `u` and `v`.
fn rbox(c: Vec3, u: Vec3, v: Vec3, hu: f32, hv: f32, r: f32) -> Vec<Vec3> {
    rrect(hu, hv, r, 3).iter().map(|(p, _)| c + u * p.x + v * p.y).collect()
}

// ---------------------------------------------------------------- marks

/// What is printed or moulded on a key, as strokes in units of about half
/// its height.
type Strokes = &'static [&'static [(f32, f32)]];

const PREV: Strokes = &[&[(1.1, 0.8), (0.1, 0.0), (1.1, -0.8)], &[(0.1, 0.8), (-0.9, 0.0), (0.1, -0.8)], &[(-1.1, 0.8), (-1.1, -0.8)]];
const NEXT: Strokes = &[&[(-1.1, 0.8), (-0.1, 0.0), (-1.1, -0.8)], &[(-0.1, 0.8), (0.9, 0.0), (-0.1, -0.8)], &[(1.1, 0.8), (1.1, -0.8)]];
const PLAY_PAUSE: Strokes = &[&[(-0.9, 0.7), (0.1, 0.0), (-0.9, -0.7), (-0.9, 0.7)], &[(0.5, 0.7), (0.5, -0.7)], &[(0.9, 0.7), (0.9, -0.7)]];
const PLAY: Strokes = &[&[(-0.55, 0.8), (0.75, 0.0), (-0.55, -0.8), (-0.55, 0.8)]];
/// the U-turn arrow of a Back key
const BACK: Strokes = &[
    &[(-0.5, 0.9), (-0.9, 0.5), (-0.5, 0.1)],
    &[(-0.9, 0.5), (0.25, 0.5), (0.53, 0.43), (0.73, 0.23), (0.8, -0.05), (0.73, -0.33), (0.53, -0.53), (0.25, -0.6), (-0.7, -0.6)],
];
/// the three bars of a menu key
const MENU: Strokes = &[&[(-0.8, 0.6), (0.8, 0.6)], &[(-0.8, 0.0), (0.8, 0.0)], &[(-0.8, -0.6), (0.8, -0.6)]];

/// The capitals key labels use, in a box 1 high: width and strokes.
fn letter(c: char) -> (f32, Strokes) {
    match c {
        'M' => (0.8, &[&[(0.0, 0.0), (0.0, 1.0), (0.4, 0.4), (0.8, 1.0), (0.8, 0.0)]]),
        'E' => (0.6, &[&[(0.6, 1.0), (0.0, 1.0), (0.0, 0.0), (0.6, 0.0)], &[(0.0, 0.5), (0.5, 0.5)]]),
        'N' => (0.7, &[&[(0.0, 0.0), (0.0, 1.0), (0.7, 0.0), (0.7, 1.0)]]),
        'U' => (0.7, &[&[(0.0, 1.0), (0.0, 0.25), (0.12, 0.05), (0.35, 0.0), (0.58, 0.05), (0.7, 0.25), (0.7, 1.0)]]),
        'V' => (0.75, &[&[(0.0, 1.0), (0.375, 0.0), (0.75, 1.0)]]),
        'O' => (0.8, &[&[(0.25, 0.0), (0.55, 0.0), (0.8, 0.25), (0.8, 0.75), (0.55, 1.0), (0.25, 1.0), (0.0, 0.75), (0.0, 0.25), (0.25, 0.0)]]),
        'L' => (0.6, &[&[(0.0, 1.0), (0.0, 0.0), (0.6, 0.0)]]),
        _ => (0.6, &[]),
    }
}

/// The mark on one key.
#[derive(Clone, Copy)]
enum Mark {
    Text(&'static str),
    Sym(Strokes),
    /// a small triangle pointing away from the pad's centre
    Arrow,
    Blank,
}

// ---------------------------------------------------------------- building

/// A face of the body other than the front.
#[derive(Clone, Copy)]
enum Side {
    Left,
    Right,
    Top,
    Bottom,
    Back,
}

/// A point on the body's surface, its outward normal, and the face's axes:
/// `u` along the face, `v` across it.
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

    /// with `u` and `v` swapped: a slot across the face instead of along it
    fn turned(self) -> Spot {
        Spot { u: self.v, v: self.u, ..self }
    }
}

/// A board's body and screen, measured from its photos.
struct Body {
    size: Vec3,
    /// corner radius of the outline
    corner: f32,
    /// radius of the rounded edge round both faces
    bevel: f32,
    /// the glass on the front: centre, half size, corner radius
    glass: (Vec2, Vec2, f32),
    /// the panel's lit area: centre and size
    lcd: (Vec2, Vec2),
    /// a two-tone split, as a fraction of the height from the top (TS17)
    split: Option<f32>,
}

/// A model under construction.
struct Build {
    half: Vec3,
    polys: Vec<Poly>,
    fill: TriBatch,
    anchors: Vec<Anchor>,
    lcd_center: Vec3,
    lcd_size: Vec2,
    split: Option<f32>,
}

impl Build {
    /// The shell, the glass and the panel's frame.
    fn new(body: &Body) -> Build {
        let half = body.size / 2.0;
        let (hw, hh, hd) = (half.x, half.y, half.z);
        let (corner, bevel) = (body.corner, body.bevel);
        let mut polys: Vec<Poly> = Vec::new();
        let mut fill = TriBatch::default();
        let split = body.split.map(|f| hh - f * body.size.y);

        // --- shell: loops through the bevel cross-section
        let arc_steps = 6;
        let mut cross: Vec<(f32, f32, Vec2)> = Vec::new(); // (outward offset, z, (n_o, n_z))
        for i in 0..=arc_steps {
            let t = FRAC_PI_2 * i as f32 / arc_steps as f32;
            cross.push((-bevel + bevel * t.sin(), hd - bevel + bevel * t.cos(), vec2(t.sin(), t.cos())));
        }
        for i in (0..=arc_steps).rev() {
            let t = FRAC_PI_2 * i as f32 / arc_steps as f32;
            cross.push((-bevel + bevel * t.sin(), -(hd - bevel) - bevel * t.cos(), vec2(t.sin(), -t.cos())));
        }
        let seg = 7;
        let loop_at = |o: f32| -> Vec<(Vec2, Vec2)> { rrect(hw + o, hh + o, corner + o, seg) };
        let loops: Vec<Vec<(Vec2, Vec2)>> = cross.iter().map(|&(o, _, _)| loop_at(o)).collect();
        let mut rings: Vec<Vec<u16>> = Vec::new();
        for (k, (ring, &(_, z, n2))) in loops.iter().zip(&cross).enumerate() {
            let mut ids = Vec::new();
            for &(p, n) in ring {
                let nn = vec3(n.x * n2.x, n.y * n2.x, n2.y).normalize();
                ids.push(fill.vert(vec3(p.x, p.y, z), nn, WHITE));
            }
            rings.push(ids);
            let wire = matches!(k, 0 | 3 | 6) || k == cross.len() - 1 || k == cross.len() - 4 || k == cross.len() - 7;
            if wire {
                let edge = k == 0 || k == cross.len() - 1 || k == arc_steps || k == arc_steps + 1;
                polys.push(Poly {
                    pts: ring.iter().map(|(p, _)| vec3(p.x, p.y, z)).collect(),
                    closed: true,
                    part: if edge { Part::Edge } else { Part::Minor },
                });
            }
        }
        for k in 0..rings.len() - 1 {
            let (a, b) = (&rings[k], &rings[k + 1]);
            for i in 0..a.len() {
                let j = (i + 1) % a.len();
                fill.quad(a[i], a[j], b[j], b[i]);
            }
        }
        // front and back caps
        for (z, nz) in [(hd, 1.0f32), (-hd, -1.0)] {
            let c = fill.vert(vec3(0.0, 0.0, z), vec3(0.0, 0.0, nz), WHITE);
            let ids: Vec<u16> = loop_at(-bevel).iter().map(|(p, _)| fill.vert(vec3(p.x, p.y, z), vec3(0.0, 0.0, nz), WHITE)).collect();
            for i in 0..ids.len() {
                fill.tri(c, ids[i], ids[(i + 1) % ids.len()]);
            }
        }
        // longitudinal wires at corner arc samples and edge midpoints
        for i in 0..loops[0].len() {
            let in_corner = i % (seg + 1);
            if !(in_corner == 0 || in_corner == seg || in_corner == seg / 2 + 1) {
                continue;
            }
            let pts = loops.iter().zip(&cross).map(|(l, &(_, z, _))| vec3(l[i].0.x, l[i].0.y, z)).collect();
            polys.push(Poly { pts, closed: false, part: Part::Minor });
        }
        // two-tone split ring (TS17)
        if let Some(sy) = split {
            let mut pts = Vec::new();
            for &(o, z, _) in cross.iter() {
                pts.push(vec3(hw + o, sy, z));
            }
            for &(o, z, _) in cross.iter().rev() {
                pts.push(vec3(-hw - o, sy, z));
            }
            polys.push(Poly { pts, closed: true, part: Part::Edge });
        }

        // --- the glass, and the panel's frame
        let zf = hd + 0.004;
        let (lc, lcd_size) = body.lcd;
        let lcd_center = vec3(lc.x, lc.y, zf + 0.002);
        let mut b = Build { half, polys, fill, anchors: Vec::new(), lcd_center, lcd_size, split };
        let (gc, gh, gr) = body.glass;
        b.line(rrect(gh.x, gh.y, gr, 4).iter().map(|(p, _)| vec3(p.x + gc.x, p.y + gc.y, zf)).collect(), true, Part::Face);
        let frame = rrect(lcd_size.x / 2.0 + 0.05, lcd_size.y / 2.0 + 0.05, 0.03, 1);
        b.line(frame.iter().map(|(p, _)| vec3(p.x, p.y, 0.0) + lcd_center).collect(), true, Part::Face);
        b.anchor(Feature::Screen, lcd_center + vec3(lcd_size.x * 0.5, lcd_size.y * 0.3, 0.0), Vec3::Z);
        b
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

    /// A point on the front face, just proud of it so its wires show.
    fn front(&self, x: f32, y: f32) -> Vec3 {
        vec3(x, y, self.half.z + 0.004)
    }

    /// A spot on a side: `a` along it (y on the left and right edges, x on
    /// the top, bottom and back), `b` across it (z on the edges, y on the
    /// back).
    fn at(&self, side: Side, a: f32, b: f32) -> Spot {
        let h = self.half;
        match side {
            Side::Left => Spot { p: vec3(-h.x, a, b), n: -Vec3::X, u: Vec3::Y, v: Vec3::Z },
            Side::Right => Spot { p: vec3(h.x, a, b), n: Vec3::X, u: Vec3::Y, v: Vec3::Z },
            Side::Top => Spot { p: vec3(a, h.y, b), n: Vec3::Y, u: Vec3::X, v: Vec3::Z },
            Side::Bottom => Spot { p: vec3(a, -h.y, b), n: -Vec3::Y, u: Vec3::X, v: Vec3::Z },
            Side::Back => Spot { p: vec3(a, b, -h.z), n: -Vec3::Z, u: Vec3::X, v: Vec3::Y },
        }
    }

    // --- ports, keys and grills on the sides and back

    /// USB-C: a rounded slot round its tongue.
    fn usb_c(&mut self, s: Spot) {
        let p = s.out(0.004).p;
        self.line(stadium(p, s.u, s.v, 0.9, 0.32, 8), true, Part::Port);
        self.line(stadium(p, s.u, s.v, 0.66, 0.12, 6), true, Part::Minor);
        self.anchor(Feature::Usb, s.p, s.n);
    }

    /// micro-USB: a trapezoid, its wide side to the front, and the tongue.
    fn micro_usb(&mut self, s: Spot) {
        let p = s.out(0.004);
        let trap = [(-0.38, 0.13), (0.38, 0.13), (0.27, -0.13), (-0.27, -0.13)];
        self.line(trap.iter().map(|&(a, b)| p.shift(a, b).p).collect(), true, Part::Port);
        self.line(vec![p.shift(-0.24, 0.03).p, p.shift(0.24, 0.03).p], false, Part::Minor);
        self.anchor(Feature::Usb, s.p, s.n);
    }

    /// 3.5 mm headphone jack.
    fn jack(&mut self, s: Spot) {
        let p = s.out(0.004).p;
        self.line(disc(p, s.u, s.v, 0.2, 20), true, Part::Port);
        self.line(disc(p, s.u, s.v, 0.12, 16), true, Part::Minor);
        self.anchor(Feature::Headphone, s.p, s.n);
    }

    /// microSD slot, `len` long.
    fn sd(&mut self, s: Spot, len: f32) {
        self.line(stadium(s.out(0.004).p, s.u, s.v, len, 0.16, 5), true, Part::Port);
        self.anchor(Feature::Sd, s.p, s.n);
    }

    /// Reset pinhole.
    fn pinhole(&mut self, s: Spot) {
        let p = s.out(0.004).p;
        self.line(disc(p, s.u, s.v, 0.07, 14), true, Part::Button(Feature::Reset));
        self.line(disc(p, s.u, s.v, 0.16, 18), true, Part::Minor);
        self.anchor(Feature::Reset, s.p, s.n);
    }

    /// A small hole or slot with no part to play (a mic, a vent), or a screw.
    fn hole(&mut self, s: Spot, len: f32, thick: f32) {
        self.line(stadium(s.out(0.004).p, s.u, s.v, len, thick, 4), true, Part::Minor);
    }

    /// A side key `len` along its edge, proud of it.
    fn key(&mut self, s: Spot, len: f32, thick: f32, f: Feature) {
        let top = s.out(0.05);
        self.line(stadium(top.p, s.u, s.v, len, thick, 6), true, Part::Button(f));
        self.line(stadium(s.out(0.004).p, s.u, s.v, len + 0.1, thick + 0.08, 6), true, Part::Minor);
        self.anchor(f, top.p, s.n);
    }

    /// Round side keys that do one thing (Vol+ and Vol-): pointed at
    /// between them.
    fn buttons(&mut self, at: &[Spot], r: f32, f: Feature) {
        for s in at {
            self.line(disc(s.out(0.05).p, s.u, s.v, r, 20), true, Part::Button(f));
            self.line(disc(s.out(0.004).p, s.u, s.v, r + 0.05, 20), true, Part::Minor);
        }
        let mid = at.iter().map(|s| s.out(0.05).p).sum::<Vec3>() / at.len() as f32;
        self.anchor(f, mid, at[0].n);
    }

    /// A volume rocker `len` long: two keys end to end.
    fn rocker(&mut self, s: Spot, len: f32, thick: f32) {
        let top = s.out(0.05);
        for k in [-1.0, 1.0] {
            self.line(stadium(top.shift(k * len / 4.0, 0.0).p, s.u, s.v, len / 2.0 - 0.04, thick, 6), true, Part::Button(Feature::Vol));
        }
        self.line(stadium(s.out(0.004).p, s.u, s.v, len + 0.1, thick + 0.08, 6), true, Part::Minor);
        self.anchor(Feature::Vol, top.p, s.n);
    }

    /// A power slide switch: its track, and the knob at one end of it.
    fn slide(&mut self, s: Spot, track: f32, knob: f32) {
        self.line(rbox(s.out(0.004).p, s.u, s.v, track / 2.0, 0.11, 0.08), true, Part::Minor);
        let k = s.out(0.04).shift(-(track - knob) / 2.0, 0.0);
        self.line(rbox(k.p, s.u, s.v, knob / 2.0, 0.08, 0.06), true, Part::Button(Feature::Slide));
        self.anchor(Feature::Slide, k.p, s.n);
    }

    /// A speaker grill of `cols` x `rows` holes `pitch` apart; `trim` leaves
    /// out the corner holes.
    fn grill(&mut self, s: Spot, cols: usize, rows: usize, pitch: f32, trim: bool) {
        let p = s.out(0.004);
        for j in 0..rows {
            for i in 0..cols {
                if trim && (i == 0 || i == cols - 1) && (j == 0 || j == rows - 1) {
                    continue;
                }
                let (a, b) = ((i as f32 - (cols - 1) as f32 / 2.0) * pitch, (j as f32 - (rows - 1) as f32 / 2.0) * pitch);
                self.line(disc(p.shift(a, b).p, s.u, s.v, 0.03, 6), true, Part::Minor);
            }
        }
        self.anchor(Feature::Speaker, s.p, s.n);
    }

    /// A camera lens.
    fn camera(&mut self, s: Spot) {
        let p = s.out(0.004).p;
        self.line(disc(p, s.u, s.v, 0.34, 32), true, Part::Button(Feature::Camera));
        self.line(disc(p, s.u, s.v, 0.2, 24), true, Part::Face);
        self.line(disc(p, s.u, s.v, 0.07, 12), true, Part::Minor);
        self.anchor(Feature::Camera, s.p, s.n);
    }

    // --- the front

    /// A round pad at `c`: four keys in a ring of radius `r` round a centre
    /// key of radius `btn`, with more edges at `rims` (a groove, a gap).
    /// The ring's keys light as quarter arcs. Returns the radius their
    /// marks sit at.
    fn pad(&mut self, c: Vec2, r: f32, btn: f32, rims: &[f32]) -> f32 {
        let wc = self.front(c.x, c.y);
        self.line(disc(wc, Vec3::X, Vec3::Y, r, 72), true, Part::Wheel);
        for &rr in rims {
            self.line(disc(wc, Vec3::X, Vec3::Y, rr, 72), true, Part::Minor);
        }
        self.line(disc(wc, Vec3::X, Vec3::Y, btn, 40), true, Part::Button(Feature::Select));
        self.anchor(Feature::Select, wc, Vec3::Z);
        let at = (r + btn) / 2.0 + 0.03;
        for (f, a) in [(Feature::Right, 0.0), (Feature::Up, FRAC_PI_2), (Feature::Left, PI), (Feature::Down, -FRAC_PI_2)] {
            self.line(arc(wc, r - 0.14, a - 0.55, a + 0.55, 14), false, Part::Button(f));
            self.anchor(f, wc + vec3(a.cos(), a.sin(), 0.0) * at, Vec3::Z);
        }
        at
    }

    /// The marks on a pad's keys, `at` from its centre: top, left, right,
    /// bottom, centre.
    fn marks(&mut self, c: Vec2, at: f32, marks: [Mark; 5]) {
        let dirs = [vec2(0.0, 1.0), vec2(-1.0, 0.0), vec2(1.0, 0.0), vec2(0.0, -1.0), Vec2::ZERO];
        for (d, m) in dirs.into_iter().zip(marks) {
            let p = c + d * at;
            self.mark(self.front(p.x, p.y), d, m);
        }
    }

    fn mark(&mut self, p: Vec3, dir: Vec2, m: Mark) {
        match m {
            Mark::Text(s) => self.text(p, 0.16, s, Part::Glyph),
            Mark::Sym(st) => self.strokes(p, 0.13, st, Part::Glyph),
            Mark::Arrow => {
                let (d, n) = (dir.extend(0.0) * 0.14, vec3(-dir.y, dir.x, 0.0) * 0.14);
                self.line(vec![p + d * 0.55, p - d * 0.45 + n * 0.6, p - d * 0.45 - n * 0.6, p + d * 0.55], false, Part::Glyph);
            }
            Mark::Blank => {}
        }
    }

    /// Strokes centred on `c` in the front plane, `s` cm a unit.
    fn strokes(&mut self, c: Vec3, s: f32, st: Strokes, part: Part) {
        for l in st {
            self.line(l.iter().map(|&(x, y)| c + vec3(x * s, y * s, 0.0)).collect(), false, part);
        }
    }

    /// A label in capitals `h` high, centred on `c`.
    fn text(&mut self, c: Vec3, h: f32, s: &str, part: Part) {
        let gap = 0.3;
        let w = s.chars().map(|ch| letter(ch).0 + gap).sum::<f32>() - gap;
        let mut x = -w / 2.0;
        for ch in s.chars() {
            let (lw, st) = letter(ch);
            self.strokes(c + vec3(x * h, -h / 2.0, 0.0), h, st, part);
            x += lw + gap;
        }
    }

    /// A round key on the front, with its mark.
    fn front_key(&mut self, c: Vec2, r: f32, f: Feature, m: Mark) {
        let p = self.front(c.x, c.y);
        self.line(disc(p, Vec3::X, Vec3::Y, r, 32), true, Part::Button(f));
        self.mark(p, Vec2::ZERO, m);
        self.anchor(f, p, Vec3::Z);
    }

    /// A touch key: only its icon, which lights.
    fn touch_key(&mut self, c: Vec2, st: Strokes, f: Feature) {
        let p = self.front(c.x, c.y);
        self.strokes(p, 0.13, st, Part::Button(f));
        self.anchor(f, p, Vec3::Z);
    }

    /// The pad's centre key powers the player too: its inner edge lights
    /// for Power.
    fn centre_power(&mut self, c: Vec2, r: f32) {
        let p = self.front(c.x, c.y);
        self.line(disc(p, Vec3::X, Vec3::Y, r, 40), true, Part::Button(Feature::Power));
        self.anchor(Feature::Power, p, Vec3::Z);
    }
}

// ---------------------------------------------------------------- boards
// From the photos on the website (assets/images/<id>/), scaled by the
// USB-C port or the panel's size; sides as seen from the front.

/// YP3: black and grippy; a D-pad wheel with its symbols moulded in, whose
/// centre key is power too; reset pinhole on the right, microSD on the
/// left, the speaker on the back near the top.
fn yp3() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(3.97, 8.89, 0.95),
        corner: 0.6,
        bevel: 0.3,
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

/// YP3-S: plastic in six colours, glass almost edge to edge; a round pad
/// with M, VOL and arrows printed on; the power slide switch between the
/// jack and USB-C on the bottom, microSD on the right edge, the speaker
/// grill mid-back. No reset hole.
fn yp3_s() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(3.97, 8.9, 0.85),
        corner: 0.3,
        bevel: 0.15,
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

/// YP3-A: an aluminium tube with plastic end caps (an iPod nano look); a
/// white ring marked MENU, VOL and arrows round a plain centre key; the
/// power slide switch (top left, front up) and microSD (on top, towards
/// the back: the screen fills the front) on top, micro-USB, the mic and the
/// jack between two screws on the bottom. About the YP3's size (the user's
/// measure). No reset hole, no speaker seen.
fn yp3_a() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(3.97, 8.89, 0.95),
        corner: 0.4,
        bevel: 0.28,
        glass: (vec2(0.0, 2.08), vec2(1.52, 1.88), 0.05),
        lcd: (vec2(0.0, 2.08), vec2(2.8, 3.5)),
        split: None,
    });
    let c = vec2(0.0, b.down(0.737));
    let at = b.pad(c, 1.31, 0.58, &[0.64]);
    b.marks(c, at, [Mark::Text("MENU"), Mark::Sym(PREV), Mark::Sym(NEXT), Mark::Text("VOL"), Mark::Blank]);
    // the switch, and the card slot behind the screen, towards the back
    b.slide(b.at(Side::Top, -0.9, 0.04), 0.95, 0.75);
    b.sd(b.at(Side::Top, 0.3, -0.16), 1.12);
    b.micro_usb(b.at(Side::Bottom, -0.96, 0.0));
    b.hole(b.at(Side::Bottom, 0.0, 0.0), 0.3, 0.1);
    b.jack(b.at(Side::Bottom, 0.96, 0.0));
    for x in [-1.62, 1.62] {
        b.hole(b.at(Side::Bottom, x, 0.0), 0.14, 0.14);
    }
    b
}

/// YP3-T28M: a metal frame round a 2.8" touchscreen; power, Vol+, Vol- and
/// the reset pinhole down the right edge, microSD on the left, the speaker
/// on the top edge, two slots between USB-C and the jack.
fn yp3_t28m() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(5.6, 7.8, 1.0),
        corner: 0.5,
        bevel: 0.25,
        glass: (vec2(0.0, 0.0), vec2(2.51, 3.61), 0.3),
        lcd: (vec2(0.0, 0.5), vec2(4.32, 5.6)),
        split: None,
    });
    b.buttons(&[b.at(Side::Right, b.down(0.35), 0.0)], 0.25, Feature::Power);
    b.buttons(&[b.at(Side::Right, b.down(0.502), 0.0), b.at(Side::Right, b.down(0.646), 0.0)], 0.25, Feature::Vol);
    b.pinhole(b.at(Side::Right, b.down(0.77), 0.0));
    b.sd(b.at(Side::Left, b.down(0.74), 0.0), 1.15);
    b.grill(b.at(Side::Top, 0.0, 0.0), 7, 1, 0.17, false);
    b.usb_c(b.at(Side::Bottom, -1.57, 0.0));
    for x in [-0.34, 0.34] {
        b.hole(b.at(Side::Bottom, x, 0.0).turned(), 0.26, 0.1);
    }
    b.jack(b.at(Side::Bottom, 1.4, 0.0));
    b
}

/// TS17: two-tone, the top part round the glass in a colour; a ring of M,
/// prev, next and Back round play; power between USB-C and the jack on
/// the bottom, the volume rocker on the right, microSD on the left, the
/// reset pinhole on the back.
fn ts17() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(3.97, 8.89, 0.95),
        corner: 0.5,
        bevel: 0.3,
        glass: (vec2(0.0, 2.065), vec2(1.68, 2.2), 0.22),
        lcd: (vec2(0.0, 2.205), vec2(2.72, 3.36)),
        split: Some(0.535),
    });
    // "HiFi Player" under the panel
    let y = b.lcd_center.y - b.lcd_size.y / 2.0 - 0.38;
    for (x0, x1) in [(-0.75, 0.45), (0.62, 0.9)] {
        b.line(vec![b.front(x0, y), b.front(x1, y)], false, Part::Glyph);
    }
    let c = vec2(0.0, b.down(0.757));
    let at = b.pad(c, 1.45, 0.5, &[1.39]);
    b.marks(c, at, [Mark::Text("M"), Mark::Sym(PREV), Mark::Sym(NEXT), Mark::Sym(BACK), Mark::Sym(PLAY_PAUSE)]);
    b.usb_c(b.at(Side::Bottom, -1.0, 0.0));
    b.key(b.at(Side::Bottom, 0.0, 0.0), 0.5, 0.22, Feature::Power);
    b.jack(b.at(Side::Bottom, 1.0, 0.0));
    b.rocker(b.at(Side::Right, b.down(0.735), 0.0), 1.75, 0.3);
    b.sd(b.at(Side::Left, b.down(0.73), 0.0), 0.9);
    b.pinhole(b.at(Side::Back, 0.0, b.down(0.93)));
    b
}

/// TS28: the TS17's guts behind a touchscreen, in white; Back, play and M
/// down the left edge over microSD, prev/Vol+ and next/Vol- on the right,
/// power between USB-C and the jack on the bottom, two mic slots on top;
/// the reset pinhole and the speaker grill on the back.
fn ts28() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(4.4, 6.15, 0.95),
        corner: 0.45,
        bevel: 0.28,
        glass: (vec2(0.0, 0.0), vec2(1.88, 2.75), 0.15),
        lcd: (vec2(0.0, 0.2), vec2(3.6, 4.8)),
        split: None,
    });
    b.buttons(&[b.at(Side::Left, b.down(0.19), 0.0)], 0.2, Feature::Back);
    b.key(b.at(Side::Left, b.down(0.31), 0.0), 0.55, 0.36, Feature::Select);
    b.buttons(&[b.at(Side::Left, b.down(0.44), 0.0)], 0.2, Feature::Menu);
    b.sd(b.at(Side::Left, b.down(0.81), -0.18), 1.1);
    b.buttons(&[b.at(Side::Right, b.down(0.21), 0.0), b.at(Side::Right, b.down(0.355), 0.0)], 0.2, Feature::Vol);
    b.usb_c(b.at(Side::Bottom, -0.57, 0.0));
    b.key(b.at(Side::Bottom, 0.48, 0.0), 0.45, 0.2, Feature::Power);
    b.jack(b.at(Side::Bottom, 1.28, 0.0));
    for x in [-0.13, 0.13] {
        b.hole(b.at(Side::Top, x, 0.0).turned(), 0.2, 0.08);
    }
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
        corner: 0.85,
        bevel: 0.3,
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
/// top.
fn m7() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(4.1, 8.9, 0.8),
        corner: 0.3,
        bevel: 0.25,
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
    b
}

/// D30: watch-sized (2" by 1 5/8", the user's measure), a metal frame
/// round a 2" touchscreen; a small hole (not a reset: probably the mic),
/// power and microSD on the left edge, the volume rocker (13/16") on the
/// right; a camera and the speaker grill on the back.
fn d30() -> Build {
    let mut b = Build::new(&Body {
        size: vec3(4.13, 5.08, 1.0),
        corner: 0.55,
        bevel: 0.3,
        glass: (vec2(0.0, 0.0), vec2(1.72, 2.2), 0.35),
        lcd: (vec2(0.0, 0.0), vec2(3.05, 4.06)),
        split: None,
    });
    b.hole(b.at(Side::Left, b.down(0.167), 0.0).turned(), 0.13, 0.13);
    b.key(b.at(Side::Left, b.down(0.333), 0.0), 0.9, 0.3, Feature::Power);
    b.sd(b.at(Side::Left, b.down(0.64), 0.0), 1.1);
    b.rocker(b.at(Side::Right, b.down(0.42), 0.0), 2.06, 0.3);
    b.usb_c(b.at(Side::Bottom, -0.6, 0.0));
    b.jack(b.at(Side::Bottom, 1.16, 0.0));
    b.camera(b.at(Side::Back, 0.9, b.down(0.13)));
    // the speaker: two blocks of slots in a rounded frame, low on the back
    let s = b.at(Side::Back, 0.0, b.down(0.86));
    b.line(rbox(s.out(0.004).p, s.u, s.v, 0.55, 0.3, 0.2), true, Part::Minor);
    for (x, y) in [(-0.25, -0.13), (-0.25, 0.0), (-0.25, 0.13), (0.25, -0.13), (0.25, 0.0), (0.25, 0.13)] {
        b.hole(s.shift(x, y), 0.38, 0.06);
    }
    b.anchor(Feature::Speaker, s.p, s.n);
    b
}

impl Player {
    /// The first board of a family (the select screen's three).
    pub fn new(kind: Kind) -> Player {
        Player::of(Board::of(kind).next().expect("every family has a board"))
    }

    /// This board's own model.
    pub fn of(board: Board) -> Player {
        let b = match board {
            Board::Yp3 => yp3(),
            Board::Yp3S => yp3_s(),
            Board::Yp3A => yp3_a(),
            Board::Yp3T28m => yp3_t28m(),
            Board::Ts17 => ts17(),
            Board::Ts28 => ts28(),
            Board::Yp4 => yp4(),
            Board::M7 => m7(),
            Board::D30 => d30(),
        };
        Player {
            kind: board.kind(),
            board,
            polys: b.polys,
            fill: b.fill,
            anchors: b.anchors,
            lcd_center: b.lcd_center,
            lcd_size: b.lcd_size,
            dims: b.half * 2.0,
            split: b.split,
        }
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

    #[test]
    fn boards_point_at_what_they_have() {
        for b in Board::ALL {
            let p = Player::of(b);
            assert_eq!(p.kind, b.kind());
            for f in [Feature::Usb, Feature::Headphone, Feature::Sd, Feature::Screen] {
                assert!(p.anchor(f).is_some(), "{}: no {f:?}", b.id());
            }
            // a part that lights is a part the HUD can point at
            for q in &p.polys {
                if let Part::Button(f) = q.part {
                    assert!(p.anchor(f).is_some(), "{}: {f:?} lights but has no anchor", b.id());
                }
            }
            for (i, a) in p.anchors.iter().enumerate() {
                assert!(!p.anchors[..i].iter().any(|o| o.feature == a.feature), "{}: two {:?}", b.id(), a.feature);
                // on the body, or on a key proud of it
                assert!(a.pos.abs().cmple(p.dims / 2.0 + 0.06).all(), "{}: {:?} off the body", b.id(), a.feature);
                assert!((a.normal.length() - 1.0).abs() < 1e-4);
            }
        }
        assert_eq!(Player::new(Kind::Yp4).board, Board::Yp4);
    }
}
