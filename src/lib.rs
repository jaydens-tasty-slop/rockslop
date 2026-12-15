//! Device and package logic shared by the flasher's GUI and its CLI: no
//! graphics here.

/// This build: the commit's time (UTC) and short hash, `20261028_141519-1a2b3c4`
/// (build.rs).
pub const VERSION: &str = env!("ROCKSLOP_VERSION");

/// The project's website.
pub const WEBSITE: &str = "https://rockslop.jayd.ml";

/// Where bugs go: the Rockbox port's issues, for the flasher too.
pub const ISSUES: &str = "https://github.com/jaydens-tasty-slop/rockbox/issues";

/// A new issue on GitHub with its title and text filled in. A link only
/// carries so much: a longer `body` is cut at a line, with a note to paste
/// the rest (the caller puts it on the clipboard).
pub fn issue_url(title: &str, body: &str) -> String {
    issue_form_url(None, "body", title, body)
}

/// The same, for an issue form (`template`, a file in the repository's
/// .github/ISSUE_TEMPLATE): `body` goes in its `field`, by the field's id.
pub fn issue_form_url(template: Option<&str>, field: &str, title: &str, body: &str) -> String {
    const ROOM: usize = 6000;
    fn enc(s: &str) -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    }
    let mut text = String::new();
    for line in body.lines() {
        if enc(&text).len() + enc(line).len() > ROOM {
            text += "...\n\n(the whole report is on the clipboard: paste it here)\n";
            break;
        }
        text += line;
        text.push('\n');
    }
    let mut url = format!("{ISSUES}/new?");
    if let Some(t) = template {
        url += &format!("template={}&", enc(t));
    }
    url += &format!("{}={}", enc(field), enc(&text));
    if !title.is_empty() {
        url += &format!("&title={}", enc(title));
    }
    url
}

pub mod consent;
pub mod device;
pub mod log;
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
        // an issue form takes its text in a field of its own
        let u = super::issue_form_url(Some("new-player.yml"), "rockslop", "New player: SL6801", "a\n");
        assert!(u.ends_with("/issues/new?template=new-player.yml&rockslop=a%0A&title=New%20player%3A%20SL6801"), "{u}");
    }
}
