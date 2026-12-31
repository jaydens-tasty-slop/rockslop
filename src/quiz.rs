//! "Which one is mine?": a short decision tree over what the players look
//! like, from the website's hardware rows (rockslop.jayd.ml/players/). The
//! YP3, YP3-S and YP3-A look the same on USB, so their owners can only tell
//! them apart by eye. Pure data: the GUI shows it with the 3D models, the
//! CLI asks it in text. Every question also offers NOT SURE, which leads to
//! the unknown-player path (as does an answer the tree has no player for).
//!
//! Every user-visible line here is a key in assets/lang/strings.txt.

use crate::device::board::Board;
use crate::releases::{Flavour, List};

/// The part of the player a question is about: the GUI turns the models
/// to show it and lights it up.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Screen,
    Camera,
    Usb,
    /// the keys on the front
    Keys,
    /// keys on the edges (volume, power)
    Edge,
    /// a power slide switch
    Slide,
    /// separate M and Back keys
    Menu,
    /// a clip on the back
    Clip,
    /// a hole for a strap
    Strap,
}

/// Where an answer leads.
#[derive(Clone, Copy, Debug)]
pub enum Next {
    Ask(usize),
    Is(&'static Leaf),
    /// a player that isn't in the tree
    Unknown,
}

pub struct Answer {
    /// short, uppercase: the button
    pub label: &'static str,
    /// a few words under it ("" for none)
    pub hint: &'static str,
    pub next: Next,
}

pub struct Question {
    pub ask: &'static str,
    /// how to tell, in a few words
    pub hint: &'static str,
    pub part: Part,
    pub answers: &'static [Answer],
}

/// What rockslop can do for a player.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum What {
    Board(Board),
    /// its chip can't run Rockbox
    Rejected,
    /// nobody knows what's inside yet
    Unknown,
}

/// Where the quiz ends: a player, with its site page.
#[derive(Debug)]
pub struct Leaf {
    /// the website's id for it (`Board::id` for a board)
    pub id: &'static str,
    pub name: &'static str,
    pub what: What,
    /// the 3D model shown for it: its own, or for a player rockslop has no
    /// model of, the board it looks most like
    pub model: Board,
    /// what to check it against, in plain words (from its page)
    pub looks: &'static [&'static str],
    /// the brand it's sold under (a board's is `Board::brand`)
    pub brand: Option<&'static str>,
}

/// What the quiz's result means today.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    /// rockslop can install it now
    Install(Board),
    /// known, but there's no release for it yet
    Soon(Board),
    Rejected,
    Unknown,
}

impl Leaf {
    /// Its page on the website, with its photos.
    pub fn page(&self) -> String {
        match self.what {
            What::Board(_) => format!("{}/players/{}/", crate::WEBSITE, self.id),
            _ => format!("{}/players/failed/{}/", crate::WEBSITE, self.id),
        }
    }

    /// `offered`: whether rockslop offers a model (`offered` below).
    pub fn verdict(&self, offered: impl Fn(Board) -> bool) -> Verdict {
        match self.what {
            What::Board(b) if offered(b) => Verdict::Install(b),
            What::Board(b) => Verdict::Soon(b),
            What::Rejected => Verdict::Rejected,
            What::Unknown => Verdict::Unknown,
        }
    }
}

/// Whether rockslop offers model `b` by the releases: `list` the releases
/// (None: not had yet, or not at all, offline), `listed` the models the
/// newest non-prerelease package for its target is for (`List::deciding`;
/// None: not read yet). A release must have a build for its target, and a
/// model that waits for its own must be listed. With no list, a model that
/// doesn't wait is taken as released (a flash says if it isn't); one that
/// waits isn't.
pub fn offered(b: Board, list: Option<&List>, listed: Option<&[String]>) -> bool {
    // (or it has a test build of its own)
    if list.is_some_and(|l| l.test_build(b, Flavour::Standard).is_some()) {
        return true;
    }
    let built = list.is_none_or(|l| l.for_target(b.target(), Flavour::Standard).next().is_some());
    built && b.listed(listed)
}

const fn board(b: Board, id: &'static str, name: &'static str, looks: &'static [&'static str]) -> Leaf {
    Leaf { id, name, what: What::Board(b), model: b, looks, brand: b.brand() }
}

