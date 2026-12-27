//! Device and package logic shared by the flasher's GUI and its CLI: no
//! graphics here.

/// This build: the commit's time (UTC) and short hash, `20261028_141519-1a2b3c4`
/// (build.rs).
pub const VERSION: &str = env!("ROCKSLOP_VERSION");

/// The project's website.
pub const WEBSITE: &str = "https://rockslop.jayd.ml";

/// Where bugs go: the Rockbox port's issues, for the flasher too.
pub const ISSUES: &str = "https://github.com/jaydens-tasty-slop/rockbox/issues";

/// Room in a link for an issue's text, encoded.
const ROOM: usize = 6000;

/// What a cut issue text says about the rest.
const REST: &str = "(the whole report is on the clipboard: paste it here)";

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A new issue on GitHub with its title and text filled in. A link only
/// carries so much: a longer `body` (a bug report: its facts, a blank
/// line, the log's label, then the log) keeps its first paragraph and that
/// label, and as many of its last lines as fit, where the failure is; a
/// note between says to paste the rest (the caller puts it on the
/// clipboard).
pub fn issue_url(title: &str, body: &str) -> String {
    link(None, "body", title, &ends(body))
}

/// The same, for an issue form (`template`, a file in the repository's
/// .github/ISSUE_TEMPLATE): `body` goes in its `field`, by the field's id.
/// Its facts come first, so a longer one is cut at a line from the end.
pub fn issue_form_url(template: Option<&str>, field: &str, title: &str, body: &str) -> String {
    link(template, field, title, &start(body))
}

fn link(template: Option<&str>, field: &str, title: &str, text: &str) -> String {
    let mut url = format!("{ISSUES}/new?");
    if let Some(t) = template {
        url += &format!("template={}&", enc(t));
    }
    url += &format!("{}={}", enc(field), enc(text));
    if !title.is_empty() {
        url += &format!("&title={}", enc(title));
    }
    url
}

/// `body` from its start, as far as fits.
fn start(body: &str) -> String {
    let mut text = String::new();
    for line in body.lines() {
        if enc(&text).len() + enc(line).len() > ROOM {
            text += &format!("...\n\n{REST}\n");
            break;
        }
        text += line;
        text.push('\n');
    }
    text
}

/// `body`'s first paragraph and the line after it, then as many of its
/// last lines as fit.
fn ends(body: &str) -> String {
    if enc(body).len() <= ROOM {
        return body.to_string();
    }
    let lines: Vec<&str> = body.lines().collect();
    let n = lines.iter().position(|l| l.is_empty()).map_or(0, |i| (i + 2).min(lines.len()));
    let head: String = lines[..n].iter().map(|l| format!("{l}\n")).collect();
    let gap = format!("...\n{REST}\n...\n");
    let mut used = enc(&head).len() + enc(&gap).len();
    if used > ROOM {
        return start(body);
    }
    let mut tail = Vec::new();
    for l in lines[n..].iter().rev() {
        used += enc(l).len() + 3;
        if used > ROOM {
            break;
        }
        tail.push(*l);
    }
    tail.reverse();
    format!("{head}{gap}{}\n", tail.join("\n"))
}

pub mod consent;
pub mod device;
pub mod langslot;
pub mod log;
pub mod newstock;
pub mod pkg;
pub mod quiz;
pub mod releases;
pub mod triage;
pub mod update;

#[cfg(test)]
mod tests {
    #[test]
    fn issue_links_fit() {
        let u = super::issue_url("YP3: E503 a & b", "line one\nzwei: ü\n");
        assert!(u.starts_with("https://github.com/jaydens-tasty-slop/rockbox/issues/new?body=line%20one%0Azwei%3A%20%C3%BC%0A&title=YP3%3A%20E503%20a%20%26%20b"));
        // a long log is cut at a line, with a note, and the link stays short
        let long: String = (0..2000).map(|i| format!("log line {i}\n")).collect();
        let u = super::issue_url("", &long);
        assert!(u.len() < 7000 && u.contains("clipboard") && !u.contains("title="));
        // a bug report keeps its facts and the log's end, where the failure is
        let report = format!("rockslop x\nerror: E523: card sync\n\nlog (p):\n{long}FAIL  E523\n");
        let u = super::issue_url("", &report);
        assert!(u.len() < 7000, "{}", u.len());
        assert!(u.contains("body=rockslop%20x%0Aerror%3A%20E523%3A%20card%20sync%0A%0Alog%20%28p%29%3A%0A...%0A%28the%20whole"));
        assert!(u.ends_with("log%20line%201999%0AFAIL%20%20E523%0A"));
        assert!(!u.contains("log%20line%200%0A"));
        // an issue form's facts come first: cut from the end
        let u = super::issue_form_url(None, "f", "", &report);
        assert!(u.contains("log%20line%200%0A") && !u.contains("FAIL"));
        // an issue form takes its text in a field of its own
        let u = super::issue_form_url(Some("new-player.yml"), "rockslop", "New player: SL6801", "a\n");
        assert!(u.ends_with("/issues/new?template=new-player.yml&rockslop=a%0A&title=New%20player%3A%20SL6801"), "{u}");
    }
}
