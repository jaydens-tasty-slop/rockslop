//! Is there a newer rockslop? GitHub's latest release of rockslop, asked
//! at most once a day: the answer is kept in the cache folder
//! (`update.json`), and a failed ask counts as one (offline, it isn't
//! asked again until tomorrow; the last answer stands).
//!
//! A build's version and a release's tag are the same thing, its commit's
//! time (UTC, to the second) and hash (`20261122_011647-8715cfc`,
//! build.rs): the later time is the newer build, two in a day too. A
//! build without one (`dev`) never asks.

use crate::releases::{agent, cache_dir};
use std::time::{SystemTime, UNIX_EPOCH};

pub const REPO: &str = "jaydens-tasty-slop/rockslop";
/// How long an answer is kept.
const EVERY: u64 = 24 * 3600;

/// A newer build: its tag, and the release's page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Newer {
    pub tag: String,
    pub url: String,
}

/// The time part of a version or tag: `20261122_011647`.
fn stamp(v: &str) -> Option<&str> {
    let s = v.get(..15)?;
    let ok = s.bytes().enumerate().all(|(i, b)| if i == 8 { b == b'_' } else { b.is_ascii_digit() });
    ok.then_some(s)
}

/// `tag` is a later build than `ours`.
pub fn newer(tag: &str, ours: &str) -> bool {
    matches!((stamp(tag), stamp(ours)), (Some(t), Some(o)) if t > o)
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// A newer rockslop than this one, if there is one: from the answer kept
/// in the cache while it's less than a day old, else from GitHub.
pub fn check() -> Option<Newer> {
    stamp(crate::VERSION)?;
    let path = cache_dir().join("update.json");
    let kept: Option<serde_json::Value> = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok());
    let answer = |v: &serde_json::Value| Some((v["tag"].as_str()?.to_string(), v["url"].as_str()?.to_string()));
    let fresh = kept.as_ref().and_then(|v| v["checked"].as_u64()).is_some_and(|t| t <= now() && now() - t < EVERY);
    let latest = if fresh {
        kept.as_ref().and_then(answer)
    } else {
        let latest = latest().or_else(|| kept.as_ref().and_then(answer));
        let (tag, url) = latest.clone().unwrap_or_default();
        let _ = std::fs::create_dir_all(cache_dir());
        let _ = std::fs::write(&path, serde_json::json!({ "checked": now(), "tag": tag, "url": url }).to_string());
        latest
    };
    let (tag, url) = latest?;
    newer(&tag, crate::VERSION).then_some(Newer { tag, url })
}

/// GitHub's latest release of rockslop (not a draft or a prerelease):
/// its tag and page.
fn latest() -> Option<(String, String)> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let mut res = agent(true).get(&url).header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28").call().ok()?;
    if res.status().as_u16() != 200 {
        return None;
    }
    let body = res.body_mut().with_config().limit(1 << 20).read_to_string().ok()?;
    let v: serde_json::Value = serde_json::from_str(&body).ok()?;
    let tag = v["tag_name"].as_str().filter(|t| stamp(t).is_some())?;
    let page = v["html_url"].as_str().filter(|u| u.starts_with(&format!("https://github.com/{REPO}/releases/")))?;
    Some((tag.to_string(), page.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn later_builds_are_newer() {
        assert!(newer("20261216_090000-abcdef1", "20261215_054232-d30393f"));
        assert!(newer("20261215_140216-2da7274", "20261215_054232-d30393f"), "later the same day");
        assert!(!newer("20261215_054232-d30393f", "20261215_054232-d30393f"), "the same build");
        assert!(!newer("20261122_011647-8715cfc", "20261215_054232-d30393f"), "an older one");
        assert!(!newer("20261216_090000-abcdef1", "dev"), "a build without a time never asks");
        assert!(!newer("v1.0", "20261215_054232-d30393f"), "a tag of another shape");
    }
}