pub static YP3: Leaf = board(
    Board::Yp3,
    "yp3",
    "YP3",
    &[
        "plastic case with a grippy coating",
        "USB-C port",
        "a round click wheel and a centre key, and no other keys",
        "reset pinhole on the right edge",
        "speaker on the back",
    ],
);
pub static YP3_S: Leaf = board(
    Board::Yp3S,
    "yp3-s",
    "YP3-S",
    &[
        "plastic case: pink, red, blue, green, black or white",
        "USB-C port",
        "power slide switch on the bottom",
        "round pad marked M and VOL, with track and play symbols",
        "microSD slot on the right edge",
        "no reset pinhole",
    ],
);
pub static YP3_A: Leaf = board(
    Board::Yp3A,
    "yp3-a",
    "YP3-A",
    &[
        "aluminum case with plastic ends",
        "micro-USB port",
        "power slide switch on top",
        "pad ring marked MENU and VOL, with track symbols",
        "microSD slot on top",
        "no speaker grill on the back",
    ],
);
pub static YP3_T28M: Leaf = board(
    Board::Yp3T28m,
    "yp3-t28m",
    "YP3-T28M",
    &[
        "2.8\" touchscreen",
        "metal frame",
        "USB-C port",
        "power, Vol+ and Vol- on the right edge, with a reset pinhole",
        "microSD slot on the left edge",
    ],
);
pub static YP3_T24M: Leaf = board(
    Board::Yp3T24m,
    "yp3-t24m",
    "YP3-T24M",
    &[
        "2.4\" touchscreen: about 61 mm from corner to corner",
        "metal case",
        "power, Vol+ and Vol- keys",
        "sold as the Jolike M4",
    ],
);
pub static YP3_T24MS: Leaf = board(
    Board::Yp3T24ms,
    "yp3-t24ms",
    "YP3-T24MS",
    &[
        "2.4\" touchscreen, with a wide black border below it",
        "ON/OFF slide switch on the bottom edge",
        "Vol+, lock and Vol- on the right edge",
        "black aluminum frame and a glass back",
        "speaker holes on the back",
        "microSD slot on the left edge",
    ],
);
/// Not in the quiz: nothing to see tells it from a YP3-A, only its flash.
pub static MP230: Leaf = board(Board::Mp230, "yp3-mp230", "YP3-A3", &["a round click wheel and a centre key, and no other keys"]);
pub static YP3_V: Leaf = board(
    Board::Yp3V,
    "yp3-v",
    "YP3-V",
    &[
        "plastic case, white or black",
        "a round pad with a centre key on the front",
        "power and volume keys on the side",
        "calls itself MP3-01F",
    ],
);
pub static YP3_C: Leaf = board(
    Board::Yp3C,
    "yp3-c",
    "YP3-C",
    &[
        "a clip on the back",
        "three keys in a row under the screen",
        "Vol+, Vol- and M on the right edge",
        "USB-C port on the bottom, headphones on top",
        "microSD slot on the left edge",
    ],
);
pub static YP3_M800: Leaf = board(
    Board::Yp3M800,
    "yp3-m800",
    "YP3-M800",
    &[
        "a slot for a strap in a corner of the case",
        "flat touch keys on the glass",
        "no circle around the arrows",
        "USB-C port",
        "speaker holes on the back",
    ],
);
pub static TS17: Leaf = board(
    Board::Ts17,
    "ts17",
    "TS17",
    &[
        "plastic case, often in two colours",
        "USB-C port",
        "a ring of keys: M, Back and the track keys, with play in the centre",
        "volume up and down on the right edge",
        "on/off key on the bottom edge",
        "reset pinhole on the back",
    ],
);
pub static TS28: Leaf = board(
    Board::Ts28,
    "ts28",
    "TS28",
    &["touchscreen", "plastic case", "USB-C port", "5 keys on the edges, plus power", "a speaker"],
);
pub static YP4: Leaf = board(
    Board::Yp4,
    "yp4",
    "YP4",
    &[
        "hard plastic case: white, black or another colour",
        "USB-C port",
        "M and Back keys beside the round pad",
        "the centre of the pad is the power key",
        "microSD slot on the left edge",
        "reset pinhole on the right edge",
    ],
);
pub static M7: Leaf = board(
    Board::M7,
    "m7",
    "M7",
    &[
        "aluminum case",
        "USB-C port",
        "flat touch keys on the glass: menu, back, a round pad and play",
        "power, Vol+ and Vol- on the edge",
        "reset pinhole",
    ],
);
pub static D30: Leaf = board(
    Board::D30,
    "d30",
    "D30",
    &[
        "2\" touchscreen",
        "a camera on the back",
        "metal frame; it comes with a case",
        "USB-C port",
        "power on the left edge, Vol+ and Vol- on the right",
        "microSD slot on the left edge",
    ],
);
pub static P20: Leaf = board(
    Board::P20,
    "p20",
    "P20",
    &[
        "a small touchscreen with round corners",
        "a round key with a camera on it below the screen",
        "a camera on the back that folds up",
        "black case",
        "speaker holes on the back",
        "no brand on the player",
    ],
);
pub static S5: Leaf = Leaf {
    id: "s5",
    name: "S5",
    what: What::Rejected,
    model: Board::Yp3T28m,
    looks: &["touchscreen", "micro-USB port", "3 keys on the edge", "plastic case with a clip"],
    brand: Some("QNGEE S5"),
};
pub static US212D: Leaf = Leaf {
    id: "us212d",
    name: "US212D",
    what: What::Rejected,
    model: Board::M7,
    looks: &["aluminum case", "USB-C port", "flat touch keys on the glass", "2 keys on the side and an ON/OFF switch", "speaker on the back"],
    brand: Some("Skibiles"),
};
pub static YP3_A_LOOKALIKE: Leaf = Leaf {
    id: "yp3-a-lookalike",
    name: "YP3-A look-alike",
    what: What::Unknown,
    model: Board::Yp3A,
    looks: &[
        "aluminum case, just like the YP3-A",
        "mini-USB port, not micro-USB",
        "star-shaped speaker grill on the back",
        "power slide switch, and a pad ring marked MENU and VOL",
        "microSD slot on top",
    ],
    brand: Some("NVPONE"),
};

