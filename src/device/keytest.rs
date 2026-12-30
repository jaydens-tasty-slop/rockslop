//! The key test that names a YP3-family model: which keys the player has,
//! and what each does to the key ladder (ADC channel 1) and the key pad,
//! read in download mode. A test of presses, never of the idle level
//! alone: the YP3's idle moves with the card.
//!
//! The bands (12-bit ladder readings) are the Rockbox side's, measured on
//! each board: the YP3-S and YP3-A idle high (0xfd9..0xff5) and tell
//! apart by what Right and Left read; the YP3 idles lower with a card in
//! (about 0xe80) and as high as they do without (0xfd3..0xfe7, F-0315),
//! and has its Left and Right on the key pad instead; the YP3-T28M has
//! neither Right nor Left, only Vol+ and Vol-; the YP3-C's five keys are
//! all on the ladder (F-0318). The YP3-A2 reads like a YP3-A but for Up and
//! Down (F-0326, and its owner's kit): its Right and Left are too close to
//! tell it. The YP3-V's keys are on
//! another ADC channel, which download mode doesn't read here: its boot
//! loader names it.

use super::board::Board;
use super::sl6801_triage::Press;

/// The keys of the test, as pressed. None: not on the player, or never
/// seen held.
#[derive(Clone, Copy, Debug, Default)]
pub struct Keys {
    /// the ladder at rest
    pub idle: u32,
    pub right: Option<Press>,
    pub left: Option<Press>,
    pub up: Option<Press>,
    pub down: Option<Press>,
    pub vol_up: Option<Press>,
    pub vol_down: Option<Press>,
}

/// The key ladder's reading of a key when it's the only thing that moved.
fn on_ladder(p: &Option<Press>) -> Option<u32> {
    p.and_then(|p| p.ladder).filter(|_| p.is_some_and(|p| !p.pad_up && !p.pad_dn))
}

/// Whether an MP230's or K177's Up reads where theirs does (F-0302). The
/// player of rockbox issue 44 says K177 too, and its Up is at 0x9e2. None:
/// Up wasn't read.
pub fn up_as_mp230(up: &Option<Press>) -> Option<bool> {
    up.as_ref().map(|_| on_ladder(up).is_some_and(|l| (0x6a0..0x830).contains(&l)))
}

/// Whether a press of Right alone is a YP3-S's or a YP3-A's: the two are
/// told apart by eye, and as the other one every direction is wrong. A
/// YP3-A2's counts as a YP3-A's: `a_or_a2` tells. None: neither's.
pub fn right_of(right: &Option<Press>) -> Option<Board> {
    match on_ladder(right)? {
        0x3ec..=0x5a0 => Some(Board::Yp3S),
        0..0x0a0 => Some(Board::Yp3A),
        _ => None,
    }
}

/// What the check of a pick says, from Right and, where Right isn't the
/// pick's, Left: another key pressed by mistake (Left on a YP3-S, M on a
/// YP3-C) reads as a YP3-A's Right, so the two must agree. A: Right below
/// Left; S: Left below Right, under any load on the ladder.
pub fn right_left(right: &Option<Press>, left: &Option<Press>) -> Option<Board> {
    let (r, l) = (on_ladder(right)?, on_ladder(left)?);
    match right_of(right)? {
        Board::Yp3A if (0x250..0x410).contains(&l) => Some(Board::Yp3A),
        Board::Yp3S if l < 0x150 && l < r => Some(Board::Yp3S),
        _ => None,
    }
}

/// A YP3-A or a YP3-A2, by Up and Down (0x7de to 0x820 and 0xaa2, or 0xa17
/// and 0xbeb): both have to say the same.
pub fn a_or_a2(up: &Option<Press>, down: &Option<Press>) -> Option<Board> {
    match (on_ladder(up)?, on_ladder(down)?) {
        (0x6a0..0x910, 0x910..0xb40) => Some(Board::Yp3A),
        (0x910..0xb00, 0xb40..0xd00) => Some(Board::Yp3A2),
        _ => None,
    }
}

