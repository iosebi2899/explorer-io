//! Updates from the project's GitHub releases.
//!
//! The latest release (`releases/latest`) is compared with this build's
//! version. Installing downloads `explorer-io.exe` from the release,
//! checks it against the release's `explorer-io.exe.sha256`, then swaps it
//! in: the old exe is renamed to `explorer-io.old.exe` (Windows lets a
//! running exe be renamed, not overwritten) and the new one takes its
//! name. Restarting starts the new exe; the old one is deleted next start.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use crate::app::ExplorerApp;
use crate::install;

/// The GitHub repository releases come from.
pub const REPO: &str = "iosebi2899/explorer-io";
const ASSET: &str = "explorer-io.exe";
const CHECKSUM: &str = "explorer-io.exe.sha256";
const USER_AGENT: &str = "explorer-io-updater";
/// Refuse anything implausibly large for this app.
const MAX_SIZE: u64 = 256 * 1024 * 1024;
/// Automatic checks happen at most this often.
const AUTO_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

pub type Version = (u64, u64, u64);

/// "v1.2.3", "1.2", "1.2.3-beta" → (1, 2, 3). Pre-release suffixes are ignored.
pub fn parse_version(s: &str) -> Option<Version> {
    let core = s.trim().trim_start_matches(['v', 'V']).split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>());
    let major = parts.next()?.ok()?;
    let minor = parts.next().unwrap_or(Ok(0)).ok()?;
    let patch = parts.next().unwrap_or(Ok(0)).ok()?;
    Some((major, minor, patch))
}

pub fn current_version() -> Version {
    parse_version(env!("CARGO_PKG_VERSION")).unwrap_or((0, 0, 0))
}

pub fn fmt_version(v: Version) -> String {
    format!("{}.{}.{}", v.0, v.1, v.2)
}

#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    /// Release notes (Markdown), possibly empty.
    pub notes: String,
    /// The release page on GitHub.
    pub page: String,
    exe_url: String,
    checksum_url: Option<String>,
    pub size: u64,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout_read(Duration::from_secs(30)).user_agent(USER_AGENT).build()
}

/// The newest published release, or `None` if the repository has none yet.
pub fn latest_release() -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let resp = match agent().get(&url).set("Accept", "application/vnd.github+json").call() {
        Ok(r) => r,
        Err(ureq::Error::Status(404, _)) => return Ok(None),
        Err(ureq::Error::Status(403, _)) | Err(ureq::Error::Status(429, _)) => {
            return Err("GitHub is limiting requests right now. Try again in a while.".into())
        }
        Err(ureq::Error::Status(code, _)) => return Err(format!("GitHub answered {code}.")),
        Err(e) => return Err(format!("Couldn't reach GitHub: {e}")),
    };
    let text = resp.into_string().map_err(|e| format!("Couldn't read GitHub's answer: {e}"))?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("Unexpected answer from GitHub: {e}"))?;
    Ok(parse_release(&json))
}