/// Every place the quiz can end, in lineup order.
pub static LEAVES: [&Leaf; 18] = [&YP3, &YP3_S, &YP3_A, &YP3_A_LOOKALIKE, &YP3_V, &YP3_C, &TS17, &YP4, &M7, &US212D, &YP3_T28M, &YP3_T24M, &YP3_T24MS, &YP3_M800, &TS28, &D30, &P20, &S5];

const fn yes_no(yes: Next, no: Next) -> [Answer; 2] {
    [Answer { label: "YES", hint: "", next: yes }, Answer { label: "NO", hint: "", next: no }]
}

const fn usb(c: Next, micro: Next, mini: Next) -> [Answer; 3] {
    [
        Answer { label: "USB-C", hint: "small and oval: fits either way up", next: c },
        Answer { label: "MICRO-USB", hint: "flat, with sloped sides: one way up", next: micro },
        Answer { label: "MINI-USB", hint: "thicker and older: one way up", next: mini },
    ]
}

const USB_ASK: &str = "Which USB port does it have?";
const USB_HINT: &str = "look at the end of the cable that goes in the player";

/// The tree: the first question is the start.
pub static QUESTIONS: [Question; 16] = [
    // 0
    Question { ask: "Does it have a touchscreen?", hint: "the screen reacts to a finger", part: Part::Screen, answers: &yes_no(Next::Ask(1), Next::Ask(4)) },
    // 1
    Question { ask: "Is there a camera on the back?", hint: "a small round lens; it may fold up", part: Part::Camera, answers: &yes_no(Next::Ask(14), Next::Ask(2)) },
    // 2
    Question { ask: USB_ASK, hint: USB_HINT, part: Part::Usb, answers: &usb(Next::Ask(3), Next::Is(&S5), Next::Unknown) },
    // 3
    Question {
        ask: "How many keys are on its edges?",
        hint: "count every key you can press on the sides, top and bottom, but not a slide switch",
        part: Part::Edge,
        answers: &[
            Answer { label: "3", hint: "all on the right edge", next: Next::Ask(13) },
            Answer { label: "6", hint: "5 on the sides, plus power", next: Next::Is(&TS28) },
        ],
    },
    // 4
    Question {
        ask: "Are the front keys flat touch keys that don't click?",
        hint: "printed on the glass: nothing moves when you press them",
        part: Part::Keys,
        answers: &yes_no(Next::Ask(5), Next::Ask(6)),
    },
    // 5
    Question {
        ask: "Is there an ON/OFF switch, rather than a power key?",
        hint: "a switch stays where you push it",
        part: Part::Slide,
        answers: &yes_no(Next::Is(&US212D), Next::Ask(15)),
    },
    // 6
    Question {
        ask: "Is there a power slide switch?",
        hint: "on the top or bottom edge, beside the ports",
        part: Part::Slide,
        answers: &yes_no(Next::Ask(7), Next::Ask(8)),
    },
    // 7
    Question { ask: USB_ASK, hint: USB_HINT, part: Part::Usb, answers: &usb(Next::Is(&YP3_S), Next::Is(&YP3_A), Next::Is(&YP3_A_LOOKALIKE)) },
    // 8
    Question { ask: "Are there volume keys on the side?", hint: "keys you press on an edge", part: Part::Edge, answers: &yes_no(Next::Ask(11), Next::Ask(9)) },
    // 9
    Question {
        ask: "Are there separate M and Back keys next to the round pad?",
        hint: "two keys of their own, above the pad",
        part: Part::Menu,
        answers: &yes_no(Next::Is(&YP4), Next::Is(&YP3)),
    },
    // 10: the TS17's on/off key is on its bottom edge, the YP3-V's beside
    // its volume keys
    Question {
        ask: "Is the power key on the side too, with the volume keys?",
        hint: "not on the bottom edge",
        part: Part::Edge,
        answers: &yes_no(Next::Is(&YP3_V), Next::Is(&TS17)),
    },
    // 11
    Question { ask: "Is there a clip on the back?", hint: "to wear it on a belt or a pocket", part: Part::Clip, answers: &yes_no(Next::Is(&YP3_C), Next::Ask(10)) },
    // 12: nothing on the player itself tells these two apart
    Question {
        ask: "How big is the screen?",
        hint: "measure the lit part, from corner to corner",
        part: Part::Screen,
        answers: &[
            Answer { label: "2.8\"", hint: "about 71 mm", next: Next::Is(&YP3_T28M) },
            Answer { label: "2.4\"", hint: "about 61 mm", next: Next::Is(&YP3_T24M) },
        ],
    },
    // 13
    Question {
        ask: "Is there an ON/OFF slide switch on the bottom edge?",
        hint: "between the headphone jack and the USB port: a switch stays where you push it",
        part: Part::Slide,
        answers: &yes_no(Next::Is(&YP3_T24MS), Next::Ask(12)),
    },
    // 14
    Question { ask: "Is there a round key below the screen?", hint: "it has a camera on it", part: Part::Keys, answers: &yes_no(Next::Is(&P20), Next::Is(&D30)) },
    // 15
    Question { ask: "Is there a slot for a strap in a corner of the case?", hint: "a long hole right through the metal", part: Part::Strap, answers: &yes_no(Next::Is(&YP3_M800), Next::Is(&M7)) },
];

