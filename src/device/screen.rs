//! What a YP3-family player's screen shows after its first start with a
//! model somebody picked, and which model to try next. Rockbox draws its
//! menu the same on all of them, but sets the screen up as the flag's model
//! says. Seen on real players: a YP3 set to the YP3-S or YP3-A inverts the
//! colours, sharp and steady otherwise; a YP3-S or YP3-A set to the YP3 is
//! garbled and slanted. The YP3 and YP3-C are set up alike, and nobody has
//! seen a YP3-S and YP3-A set to each other: a screen that looks right
//! doesn't tell the two of either pair apart, their keys do.

use super::board::Board::{self, Yp3, Yp3A, Yp3A2, Yp3C, Yp3S};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shows {
    /// white text on black, a golden bar on the selected line
    Right,
    /// dark text on white, a dark bar
    Inverted,
    /// noise, or lines that slant
    Garbled,
    /// nothing, even after a key press: to be expected of a YP3-A2 set to
    /// another model, seen on no player yet
    Dark,
}

/// Whether to ask about a model picked for a player: one whose
/// screen a wrong flag spoils.
pub fn asks(b: Board) -> bool {
    [Yp3, Yp3C, Yp3S, Yp3A, Yp3A2].contains(&b)
}

/// The models left to try when the screen isn't right, the likeliest first;
/// none: no model rockslop knows fits. `tried`: every model whose screen
/// was wrong, this one included. `known`: the models the player's own
/// firmware is known for, which go first.
pub fn next(tried: &[Board], shows: Shows, known: &[Board]) -> Vec<Board> {
    // set up alike: one's wrong screen is the other's too
    let pair = [Yp3, Yp3C];
    let out = |b: &Board| tried.contains(b) || (pair.contains(b) && tried.iter().any(|t| pair.contains(t)));
    let order: &[Board] = match (tried.last(), shows) {
        (_, Shows::Right) => return Vec::new(),
        (Some(Yp3S | Yp3A), Shows::Inverted) => &[Yp3, Yp3C, Yp3S, Yp3A],
        // (the YP3-A2 has its panel's reset elsewhere)
        (_, Shows::Dark) => &[Yp3A2, Yp3S, Yp3A, Yp3, Yp3C],
        _ => &[Yp3S, Yp3A, Yp3, Yp3C],
    };
    let mut left: Vec<Board> = order.iter().copied().filter(|b| !out(b)).collect();
    left.sort_by_key(|b| !known.contains(b));
    left
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the player `is` shows with its flag at `set`, as far as is
    /// known (the YP3-S and YP3-A as each other: taken as wrong, the worst
    /// case).
    fn shown(is: Board, set: Board) -> Shows {
        let pair = |b| [Yp3, Yp3C].contains(&b);
        match (pair(is), pair(set)) {
            (true, true) => Shows::Right,
            (true, false) => Shows::Inverted,
            (false, true) => Shows::Garbled,
            (false, false) if is == set => Shows::Right,
            _ => Shows::Garbled,
        }
    }

    #[test]
    fn every_wrong_pick_ends_at_a_right_screen() {
        for is in [Yp3, Yp3C, Yp3S, Yp3A] {
            for first in [Yp3, Yp3C, Yp3S, Yp3A] {
                let (mut tried, mut set) = (Vec::new(), first);
                while shown(is, set) != Shows::Right {
                    tried.push(set);
                    let left = next(&tried, shown(is, set), &[]);
                    assert!(!left.iter().any(|b| tried.contains(b)));
                    set = *left.first().unwrap_or_else(|| panic!("{is:?} picked as {first:?}: stuck after {tried:?}"));
                }
                assert!(tried.len() <= 2, "{is:?} picked as {first:?}: {tried:?}");
            }
        }
    }

    #[test]
    fn the_likeliest_first_and_an_end() {
        assert_eq!(next(&[Yp3S], Shows::Inverted, &[]), [Yp3, Yp3C, Yp3A]);
        assert_eq!(next(&[Yp3S], Shows::Garbled, &[]), [Yp3A, Yp3, Yp3C]);
        assert_eq!(next(&[Yp3A], Shows::Garbled, &[]), [Yp3S, Yp3, Yp3C]);
        // never a YP3-C for a YP3, or the other way
        assert_eq!(next(&[Yp3], Shows::Garbled, &[]), [Yp3S, Yp3A]);
        assert_eq!(next(&[Yp3C], Shows::Inverted, &[]), [Yp3S, Yp3A]);
        // its firmware's own model, if that isn't out already
        assert_eq!(next(&[Yp3], Shows::Garbled, &[Yp3A]), [Yp3A, Yp3S]);
        assert_eq!(next(&[Yp3A], Shows::Garbled, &[Yp3A]), [Yp3S, Yp3, Yp3C]);
        // a dark one is a YP3-A2's, the rest as if garbled
        for set in [Yp3, Yp3S, Yp3A, Yp3C] {
            let left = next(&[set], Shows::Dark, &[]);
            assert!(left[0] == Yp3A2 && left[1..] == next(&[set], Shows::Garbled, &[]));
        }
        assert_eq!(next(&[Yp3A, Yp3A2], Shows::Dark, &[]), [Yp3S, Yp3, Yp3C]);
        // another player altogether
        assert_eq!(next(&[Yp3S, Yp3A, Yp3], Shows::Garbled, &[]), []);
        assert_eq!(next(&[Yp3, Yp3S], Shows::Right, &[]), []);
        assert!(!asks(Board::Yp3T28m) && !asks(Board::Yp3V) && !asks(Board::Yp4));
    }
}
