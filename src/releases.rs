//! Rockbox releases on GitHub, one per push to the port's master:
//!
//! ```text
//! tag    d0ca50f732-261121             the version Rockbox's boot screen shows
//! asset  rockbox-yp3-d0ca50f732-261121.tar.xz   a package (pkg.rs), per player
//! ```
//!
//! The list comes from the REST API with no token: 60 calls an hour per
//! address (an unchanged list, ETag and 304, saves the transfer, not the
//! call). rockslop asks once a run, and again after ten minutes at most.
//! Packages download into the cache and stay there, a few per player, so a
//! second flash (or one offline) doesn't fetch again.
//!
//! Editing a release on GitHub steers rockslop: a pre-release is listed
//! but never picked by itself, and one whose title or notes say
//! `rockslop: hide` isn't listed at all (a bad build, say). A model with a
//! new port (device::board's `waits`) is offered once the newest release
//! that isn't a pre-release names it: its package's MANIFEST, read from
//! the start of the download.
//!
//! ```text
//! <cache>/rockslop/releases.json        the last list, its ETag beside it
//! <cache>/rockslop/firmware/<release id>/rockbox-yp3-....tar.xz
//! <cache>/rockslop/models/rockbox-yp3-....tar.xz.<size>  its boards= line
//! ```

use crate::err;
use crate::pkg::{hex, unhex32};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Where the firmware is released.
pub const REPO: &str = "jaydens-tasty-slop/rockbox";

/// Downloaded packages kept per player.
const KEEP: usize = 3;

/// The releases list's URL. `ROCKSLOP_RELEASES` overrides it (a fork, a
/// test server; plain http is allowed then).
fn list_url() -> (String, bool) {
    match std::env::var("ROCKSLOP_RELEASES") {
        Ok(u) if !u.is_empty() => (u, false),
        _ => (format!("https://api.github.com/repos/{REPO}/releases?per_page=100"), true),
    }
}

/// The page a person can look at.
pub fn page() -> String {
    format!("https://github.com/{REPO}/releases")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// GitHub's digest of the file, where it gives one
    pub sha256: Option<[u8; 32]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub id: u64,
    /// the version
    pub tag: String,
    /// YYYY-MM-DD
    pub date: String,
    pub prerelease: bool,
    pub assets: Vec<Asset>,
}

/// Which of a target's builds: a touch player's two are ours (gestures,
/// themes) or Rockbox's own; the YP3 family's are the ordinary one
/// (`Enhanced`, unnamed in its assets) and the accessible one, that speaks.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Flavour {
    #[default]
    Enhanced,
    Vanilla,
    Accessible,
}

impl Flavour {
    /// a touch player's two
    pub const TOUCH: [Flavour; 2] = [Flavour::Enhanced, Flavour::Vanilla];

    /// As asset names and MANIFESTs (`flavour=`) spell it.
    pub fn id(self) -> &'static str {
        match self {
            Flavour::Enhanced => "enhanced",
            Flavour::Vanilla => "vanilla",
            Flavour::Accessible => "accessible",
        }
    }

    pub fn from_id(s: &str) -> Option<Flavour> {
        [Flavour::Enhanced, Flavour::Vanilla, Flavour::Accessible].into_iter().find(|f| f.id() == s)
    }
}

impl Release {
    /// Its package for `target` (`yp3`, `ts17`): of a touch player's two
    /// builds the `flavour` one, else its only one. The accessible build is
    /// never swapped for the ordinary one, which would leave a blind user
    /// with a silent player.
    pub fn asset(&self, target: &str, flavour: Flavour) -> Option<&Asset> {
        let mut plain = None;
        for a in &self.assets {
            match package_for(&a.name, target) {
                Some(Some(f)) if f == flavour => return Some(a),
                Some(None) if flavour != Flavour::Accessible => plain = plain.or(Some(a)),
                _ => {}
            }
        }
        plain
    }

    /// Whether it has `target`'s two builds to choose from.
    pub fn flavours(&self, target: &str) -> bool {
        Flavour::TOUCH.iter().all(|&f| self.assets.iter().any(|a| package_for(&a.name, target) == Some(Some(f))))
    }
}