/// A board's leaf: its name, brand and what to check it against.
pub fn leaf_of(b: Board) -> &'static Leaf {
    // (a model nobody can tell from another by looking has that one's)
    let b = b.twin().unwrap_or(b);
    LEAVES.iter().copied().chain([&MP230]).find(|l| l.what == What::Board(b)).expect("every board is a leaf")
}

/// The one line of a board's that tells it from the rest of its family.
pub fn mark(b: Board) -> &'static str {
    let looks = leaf_of(b).looks;
    let at = match b {
        Board::Yp3T24ms => looks.iter().position(|l| l.contains("switch")),
        Board::P20 => looks.iter().position(|l| l.contains("round key")),
        Board::Yp3S | Board::Yp3A | Board::Yp3V => looks.iter().position(|l| l.contains("power")),
        Board::Yp3 => looks.iter().position(|l| l.contains("reset")),
        _ => None,
    };
    looks[at.unwrap_or(0)]
}

/// Question `q` and its answer `a` (None: NOT SURE), in English, as a
/// triage's archive and issue keep them.
pub fn said(q: usize, a: Option<usize>) -> (String, String) {
    let q = &QUESTIONS[q];
    let a = match a.map(|a| &q.answers[a]) {
        Some(a) if a.hint.is_empty() => a.label.to_string(),
        Some(a) => format!("{} ({})", a.label, a.hint),
        None => "NOT SURE".into(),
    };
    (q.ask.to_string(), a)
}