/// The other of the YP3-S and YP3-A, for a flag at `b` that the keys
/// (`tested`) didn't confirm: their screens look alike, their arrows don't.
pub fn other(b: Board, tested: Option<Board>) -> Option<Board> {
    match b {
        _ if tested == Some(b) => None,
        Board::Yp3S => Some(Board::Yp3A),
        Board::Yp3A => Some(Board::Yp3S),
        _ => None,
    }
}

/// Right and Left as on a YP3-A or YP3-A2: Up and Down are asked for too.
pub fn a_like(right: &Option<Press>, left: &Option<Press>) -> bool {
    right_of(right) == Some(Board::Yp3A) && on_ladder(left).is_some_and(|v| (0x330..=0x410).contains(&v))
}

/// The one model these presses fit, if exactly one does.
pub fn looks_like(k: &Keys) -> Option<Board> {
    let high = (0xfc0..=0xfff).contains(&k.idle);
    let low_idle = (0xd00..=0xf50).contains(&k.idle);
    // a YP3-A with a further load on the ladder rests at 0xd87, its keys
    // still in their bands: for it and the YP3-S the idle level only says
    // that no key is held
    let rest = (0xd00..=0xfff).contains(&k.idle);
    let a_like = rest && a_like(&k.right, &k.left);
    let fits: Vec<Board> = [
        (Board::Yp3S, rest && right_of(&k.right) == Some(Board::Yp3S) && on_ladder(&k.left).is_some_and(|v| v < 0x150)),
        (Board::Yp3A, a_like && a_or_a2(&k.up, &k.down) == Some(Board::Yp3A)),
        (Board::Yp3A2, a_like && a_or_a2(&k.up, &k.down) == Some(Board::Yp3A2)),
        // (stock's bands; it has Vol+ and Vol- too, but Right is asked first)
        (Board::Yp3C, high && on_ladder(&k.right).is_some_and(|v| (0xb90..0xe00).contains(&v)) && on_ladder(&k.left).is_some_and(|v| (0x900..0xb90).contains(&v))),
        // Right to ground, Left to the supply, the ladder untouched
        (Board::Yp3, (low_idle || high) && k.right.is_some_and(|p| p.pad_up && p.ladder.is_none()) && k.left.is_some_and(|p| p.pad_dn && p.ladder.is_none())),
        (Board::Yp3T28m, low_idle && k.right.is_none() && k.left.is_none() && on_ladder(&k.vol_up).is_some_and(|v| v <= 0x38f) && on_ladder(&k.vol_down).is_some_and(|v| (0x390..=0xc8f).contains(&v))),
    ]
    .into_iter()
    .filter_map(|(b, ok)| ok.then_some(b))
    .collect();
    match fits[..] {
        [b] => Some(b),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_other_of_the_two() {
        use Board::{Yp3, Yp3A, Yp3S};
        assert_eq!((other(Yp3S, None), other(Yp3A, None)), (Some(Yp3A), Some(Yp3S)));
        // (kept against the keys' word: said too)
        assert_eq!((other(Yp3S, Some(Yp3A)), other(Yp3S, Some(Yp3S)), other(Yp3, None)), (Some(Yp3A), None, None));
    }

    fn ladder(v: u32) -> Option<Press> {
        Some(Press { ladder: Some(v), pad_up: false, pad_dn: false })
    }

    fn pad(up: bool) -> Option<Press> {
        Some(Press { ladder: None, pad_up: up, pad_dn: !up })
    }

    #[test]
    fn each_board_by_its_presses() {
        let k = |idle, right, left| Keys { idle, right, left, up: ladder(0x800), down: ladder(0xaa2), ..Keys::default() };
        assert_eq!(looks_like(&k(0xff0, ladder(0x480), ladder(0x0f0))), Some(Board::Yp3S));
        assert_eq!(looks_like(&k(0xfff, ladder(0x010), ladder(0x3a0))), Some(Board::Yp3A));
        assert_eq!(looks_like(&k(0xe00, pad(true), pad(false))), Some(Board::Yp3));
        // a YP3 without a card, and the lowest S and A so far
        assert_eq!(looks_like(&k(0xfd3, pad(true), pad(false))), Some(Board::Yp3));
        assert_eq!(looks_like(&k(0xfd9, ladder(0x433), ladder(0x01d))), Some(Board::Yp3S));
        assert_eq!(looks_like(&k(0xfda, ladder(0x000), ladder(0x3a8))), Some(Board::Yp3A));
        // a YP3-A resting low
        assert_eq!(looks_like(&k(0xd87, ladder(0x000), ladder(0x382))), Some(Board::Yp3A));
        assert_eq!(looks_like(&k(0xfff, ladder(0xd74), ladder(0xabb))), Some(Board::Yp3C));
        // the YP3-A2 of rockbox issue 65; Up and Down have to agree
        let a2 = Keys { up: ladder(0xa17), down: ladder(0xbeb), ..k(0xfff, ladder(0x053), ladder(0x3fa)) };
        assert_eq!(looks_like(&a2), Some(Board::Yp3A2));
        for (up, down) in [(0x800, 0xbeb), (0xa17, 0xaa2)] {
            assert_eq!(looks_like(&Keys { up: ladder(up), down: ladder(down), ..a2 }), None);
        }
        assert_eq!(looks_like(&Keys { up: None, ..a2 }), None);
        assert_eq!(looks_like(&Keys { down: None, ..k(0xfff, ladder(0x010), ladder(0x3a0)) }), None);
        let t28m = Keys { idle: 0xe90, vol_up: ladder(0x010), vol_down: ladder(0xa20), ..Keys::default() };
        assert_eq!(looks_like(&t28m), Some(Board::Yp3T28m));
    }

    /// Right alone: an S's or an A's, else neither (its Up and Down, a
    /// YP3's Right on the pad, a YP3-C's, no press).
    #[test]
    fn right_alone() {
        for (v, b) in [(0x433, Some(Board::Yp3S)), (0x446, Some(Board::Yp3S)), (0x000, Some(Board::Yp3A)), (0x053, Some(Board::Yp3A)), (0x382, None), (0x752, None), (0x97f, None), (0xd74, None)] {
            assert_eq!(right_of(&ladder(v)), b, "{v:03x}");
        }
        assert_eq!((right_of(&pad(true)), right_of(&None)), (None, None));
        // and with Left: an S, with a load too, an A, one resting low
        for (r, l, b) in [
            (0x446, 0x01c, Some(Board::Yp3S)),
            (0x414, 0x01c, Some(Board::Yp3S)),
            (0x001, 0x3a3, Some(Board::Yp3A)),
            (0x000, 0x382, Some(Board::Yp3A)),
            // an S's two keys the other way round, a YP3-C's M and Previous,
            // the same key twice
            (0x01c, 0x446, None),
            (0x02e, 0xa9e, None),
            (0x000, 0x000, None),
            (0x446, 0x446, None),
        ] {
            assert_eq!(right_left(&ladder(r), &ladder(l)), b, "{r:03x} {l:03x}");
        }
        assert_eq!(right_left(&ladder(0), &None), None);
    }

    /// Presses that fit none, or the wrong keys, name nothing.
    #[test]
    fn no_guess_from_less() {
        let k = |idle, right, left| Keys { idle, right, left, ..Keys::default() };
        // the same bands, the keys the other way round
        assert_eq!(looks_like(&k(0xff0, ladder(0x0f0), ladder(0x480))), None);
        assert_eq!(looks_like(&k(0xff0, ladder(0x480), None)), None, "no Left");
        // an idle level alone, whatever it is
        assert_eq!(looks_like(&k(0xff0, None, None)), None);
        assert_eq!(looks_like(&k(0xe00, None, None)), None);
        assert_eq!(looks_like(&k(0xfe0, None, None)), None);
        // a key held at rest
        assert_eq!(looks_like(&k(0xc00, ladder(0x480), ladder(0x0f0))), None);
        // one key on the pad, the other on the ladder
        assert_eq!(looks_like(&k(0xfe0, pad(true), ladder(0x01d))), None);
        // T28M: both Vol keys, in their bands
        let vols = |up, down| Keys { idle: 0xe90, vol_up: ladder(up), vol_down: ladder(down), ..Keys::default() };
        assert_eq!(looks_like(&vols(0x010, 0x010)), None);
        assert_eq!(looks_like(&vols(0xa20, 0x010)), None);
        assert_eq!(looks_like(&Keys { idle: 0xe90, vol_up: ladder(0x010), ..Keys::default() }), None);
    }
}