fn parse_release(json: &serde_json::Value) -> Option<Release> {
    let version = parse_version(json["tag_name"].as_str()?)?;
    let assets = json["assets"].as_array()?;
    let find = |name: &str| assets.iter().find(|a| a["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name)));
    let exe = find(ASSET)?;
    Some(Release {
        version,
        notes: json["body"].as_str().unwrap_or_default().trim().to_string(),
        page: json["html_url"].as_str().unwrap_or_default().to_string(),
        exe_url: exe["browser_download_url"].as_str()?.to_string(),
        checksum_url: find(CHECKSUM).and_then(|a| a["browser_download_url"].as_str()).map(str::to_string),
        size: exe["size"].as_u64().unwrap_or(0),
    })
}

/// Only GitHub's own hosts are trusted for downloads.
fn trusted(url: &str) -> bool {
    let host = url.strip_prefix("https://").and_then(|r| r.split('/').next()).unwrap_or("");
    host == "github.com" || host.ends_with(".githubusercontent.com")
}

/// Download the release's exe to a temporary file and verify its checksum.
pub fn download(rel: &Release, progress: &dyn Fn(u64, u64), cancel: &AtomicBool) -> Result<PathBuf, String> {
    if !trusted(&rel.exe_url) {
        return Err("The download link doesn't point to GitHub; not downloading.".into());
    }
    let Some(sum_url) = rel.checksum_url.as_deref().filter(|u| trusted(u)) else {
        return Err("This release has no checksum file, so the download can't be verified.".into());
    };
    let expected = agent()
        .get(sum_url)
        .call()
        .map_err(|e| format!("Couldn't download the checksum: {e}"))?
        .into_string()
        .map_err(|e| format!("Couldn't read the checksum: {e}"))?;
    let expected = expected.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if expected.len() != 64 || !expected.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("The release's checksum file is malformed.".into());
    }

    let dir = std::env::temp_dir().join("explorer-io-update");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Can't create {}: {e}", dir.display()))?;
    let part = dir.join(format!("explorer-io-{}.exe.part", fmt_version(rel.version)));
    let done = part.with_extension("");
    let resp = agent().get(&rel.exe_url).call().map_err(|e| format!("Download failed: {e}"))?;
    let total = resp.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(rel.size);
    if total > MAX_SIZE {
        return Err("The download is unexpectedly large; not installing.".into());
    }
    let mut reader = resp.into_reader().take(MAX_SIZE + 1);
    let mut out = std::fs::File::create(&part).map_err(|e| format!("Can't write {}: {e}", part.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut got = 0u64;
    let mut head = [0u8; 2];
    let result = (|| -> Result<(), String> {
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled.".into());
            }
            let n = reader.read(&mut buf).map_err(|e| format!("Download failed: {e}"))?;
            if n == 0 {
                break;
            }
            if got == 0 && n >= 2 {
                head.copy_from_slice(&buf[..2]);
            }
            got += n as u64;
            if got > MAX_SIZE {
                return Err("The download is unexpectedly large; not installing.".into());
            }
            hasher.update(&buf[..n]);
            std::io::Write::write_all(&mut out, &buf[..n]).map_err(|e| format!("Can't write the download: {e}"))?;
            progress(got, total.max(got));
        }
        std::io::Write::flush(&mut out).map_err(|e| format!("Can't write the download: {e}"))?;
        if &head != b"MZ" {
            return Err("The download isn't a Windows program; not installing.".into());
        }
        let actual: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if actual != expected {
            return Err("The download doesn't match the release's checksum; not installing.".into());
        }
        Ok(())
    })();
    drop(out);
    if let Err(e) = result {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    let _ = std::fs::remove_file(&done);
    std::fs::rename(&part, &done).map_err(|e| format!("Can't finish the download: {e}"))?;
    Ok(done)
}

/// The exe updates go to: the running copy when it is the installed one,
/// otherwise the installed copy (a development build updates the install).
pub fn update_target() -> Option<PathBuf> {
    if install::running_installed() {
        Some(install::current_exe())
    } else if install::is_installed() {
        Some(install::installed_exe())
    } else {
        None
    }
}

fn old_path(target: &Path) -> PathBuf {
    target.with_file_name("explorer-io.old.exe")
}

/// Put the downloaded exe in place of `target`, keeping the old one aside.
pub fn swap_in(new: &Path, target: &Path) -> Result<(), String> {
    let old = old_path(target);
    // A leftover from the previous update; it may still be running.
    if old.exists() && std::fs::remove_file(&old).is_err() {
        let stale = target.with_file_name(format!("explorer-io.old-{}.exe", SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()));
        let _ = std::fs::rename(&old, stale);
    }
    std::fs::rename(target, &old).map_err(|e| format!("Can't replace {}: {e}", target.display()))?;
    if let Err(e) = std::fs::copy(new, target) {
        // Put the old version back so the app still starts.
        let _ = std::fs::rename(&old, target);
        return Err(format!("Can't write the new version: {e}"));
    }
    let _ = std::fs::remove_file(new);
    Ok(())
}

/// At start-up: delete what the last update left behind.
pub fn cleanup() {
    let exe = install::current_exe();
    if let Some(dir) = exe.parent() {
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                if name.starts_with("explorer-io.old") && name.ends_with(".exe") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join("explorer-io-update"));
}

// ---------------------------------------------------------------------------
// State shown in Settings, driven from background threads
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub enum Stage {
    #[default]
    Idle,
    Checking,
    UpToDate,
    NoReleases,
    Available(Release),
    Downloading { done: u64, total: u64 },
    /// Installed into `target`; restart to use it.
    Installed { version: Version, target: PathBuf },
    Failed(String),
}

#[derive(Default)]
pub struct Updater {
    stage: Arc<Mutex<Stage>>,
    cancel: Arc<AtomicBool>,
    /// The running check was started automatically (tell the user only if
    /// there is something new).
    automatic: bool,
    told: bool,
}

impl Updater {
    pub fn stage(&self) -> Stage {
        self.stage.lock().unwrap().clone()
    }

    pub fn busy(&self) -> bool {
        matches!(self.stage(), Stage::Checking | Stage::Downloading { .. })
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

impl ExplorerApp {
    /// Look for a newer release in the background.
    pub fn check_for_updates(&mut self, automatic: bool) {
        if self.updater.busy() {
            return;
        }
        self.updater.automatic = automatic;
        self.updater.told = false;
        *self.updater.stage.lock().unwrap() = Stage::Checking;
        self.settings.last_update_check = now_secs();
        self.settings.save();
        let (stage, ctx) = (self.updater.stage.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let next = match latest_release() {
                Ok(Some(r)) if r.version > current_version() => Stage::Available(r),
                Ok(Some(_)) => Stage::UpToDate,
                Ok(None) => Stage::NoReleases,
                Err(e) => Stage::Failed(e),
            };
            *stage.lock().unwrap() = next;
            ctx.request_repaint();
        });
    }

    /// Download, verify and swap in the available release.
    pub fn install_update(&mut self) {
        let Stage::Available(rel) = self.updater.stage() else { return };
        let Some(target) = update_target() else {
            *self.updater.stage.lock().unwrap() = Stage::Failed("Install explorer-io first (below), then update it here.".into());
            return;
        };
        self.updater.cancel.store(false, Ordering::Relaxed);
        *self.updater.stage.lock().unwrap() = Stage::Downloading { done: 0, total: rel.size };
        let (stage, cancel, ctx) = (self.updater.stage.clone(), self.updater.cancel.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let report = |done: u64, total: u64| {
                *stage.lock().unwrap() = Stage::Downloading { done, total };
                ctx.request_repaint();
            };
            let next = match download(&rel, &report, &cancel).and_then(|new| swap_in(&new, &target)) {
                Ok(()) => Stage::Installed { version: rel.version, target },
                // A cancelled download goes back to offering the update.
                Err(e) if cancel.load(Ordering::Relaxed) => {
                    let _ = e;
                    Stage::Available(rel)
                }
                Err(e) => Stage::Failed(e),
            };
            *stage.lock().unwrap() = next;
            ctx.request_repaint();
        });
    }

    /// Start the updated exe (tabs come back from the saved session) and close this one.
    pub fn restart_after_update(&mut self, ctx: &egui::Context) {
        let Stage::Installed { target, .. } = self.updater.stage() else { return };
        self.save_session();
        match std::process::Command::new(&target).spawn() {
            Ok(_) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(e) => self.toast(format!("Couldn't start the new version: {e}"), true),
        }
    }

    /// Once per frame: the daily automatic check, and its notification.
    pub fn update_tick(&mut self) {
        if self.settings.check_updates
            && matches!(self.updater.stage(), Stage::Idle)
            && now_secs().saturating_sub(self.settings.last_update_check) >= AUTO_EVERY.as_secs()
            && update_target().is_some()
        {
            self.check_for_updates(true);
        }
        if self.updater.automatic && !self.updater.told {
            if let Stage::Available(r) = self.updater.stage() {
                self.updater.told = true;
                self.toast(format!("explorer-io {} is available. Open Settings (Ctrl+,) to update.", fmt_version(r.version)), false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("0.10"), Some((0, 10, 0)));
        assert_eq!(parse_version("V2"), Some((2, 0, 0)));
        assert_eq!(parse_version("1.2.3-beta.1"), Some((1, 2, 3)));
        assert_eq!(parse_version("latest"), None);
        assert!(parse_version("v0.10.0") > parse_version("v0.9.9"));
    }

    #[test]
    fn reads_a_github_release() {
        let json = serde_json::json!({
            "tag_name": "v0.2.0",
            "body": "Fixes\n",
            "html_url": "https://github.com/iosebi2899/explorer-io/releases/tag/v0.2.0",
            "assets": [
                { "name": "explorer-io.exe.sha256", "browser_download_url": "https://github.com/x/explorer-io.exe.sha256", "size": 80 },
                { "name": "explorer-io.exe", "browser_download_url": "https://github.com/x/explorer-io.exe", "size": 9000000 }
            ]
        });
        let r = parse_release(&json).unwrap();
        assert_eq!(r.version, (0, 2, 0));
        assert_eq!(r.size, 9000000);
        assert_eq!(r.notes, "Fixes");
        assert!(r.checksum_url.is_some());
        // No exe asset: not installable.
        assert!(parse_release(&serde_json::json!({ "tag_name": "v1.0.0", "assets": [] })).is_none());
    }

    #[test]
    fn only_github_downloads() {
        assert!(trusted("https://github.com/a/b/releases/download/v1/explorer-io.exe"));
        assert!(trusted("https://objects.githubusercontent.com/x"));
        assert!(!trusted("http://github.com/a"));
        assert!(!trusted("https://github.com.evil.example/a"));
        assert!(!trusted("https://example.com/explorer-io.exe"));
    }

    #[test]
    fn swaps_and_restores() {
        let dir = std::env::temp_dir().join(format!("eio-update-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("explorer-io.exe");
        let new = dir.join("new.exe");
        std::fs::write(&target, b"MZ old").unwrap();
        std::fs::write(&new, b"MZ new").unwrap();
        swap_in(&new, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"MZ new");
        assert_eq!(std::fs::read(old_path(&target)).unwrap(), b"MZ old");
        assert!(!new.exists());
        // A second update replaces the leftover old exe.
        std::fs::write(&new, b"MZ newer").unwrap();
        swap_in(&new, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"MZ newer");
        assert_eq!(std::fs::read(old_path(&target)).unwrap(), b"MZ new");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Run with `--ignored`: asks the real GitHub API (no releases yet is fine).
    #[test]
    #[ignore]
    fn asks_github() {
        let r = latest_release();
        println!("{r:?}");
        assert!(r.is_ok());
    }
}