/// The players still possible at question `q`, in lineup order.
pub fn reach(q: usize) -> Vec<&'static Leaf> {
    fn walk(q: usize, out: &mut Vec<&'static str>) {
        for a in QUESTIONS[q].answers {
            match a.next {
                Next::Ask(n) => walk(n, out),
                Next::Is(l) => out.push(l.id),
                Next::Unknown => {}
            }
        }
    }
    let mut ids = Vec::new();
    walk(q, &mut ids);
    LEAVES.iter().copied().filter(|l| ids.contains(&l.id)).collect()
}

/// Every string a user sees, to be translated: the questions, the
/// answers (but a number: "3" is "3" everywhere), the lines to check, and
/// the names of the players that aren't boards ("YP3-A look-alike").
pub fn strings() -> Vec<&'static str> {
    let mut v = Vec::new();
    for q in &QUESTIONS {
        v.extend([q.ask, q.hint]);
        for a in q.answers {
            v.extend([a.label, a.hint].into_iter().filter(|s| s.chars().any(char::is_alphabetic)));
        }
    }
    for l in LEAVES {
        if !matches!(l.what, What::Board(_)) {
            v.push(l.name);
        }
        v.extend(l.looks.iter().copied());
    }
    v.sort_unstable();
    v.dedup();
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Walks every path: each ends at a leaf (or the unknown path) within
    /// the tree's depth, so there are no loops.
    fn ends(q: usize, depth: usize, leaves: &mut HashSet<&'static str>, asked: &mut HashSet<usize>) {
        assert!(depth <= QUESTIONS.len(), "question {q} is in a loop");
        assert!(q < QUESTIONS.len(), "no question {q}");
        asked.insert(q);
        let qq = &QUESTIONS[q];
        assert!(qq.answers.len() >= 2, "{:?} needs a choice", qq.ask);
        for a in qq.answers {
            match a.next {
                Next::Ask(n) => ends(n, depth + 1, leaves, asked),
                Next::Is(l) => {
                    leaves.insert(l.id);
                }
                Next::Unknown => {}
            }
        }
    }

    #[test]
    fn every_path_ends_and_every_leaf_is_reached() {
        let (mut leaves, mut asked) = (HashSet::new(), HashSet::new());
        ends(0, 0, &mut leaves, &mut asked);
        assert_eq!(asked.len(), QUESTIONS.len(), "a question nothing leads to");
        let all: HashSet<&str> = LEAVES.iter().map(|l| l.id).collect();
        assert_eq!(all.len(), LEAVES.len(), "two leaves share an id");
        assert_eq!(leaves, all, "every leaf is reached, and only those");
        assert_eq!(reach(0).len(), LEAVES.len());
        assert_eq!(reach(7).iter().map(|l| l.id).collect::<Vec<_>>(), ["yp3-s", "yp3-a", "yp3-a-lookalike"]);
    }

    #[test]
    fn every_board_is_one_leaf() {
        assert_eq!((leaf_of(Board::Yp3A2).id, leaf_of(Board::Mp230).id), ("yp3-a", "yp3-mp230"));
        for b in Board::ALL.into_iter().filter(|b| b.twin().is_none() && *b != Board::Mp230) {
            let mine: Vec<&Leaf> = LEAVES.iter().copied().filter(|l| l.what == What::Board(b)).collect();
            assert_eq!(mine.len(), 1, "{b:?}");
            assert_eq!(leaf_of(b).what, What::Board(b));
            assert_eq!((mine[0].id, mine[0].name, mine[0].model), (b.id(), b.name(), b));
        }
        for l in LEAVES {
            assert!((4..=6).contains(&l.looks.len()), "{}: {} lines to check", l.id, l.looks.len());
        }
    }

    /// Releases, newest first: tag, prerelease, the targets it has
    /// packages for.
    fn rels(r: &[(&str, bool, &[&str])]) -> List {
        use crate::releases::{Asset, Release};
        let releases = r
            .iter()
            .enumerate()
            .map(|(i, &(tag, prerelease, targets))| Release {
                id: 100 - i as u64,
                tag: tag.into(),
                date: String::new(),
                prerelease,
                only: None,
                assets: targets
                    .iter()
                    .map(|t| Asset { name: format!("rockbox-{t}-{tag}.tar.xz"), url: String::new(), size: 1, sha256: None })
                    .collect(),
            })
            .collect();
        List { releases, stale: None }
    }

    fn ids(b: &[&str]) -> Vec<String> {
        b.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn waiting_models_follow_the_release() {
        let (before, with_v) = (ids(&["yp3", "yp3-s", "yp3-a"]), ids(&["yp3", "yp3-s", "yp3-a", "yp3-v"]));
        // a prerelease with the V, over the release without it
        let l = rels(&[("2f981db0aa-261219", true, &["yp3"]), ("b9143f3144-261217", false, &["yp3", "ts17"])]);
        assert_eq!(l.deciding("yp3").map(|(r, _)| r.tag.as_str()), Some("b9143f3144-261217"), "a prerelease doesn't decide");
        // the newest non-prerelease package lists the model: offered
        assert_eq!(YP3_V.verdict(|b| offered(b, Some(&l), Some(&with_v))), Verdict::Install(Board::Yp3V));
        // it doesn't, or it isn't read yet, or there's no list: hidden
        assert_eq!(YP3_V.verdict(|b| offered(b, Some(&l), Some(&before))), Verdict::Soon(Board::Yp3V));
        assert_eq!(YP3_V.verdict(|b| offered(b, Some(&l), None)), Verdict::Soon(Board::Yp3V));
        assert!(!offered(Board::Yp3V, None, None));
        // the others don't wait for it
        for b in [Board::Yp3, Board::Yp3S, Board::Yp3A, Board::Ts17] {
            assert!(offered(b, Some(&l), None) && offered(b, None, None), "{b:?}");
        }
        assert!(!offered(Board::Ts28, Some(&l), None), "no TS28 build");
        // the T28M's build is its own, not the YP3's
        let l = rels(&[("c0ffee0001-261220", false, &["yp3t28m"]), ("b9143f3144-261217", false, &["yp3"])]);
        assert_eq!(l.deciding("yp3").map(|(r, _)| r.tag.as_str()), Some("b9143f3144-261217"));
        let (r, a) = l.deciding("yp3t28m").unwrap();
        assert_eq!((r.tag.as_str(), a.name.as_str()), ("c0ffee0001-261220", "rockbox-yp3t28m-c0ffee0001-261220.tar.xz"));
        assert!(offered(Board::Yp3T28m, Some(&l), Some(&ids(&["yp3-t28m"]))));
        assert!(!offered(Board::Yp3T28m, Some(&l), Some(&with_v)));
        assert!(!offered(Board::Yp3T28m, Some(&rels(&[("b9143f3144-261217", false, &["yp3"])])), Some(&ids(&["yp3-t28m"]))));
    }

    #[test]
    fn verdicts_and_pages() {
        let l = rels(&[("b9143f3144-261217", false, &["yp3", "ts17"])]);
        let only_yp3 = |b| offered(b, Some(&l), Some(&ids(&["yp3", "yp3-s", "yp3-a"])));
        assert_eq!(YP3_S.verdict(only_yp3), Verdict::Install(Board::Yp3S), "the YP3-S takes the YP3's build");
        assert_eq!(YP3_A.verdict(only_yp3), Verdict::Install(Board::Yp3A));
        assert_eq!(YP3_T28M.verdict(only_yp3), Verdict::Soon(Board::Yp3T28m), "no build of its own yet");
        assert_eq!(D30.verdict(only_yp3), Verdict::Soon(Board::D30));
        assert_eq!(S5.verdict(|_| true), Verdict::Rejected);
        assert_eq!(YP3_A_LOOKALIKE.verdict(|_| true), Verdict::Unknown);
        assert_eq!(YP3_A.page(), "https://rockslop.jayd.ml/players/yp3-a/");
        assert_eq!(US212D.page(), "https://rockslop.jayd.ml/players/failed/us212d/");
        assert_eq!(YP3_A_LOOKALIKE.page(), "https://rockslop.jayd.ml/players/failed/yp3-a-lookalike/");
        assert_eq!(said(3, Some(0)), ("How many keys are on its edges?".into(), "3 (all on the right edge)".into()));
        assert_eq!(said(0, None).1, "NOT SURE");
    }
}