/// `rockbox-<target>-<version>.tar.xz`, or a touch player's
/// `rockbox-<target>-enhanced-<version>.tar.xz` (or `-vanilla-`): the target
/// exactly (a variant would be `rockbox-yp3dev-...`), and not the `.sha256`
/// beside it. Its flavour, if it is one of `target`'s packages. The YP3
/// family's accessible build is `rockbox-yp3access-<version>.tar.xz`, which
/// a rockslop from before it doesn't take for the ordinary one.
pub fn package_for(name: &str, target: &str) -> Option<Option<Flavour>> {
    if target == "yp3" && name.starts_with("rockbox-yp3access-") && name.ends_with(".tar.xz") {
        return Some(Some(Flavour::Accessible));
    }
    let rest = name.strip_prefix("rockbox-")?.strip_prefix(target)?.strip_prefix('-')?;
    if !name.ends_with(".tar.xz") {
        return None;
    }
    Some(Flavour::TOUCH.into_iter().find(|f| rest.strip_prefix(f.id()).is_some_and(|r| r.starts_with('-'))))
}

pub fn is_for(name: &str, target: &str) -> bool {
    package_for(name, target).is_some()
}

fn flavour_file(target: &str) -> PathBuf {
    crate::device::backup::data_dir().join(format!("flavour-{target}"))
}

/// The build last picked for `target` on this computer (enhanced unless
/// the user said otherwise).
pub fn chosen_flavour(target: &str) -> Flavour {
    std::fs::read_to_string(flavour_file(target)).ok().and_then(|s| Flavour::from_id(s.trim())).unwrap_or_default()
}

/// Remember the pick (best effort).
pub fn choose_flavour(target: &str, f: Flavour) {
    let p = flavour_file(target);
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(p, format!("{}\n", f.id()));
}

#[derive(Clone, Debug, Default)]
pub struct List {
    /// newest first (`parse` sorts them)
    pub releases: Vec<Release>,
    /// GitHub couldn't be asked: this is the list saved last time, and why
    pub stale: Option<String>,
}

impl List {
    /// The releases with a package for `target` (the `flavour` build, of
    /// two), newest first.
    pub fn for_target(&self, target: &str, flavour: Flavour) -> impl Iterator<Item = (&Release, &Asset)> {
        let target = target.to_string();
        self.releases.iter().filter_map(move |r| Some((r, r.asset(&target, flavour)?)))
    }

    /// Whether any release has an accessible build for `target`.
    pub fn accessible(&self, target: &str) -> bool {
        self.for_target(target, Flavour::Accessible).next().is_some()
    }

    /// The one to flash unless told otherwise: the newest that isn't a
    /// prerelease.
    pub fn latest(&self, target: &str, flavour: Flavour) -> Option<(&Release, &Asset)> {
        self.for_target(target, flavour).find(|(r, _)| !r.prerelease)
    }

    /// The release whose package says which models `target`'s waiting
    /// ones are offered on (device::board's `waits`): the newest that isn't
    /// a prerelease, either build.
    pub fn deciding(&self, target: &str) -> Option<(&Release, &Asset)> {
        self.releases.iter().filter(|r| !r.prerelease).find_map(|r| Some((r, Flavour::TOUCH.iter().find_map(|&f| r.asset(target, f))?)))
    }

    /// The release tagged `tag`, with its package for `target`.
    pub fn find(&self, target: &str, tag: &str, flavour: Flavour) -> Option<(&Release, &Asset)> {
        self.for_target(target, flavour).find(|(r, _)| r.tag == tag)
    }
}

/// rockslop's folder in the user's cache directory.
pub fn cache_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Caches"))
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("rockslop")
}

pub(crate) fn agent(https_only: bool) -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(format!("rockslop/{}", crate::VERSION))
        .https_only(https_only)
        .http_status_as_error(false)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        // a stalled download gives up; a slow one doesn't
        .timeout_per_read(Some(Duration::from_secs(60)))
        .build()
        .into()
}

fn unreachable(e: ureq::Error) -> String {
    err!(E601, "can't reach GitHub: {e}")
}

fn odd_name(a: &Asset) -> String {
    err!(E604, "GitHub gave the package an odd name: {}", a.name)
}

fn nonsense(what: &str) -> String {
    err!(E603, "GitHub's list of releases makes no sense: {}", what)
}

/// What GitHub said, when it isn't the answer: its status and message.
fn refused(status: u16, body: &str) -> String {
    let m = serde_json::from_str::<serde_json::Value>(body).ok().and_then(|v| v["message"].as_str().map(str::to_string));
    err!(E602, "GitHub answered {}", m.map_or(status.to_string(), |m| format!("{status} ({m})")))
}

/// The list of releases: from GitHub, or the one saved last time when
/// GitHub can't be reached (with why, in `stale`).
pub fn list() -> Result<List, String> {
    let dir = cache_dir();
    let (saved, tag) = (dir.join("releases.json"), dir.join("releases.etag"));
    let old = std::fs::read_to_string(&saved).ok();
    let fresh = (|| {
        let (url, https) = list_url();
        let mut req = agent(https).get(&url).header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28");
        if let (Some(_), Ok(etag)) = (&old, std::fs::read_to_string(&tag)) {
            req = req.header("If-None-Match", etag.trim());
        }
        let mut res = req.call().map_err(unreachable)?;
        let status = res.status().as_u16();
        if status == 304 {
            return Ok(None);
        }
        let etag = res.headers().get("etag").and_then(|v| v.to_str().ok()).map(str::to_string);
        let mut next = res.headers().get("link").and_then(|v| v.to_str().ok()).and_then(next_page);
        let mut body = res.body_mut().with_config().limit(16 << 20).read_to_string().map_err(unreachable)?;
        if status != 200 {
            return Err(refused(status, &body));
        }
        // every firmware feature gets its own release: a player whose last
        // build is older than the newest 100 is on a later page. The ETag is
        // page 1's; the pages after it change only when it does.
        let mut pages = 1;
        while let Some(url) = next.take().filter(|u| pages < PAGES && (!https || u.starts_with("https://"))) {
            let mut res = agent(https).get(&url).header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28").call().map_err(unreachable)?;
            let status = res.status().as_u16();
            next = res.headers().get("link").and_then(|v| v.to_str().ok()).and_then(next_page);
            let more = res.body_mut().with_config().limit(16 << 20).read_to_string().map_err(unreachable)?;
            if status != 200 {
                return Err(refused(status, &more));
            }
            body = join_pages(&body, &more)?;
            pages += 1;
        }
        let list = parse(&body)?;
        // saved only once it reads: a broken answer doesn't replace a good one
        if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&saved, &body).is_ok() {
            match etag {
                Some(e) => drop(std::fs::write(&tag, e)),
                None => drop(std::fs::remove_file(&tag)),
            }
        }
        Ok(Some(list))
    })();
    match (fresh, old) {
        (Ok(Some(releases)), _) => Ok(List { releases, stale: None }),
        (Ok(None), Some(old)) => Ok(List { releases: parse(&old)?, stale: None }),
        (Ok(None), None) => Err(nonsense("304 with nothing saved")),
        (Err(e), Some(old)) => match parse(&old) {
            Ok(releases) => Ok(List { releases, stale: Some(e) }),
            Err(_) => Err(e),
        },
        (Err(e), None) => Err(e),
    }
}

/// Pages of releases read at most (100 each).
const PAGES: usize = 5;

/// The next page's URL from a `Link` header (`<url>; rel="next", ...`).
fn next_page(link: &str) -> Option<String> {
    link.split(',').find(|l| l.split(';').skip(1).any(|p| p.trim() == "rel=\"next\"")).and_then(|l| {
        Some(l.trim().strip_prefix('<')?.split('>').next()?.to_string())
    })
}

/// Two pages of releases as one list.
fn join_pages(a: &str, b: &str) -> Result<String, String> {
    let (Ok(serde_json::Value::Array(mut a)), Ok(serde_json::Value::Array(b))) = (serde_json::from_str(a), serde_json::from_str(b)) else {
        return Err(nonsense("not a list"));
    };
    a.extend(b);
    Ok(serde_json::Value::Array(a).to_string())
}

/// GitHub's JSON list of releases, the newest published first. Drafts
/// (never there without a token) and assets still uploading are left out.
/// GitHub's own order isn't by date: on 2026-12-17 it listed b9143f3144
/// before 5306a79df3, published 12 hours later.
pub fn parse(body: &str) -> Result<Vec<Release>, String> {
    let bad = nonsense;
    let v: serde_json::Value = serde_json::from_str(body).map_err(|e| bad(&e.to_string()))?;
    let mut out = Vec::new();
    for r in v.as_array().ok_or_else(|| bad("not a list"))? {
        if r["draft"].as_bool() == Some(true) || hidden(r) {
            continue;
        }
        let (Some(id), Some(tag)) = (r["id"].as_u64(), r["tag_name"].as_str()) else { continue };
        // ISO 8601 in UTC, so the text sorts as the time does
        let when = r["published_at"].as_str().or(r["created_at"].as_str()).unwrap_or("").to_string();
        let date = when.get(..10).unwrap_or("").to_string();
        let assets = r["assets"]
            .as_array()
            .map(|l| {
                l.iter()
                    .filter(|a| a["state"].as_str().is_none_or(|s| s == "uploaded"))
                    .filter_map(|a| {
                        Some(Asset {
                            name: a["name"].as_str()?.to_string(),
                            url: a["browser_download_url"].as_str()?.to_string(),
                            size: a["size"].as_u64()?,
                            sha256: a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).and_then(unhex32),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.push((when, Release { id, tag: tag.to_string(), date, prerelease: r["prerelease"].as_bool() == Some(true), assets }));
    }
    // stable: releases published at the same moment keep GitHub's order
    out.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(out.into_iter().map(|(_, r)| r).collect())
}

/// Hidden from rockslop on GitHub: `rockslop: hide` in the release's title
/// or notes (any case, any spacing).
fn hidden(r: &serde_json::Value) -> bool {
    [&r["name"], &r["body"]].iter().filter_map(|v| v.as_str()).any(|s| {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
        s.contains("rockslop:hide")
    })
}

/// A file name GitHub gave that is safe to use as one here.
fn safe_name(n: &str) -> bool {
    !n.is_empty() && !n.starts_with('.') && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c))
}

/// Where release `rel`'s `a` is kept once downloaded.
fn path_of(rel: &Release, a: &Asset) -> Option<PathBuf> {
    safe_name(&a.name).then(|| cache_dir().join("firmware").join(rel.id.to_string()).join(&a.name))
}

/// The downloaded copy, if there is one (by its size: `fetch` checks it
/// properly).
pub fn cached(rel: &Release, a: &Asset) -> Option<PathBuf> {
    path_of(rel, a).filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() == a.size))
}

/// The models release `rel`'s package `a` is for (its MANIFEST's
/// `boards=`): from the download if there is one, else from the start of
/// the file on GitHub (MANIFEST comes first: the transfer stops a few KiB
/// in). Noted in the cache, as a package doesn't change (a note by its
/// name and size: one put up again is read again).
pub fn boards(rel: &Release, a: &Asset) -> Result<Vec<String>, String> {
    let dir = cache_dir().join("models");
    let note = dir.join(format!("{}.{}", a.name, a.size));
    if !safe_name(&a.name) {
        return Err(odd_name(a));
    }
    if let Ok(s) = std::fs::read_to_string(&note) {
        let b = crate::pkg::boards_of(Some(s.trim()), "");
        if !b.is_empty() {
            return Ok(b);
        }
    }
    let boards = match cached(rel, a) {
        Some(p) => crate::pkg::boards_at_head(std::fs::File::open(&p).map_err(crate::pkg::open_err)?)?,
        None => {
            let mut res = agent(list_url().1).get(&a.url).call().map_err(unreachable)?;
            let status = res.status().as_u16();
            if status != 200 {
                let body = res.body_mut().read_to_string().unwrap_or_default();
                return Err(refused(status, &body));
            }
            // a package that isn't one doesn't download whole either
            crate::pkg::boards_at_head(res.into_body().into_reader().take(8 << 20))?
        }
    };
    // written whole, or not at all: another rockslop may be reading it
    let part = dir.join(format!("{}.{}.part", a.name, std::process::id()));
    let saved = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&part, boards.join(","))).and_then(|_| std::fs::rename(&part, &note));
    if saved.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    Ok(boards)
}

fn file_sha256(p: &Path) -> std::io::Result<[u8; 32]> {
    let mut f = std::fs::File::open(p)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(h.finalize().into());
        }
        h.update(&buf[..n]);
    }
}

/// The message of a download stopped by `cancel`.
pub const CANCELLED: &str = "cancelled";

/// Release `rel`'s package `a`, downloaded into the cache unless it is
/// there already: its path. `progress(bytes, of)` as it comes; `cancel`
/// stops it (the error is then `CANCELLED`).
pub fn fetch(rel: &Release, a: &Asset, cancel: &AtomicBool, mut progress: impl FnMut(u64, u64)) -> Result<PathBuf, String> {
    let path = path_of(rel, a).ok_or_else(|| odd_name(a))?;
    let save = |e: std::io::Error| err!(E605, "can't save the download: {e}");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() == a.size) {
        match a.sha256 {
            Some(want) if file_sha256(&path).map_err(save)? != want => drop(std::fs::remove_file(&path)),
            _ => {
                progress(a.size, a.size);
                return Ok(path);
            }
        }
    }
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(save)?;
    // one per process, so two rockslops don't write the same file
    let part = dir.join(format!("{}.{}.part", a.name, std::process::id()));
    let r = (|| {
        let mut res = agent(list_url().1).get(&a.url).call().map_err(unreachable)?;
        let status = res.status().as_u16();
        if status != 200 {
            let body = res.body_mut().read_to_string().unwrap_or_default();
            return Err(refused(status, &body));
        }
        let mut body = res.into_body().into_reader();
        let mut f = std::fs::File::create(&part).map_err(save)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 1 << 16];
        let mut got = 0u64;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.to_string());
            }
            let n = body.read(&mut buf).map_err(|e| err!(E606, "the download stopped: {e}"))?;
            if n == 0 {
                break;
            }
            got += n as u64;
            if got > a.size {
                break;
            }
            h.update(&buf[..n]);
            f.write_all(&buf[..n]).map_err(save)?;
            progress(got, a.size);
        }
        if got != a.size {
            return Err(err!(E607, "the download is the wrong size: {} bytes, not {}", got, a.size));
        }
        let sum: [u8; 32] = h.finalize().into();
        if a.sha256.is_some_and(|want| want != sum) {
            return Err(err!(E608, "the download doesn't match GitHub's checksum: sha256 {}", hex(&sum)));
        }
        f.sync_all().map_err(save)?;
        drop(f);
        std::fs::rename(&part, &path).map_err(save)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r?;
    prune(&path);
    Ok(path)
}

/// Keep the newest few packages per player: the one just downloaded, and
/// the most recently fetched others for the same player.
fn prune(keep: &Path) {
    let Some(name) = keep.file_name().and_then(|n| n.to_str()) else { return };
    let Some(target) = name.strip_prefix("rockbox-").and_then(|r| r.split('-').next()) else { return };
    let root = cache_dir().join("firmware");
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|d| std::fs::read_dir(d.path()).into_iter().flatten().flatten())
        .filter(|f| f.file_name().to_str().is_some_and(|n| is_for(n, target)))
        .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p) in found.into_iter().filter(|(_, p)| p != keep).skip(KEEP - 1) {
        crate::log::line("FETCH", &format!("dropping an old download: {}", p.display()));
        let _ = std::fs::remove_file(&p);
        if let Some(d) = p.parent() {
            let _ = std::fs::remove_dir(d); // only if that left it empty
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(is_for("rockbox-yp3-d0ca50f732-261121.tar.xz", "yp3"));
        assert!(!is_for("rockbox-yp3-d0ca50f732-261121.tar.xz.sha256", "yp3"));
        assert!(!is_for("rockbox-yp3dev-d0ca50f732-261121.tar.xz", "yp3"));
        assert!(!is_for("rockbox-yp3-d0ca50f732-261121.tar.xz", "ts17"));
        assert!(!is_for("yp3-assets-1.tar.xz", "yp3"));
        // a touch player's two builds
        assert_eq!(package_for("rockbox-ts28-enhanced-d0ca50f732-261121.tar.xz", "ts28"), Some(Some(Flavour::Enhanced)));
        assert_eq!(package_for("rockbox-ts28-vanilla-d0ca50f732-261121.tar.xz", "ts28"), Some(Some(Flavour::Vanilla)));
        assert_eq!(package_for("rockbox-ts28-d0ca50f732-261121.tar.xz", "ts28"), Some(None));
        assert_eq!(package_for("rockbox-ts28-vanillax-1.tar.xz", "ts28"), Some(None), "a tag, not a flavour");
        assert!(safe_name("rockbox-yp3-d0ca50f732-261121.tar.xz"));
        assert!(!safe_name("../x.tar.xz") && !safe_name("a/b.tar.xz") && !safe_name(".hidden") && !safe_name("a\\b"));
    }

    #[test]
    fn parses_github() {
        let body = r#"[
          {"id": 3, "tag_name": "d0ca50f732-261121", "name": "Rockbox for the YP3 d0ca50f732-261121",
           "draft": false, "prerelease": false, "published_at": "2026-11-21T20:00:00Z",
           "assets": [
             {"name": "rockbox-yp3-d0ca50f732-261121.tar.xz", "state": "uploaded", "size": 34000000,
              "browser_download_url": "https://github.com/x/y/releases/download/t/rockbox-yp3-d0ca50f732-261121.tar.xz",
              "digest": "sha256:47fe9ad6074d83b8d2a0619bdfb66a021bd94ba4e86abdfaeda574952ed038af"},
             {"name": "rockbox-yp3-d0ca50f732-261121.tar.xz.sha256", "state": "uploaded", "size": 100,
              "browser_download_url": "https://github.com/x/y/releases/download/t/s", "digest": null}]},
          {"id": 2, "tag_name": "yp3-assets-1", "name": "", "draft": false, "prerelease": true,
           "published_at": "2026-11-20T10:00:00Z",
           "assets": [{"name": "yp3-assets-1.tar.xz", "state": "uploaded", "size": 5, "browser_download_url": "https://x"}]},
          {"id": 1, "tag_name": "1111111111-261119", "draft": false, "prerelease": false, "published_at": null,
           "created_at": "2026-11-19T10:00:00Z",
           "assets": [{"name": "rockbox-yp3-1111111111-261119.tar.xz", "state": "starter", "size": 5, "browser_download_url": "https://x"}]},
          {"id": 5, "tag_name": "5555555555-261122", "name": "Rockbox (broken)", "body": "Boots to a black screen.\r\n\r\nRockslop:  Hide",
           "draft": false, "prerelease": false, "published_at": "2026-11-22T10:00:00Z",
           "assets": [{"name": "rockbox-yp3-5555555555-261122.tar.xz", "state": "uploaded", "size": 5, "browser_download_url": "https://x"}]},
          {"id": 4, "tag_name": "4444444444-261122", "name": "rockslop:hide", "body": null,
           "draft": false, "prerelease": false, "published_at": "2026-11-22T09:00:00Z",
           "assets": [{"name": "rockbox-yp3-4444444444-261122.tar.xz", "state": "uploaded", "size": 5, "browser_download_url": "https://x"}]}
        ]"#;
        let l = List { releases: parse(body).unwrap(), stale: None };
        assert_eq!(l.releases.len(), 3);
        let (r, a) = l.latest("yp3", Flavour::Enhanced).unwrap();
        assert_eq!((r.tag.as_str(), r.date.as_str(), a.size), ("d0ca50f732-261121", "2026-11-21", 34000000));
        assert_eq!(a.sha256.map(|s| hex(&s)).as_deref(), Some("47fe9ad6074d83b8d2a0619bdfb66a021bd94ba4e86abdfaeda574952ed038af"));
        // the build inputs aren't firmware; an asset still uploading isn't there
        assert_eq!(l.for_target("yp3", Flavour::Vanilla).count(), 1);
        assert_eq!(l.releases[2].date, "2026-11-19");
        assert!(l.latest("ts17", Flavour::Enhanced).is_none());
        // hidden on GitHub, in the notes or the title: not there
        assert!(l.find("yp3", "5555555555-261122", Flavour::Enhanced).is_none() && l.find("yp3", "4444444444-261122", Flavour::Enhanced).is_none());
        assert!(parse("{\"message\": \"Not Found\"}").is_err());
    }

    /// GitHub's list isn't newest first: the newest published release is
    /// the latest, wherever it comes in the list.
    #[test]
    fn newest_published_first() {
        let rel = |id: u64, tag: &str, pre: bool, at: &str| {
            format!(
                r#"{{"id": {id}, "tag_name": "{tag}", "draft": false, "prerelease": {pre}, "published_at": "{at}",
                "assets": [{{"name": "rockbox-yp3-{tag}.tar.xz", "state": "uploaded", "size": 5, "browser_download_url": "https://x"}}]}}"#
            )
        };
        let body = format!(
            "[{}, {}, {}, {}]",
            rel(1, "b9143f3144-261217", false, "2026-12-17T06:04:43Z"),
            rel(2, "5306a79df3-261217", false, "2026-12-17T17:48:27Z"),
            rel(3, "20d91b34e2-261217", true, "2026-12-17T21:54:11Z"),
            rel(4, "c5c08b7998-261216", false, "2026-12-16T19:00:00Z"),
        );
        let l = List { releases: parse(&body).unwrap(), stale: None };
        let tags: Vec<&str> = l.releases.iter().map(|r| r.tag.as_str()).collect();
        assert_eq!(tags, ["20d91b34e2-261217", "5306a79df3-261217", "b9143f3144-261217", "c5c08b7998-261216"]);
        assert_eq!(l.latest("yp3", Flavour::Enhanced).unwrap().0.tag, "5306a79df3-261217");
        assert_eq!(l.deciding("yp3").unwrap().0.tag, "5306a79df3-261217");
    }

    #[test]
    fn later_pages() {
        let link = r#"<https://api.github.com/repositories/1/releases?per_page=100&page=2>; rel="next", <https://api.github.com/repositories/1/releases?per_page=100&page=4>; rel="last""#;
        assert_eq!(next_page(link).as_deref(), Some("https://api.github.com/repositories/1/releases?per_page=100&page=2"));
        assert_eq!(next_page(r#"<https://x/?page=1>; rel="prev", <https://x/?page=1>; rel="first""#), None);
        assert_eq!(join_pages(r#"[{"id":1}]"#, r#"[{"id":2}]"#).unwrap(), r#"[{"id":1},{"id":2}]"#);
        assert!(join_pages("[]", "{}").is_err());
    }

    #[test]
    fn flavours() {
        let asset = |n: &str| Asset { name: n.into(), url: String::new(), size: 1, sha256: None };
        let r = |tag: &str, names: &[&str]| Release { id: 1, tag: tag.into(), date: String::new(), prerelease: false, assets: names.iter().map(|n| asset(n)).collect() };
        let both = r("2", &["rockbox-ts28-enhanced-2.tar.xz", "rockbox-ts28-vanilla-2.tar.xz", "rockbox-ts17-2.tar.xz"]);
        assert!(both.flavours("ts28") && !both.flavours("ts17"));
        assert_eq!(both.asset("ts28", Flavour::Vanilla).unwrap().name, "rockbox-ts28-vanilla-2.tar.xz");
        assert_eq!(both.asset("ts28", Flavour::Enhanced).unwrap().name, "rockbox-ts28-enhanced-2.tar.xz");
        // a button player's only build, whatever was picked
        assert_eq!(both.asset("ts17", Flavour::Vanilla).unwrap().name, "rockbox-ts17-2.tar.xz");
        // before the split: the one build
        let one = r("1", &["rockbox-ts28-1.tar.xz"]);
        assert_eq!(one.asset("ts28", Flavour::Vanilla).unwrap().name, "rockbox-ts28-1.tar.xz");
        assert!(!one.flavours("ts28"));
        // the YP3 family's accessible build: by name only, never in place of
        // the ordinary one, nor the other way round
        let access = r("3", &["rockbox-yp3access-3.tar.xz", "rockbox-yp3-3.tar.xz", "rockbox-ts17-3.tar.xz"]);
        assert_eq!(access.asset("yp3", Flavour::Accessible).unwrap().name, "rockbox-yp3access-3.tar.xz");
        assert_eq!(access.asset("yp3", Flavour::Enhanced).unwrap().name, "rockbox-yp3-3.tar.xz");
        assert!(access.asset("ts17", Flavour::Accessible).is_none() && !access.flavours("yp3"));
        let without = r("4", &["rockbox-yp3-4.tar.xz"]);
        assert!(without.asset("yp3", Flavour::Accessible).is_none());
        let l = List { releases: vec![without, access], stale: None };
        assert!(l.accessible("yp3") && !l.accessible("ts17"));
        assert_eq!(l.latest("yp3", Flavour::Accessible).unwrap().0.tag, "3");
        assert_eq!(l.latest("yp3", Flavour::Enhanced).unwrap().0.tag, "4");
    }
}
