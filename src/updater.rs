use crate::UserEvent;
use directories::ProjectDirs;
use reqwest::blocking::Client;
use reqwest::header::{ACCEPT, USER_AGENT};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tao::event_loop::EventLoopProxy;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const COMPILED_UPDATE_REPO: Option<&str> = Some(
    match option_env!("RUSTCLOUD_UPDATE_REPO") {
        Some(v) => v,
        None => crate::config::DEFAULT_UPDATE_REPO,
    },
);

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub digest: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateSnapshot {
    pub status: String,
    pub current_version: String,
    pub repo: Option<String>,
    pub compiled_repo: Option<String>,
    pub latest_version: Option<String>,
    pub release_name: Option<String>,
    pub release_notes: Option<String>,
    pub html_url: Option<String>,
    pub asset_name: Option<String>,
    pub asset_size: u64,
    pub downloaded_bytes: u64,
    pub progress_pct: u8,
    pub downloaded_path: Option<String>,
    pub error: Option<String>,
}

impl Default for UpdateSnapshot {
    fn default() -> Self {
        Self {
            status: "idle".into(),
            current_version: CURRENT_VERSION.into(),
            repo: effective_repo(""),
            compiled_repo: COMPILED_UPDATE_REPO
                .and_then(parse_github_repo),
            latest_version: None,
            release_name: None,
            release_notes: None,
            html_url: None,
            asset_name: None,
            asset_size: 0,
            downloaded_bytes: 0,
            progress_pct: 0,
            downloaded_path: None,
            error: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct PendingDownloadTarget {
    version: String,
    download_url: String,
    asset_name: String,
    asset_size: u64,
    expected_sha256: Option<String>,
}

#[derive(Clone)]
pub struct UpdaterHandle {
    snapshot: Arc<Mutex<UpdateSnapshot>>,
    target: Arc<Mutex<Option<PendingDownloadTarget>>>,
    busy: Arc<AtomicBool>,
}

impl UpdaterHandle {
    pub fn new(configured_repo: &str) -> Self {
        let mut snap = UpdateSnapshot::default();
        snap.repo = effective_repo(configured_repo);
        Self {
            snapshot: Arc::new(Mutex::new(snap)),
            target: Arc::new(Mutex::new(None)),
            busy: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn snapshot(&self) -> UpdateSnapshot {
        self.snapshot.lock().unwrap().clone()
    }

    pub fn sync_repo(&self, configured_repo: &str) {
        let eff = effective_repo(configured_repo);
        let mut st = self.snapshot.lock().unwrap();
        if st.repo != eff {
            st.repo = eff;
            if st.status != "downloading" {
                st.status = "idle".into();
                st.latest_version = None;
                st.release_name = None;
                st.release_notes = None;
                st.html_url = None;
                st.asset_name = None;
                st.asset_size = 0;
                st.downloaded_bytes = 0;
                st.progress_pct = 0;
                st.downloaded_path = None;
                st.error = None;
                *self.target.lock().unwrap() = None;
            }
        }
    }

    pub fn ready_installer_path(&self) -> Option<PathBuf> {
        let st = self.snapshot.lock().unwrap();
        if st.status != "ready" {
            return None;
        }
        let path_str = st.downloaded_path.as_deref()?;
        let p = PathBuf::from(path_str);
        if p.is_file() {
            Some(p)
        } else {
            None
        }
    }

    fn emit(&self, proxy: &EventLoopProxy<UserEvent>) {
        let snap = self.snapshot();
        if let Ok(mut payload) = serde_json::to_value(&snap) {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("type".into(), serde_json::json!("update_state"));
            }
            let _ = proxy.send_event(UserEvent::EvalJs(format!("window.__RC_ON_EVENT__({payload});")));
        }
    }

    pub fn spawn_check_and_maybe_download(
        &self,
        configured_repo: String,
        auto_download: bool,
        manual: bool,
        proxy: EventLoopProxy<UserEvent>,
    ) {
        let Some(repo) = effective_repo(&configured_repo) else {
            {
                let mut st = self.snapshot.lock().unwrap();
                st.repo = None;
                st.status = "unconfigured".into();
                st.error = if manual {
                    Some("Set a GitHub repository (owner/repo) in Settings -> Updates.".into())
                } else {
                    None
                };
            }
            self.emit(&proxy);
            return;
        };

        if self
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            self.emit(&proxy);
            return;
        }

        let this = self.clone();
        thread::spawn(move || {
            let _guard = BusyGuard(Arc::clone(&this.busy));
            cleanup_old_updates();

            {
                let mut st = this.snapshot.lock().unwrap();
                st.repo = Some(repo.clone());
                st.status = "checking".into();
                st.error = None;
            }
            this.emit(&proxy);

            let client = match build_github_client() {
                Ok(c) => c,
                Err(err) => {
                    this.set_error(&proxy, err);
                    return;
                }
            };

            match fetch_latest_release(&client, &repo) {
                Ok(None) => {
                    let mut st = this.snapshot.lock().unwrap();
                    st.status = "up_to_date".into();
                    st.latest_version = Some(CURRENT_VERSION.into());
                    st.error = None;
                    drop(st);
                    this.emit(&proxy);
                }
                Ok(Some(rel)) => {
                    let best_asset = pick_best_asset_for_platform(&rel.assets);
                    let latest = resolve_release_version(
                        &rel.tag_name,
                        best_asset.map(|a| a.name.as_str()),
                    );
                    let newer = is_newer_version(&latest, CURRENT_VERSION);
                    if !newer {
                        cleanup_old_updates();
                        let mut st = this.snapshot.lock().unwrap();
                        st.status = "up_to_date".into();
                        st.latest_version = Some(latest);
                        st.release_name = rel.name.clone();
                        st.html_url = rel.html_url.clone();
                        st.downloaded_bytes = 0;
                        st.progress_pct = 0;
                        st.downloaded_path = None;
                        st.error = None;
                        drop(st);
                        *this.target.lock().unwrap() = None;
                        this.emit(&proxy);
                        return;
                    }

                    let notes = rel.body.as_deref().map(truncate_notes);
                    let picked = select_platform_asset(&client, &rel.assets);
                    if let Some((asset, expected_sha)) = picked {
                        let cached_path = update_file_path(&latest, &asset.name);
                        let already_valid = cached_path.as_ref().is_some_and(|p| {
                            verify_existing_installer(
                                p,
                                asset.size,
                                expected_sha.as_deref(),
                            )
                        });

                        let target = PendingDownloadTarget {
                            version: latest.clone(),
                            download_url: asset.browser_download_url.clone(),
                            asset_name: asset.name.clone(),
                            asset_size: asset.size,
                            expected_sha256: expected_sha,
                        };
                        *this.target.lock().unwrap() = Some(target.clone());

                        if already_valid {
                            if let Some(path) = cached_path {
                                let mut st = this.snapshot.lock().unwrap();
                                st.status = "ready".into();
                                st.latest_version = Some(latest);
                                st.release_name = rel.name.clone();
                                st.release_notes = notes;
                                st.html_url = rel.html_url.clone();
                                st.asset_name = Some(asset.name);
                                st.asset_size = asset.size;
                                st.downloaded_bytes = asset.size;
                                st.progress_pct = 100;
                                st.downloaded_path = Some(path.to_string_lossy().into_owned());
                                st.error = None;
                                drop(st);
                                this.emit(&proxy);
                                return;
                            }
                        }

                        {
                            let mut st = this.snapshot.lock().unwrap();
                            st.status = "available".into();
                            st.latest_version = Some(latest);
                            st.release_name = rel.name.clone();
                            st.release_notes = notes;
                            st.html_url = rel.html_url.clone();
                            st.asset_name = Some(asset.name);
                            st.asset_size = asset.size;
                            st.downloaded_bytes = 0;
                            st.progress_pct = 0;
                            st.downloaded_path = None;
                            st.error = None;
                        }
                        this.emit(&proxy);

                        if auto_download {
                            this.perform_download(&client, &target, &proxy);
                        }
                    } else {
                        *this.target.lock().unwrap() = None;
                        let mut st = this.snapshot.lock().unwrap();
                        st.status = "available".into();
                        st.latest_version = Some(latest);
                        st.release_name = rel.name.clone();
                        st.release_notes = notes;
                        st.html_url = rel.html_url.clone();
                        st.asset_name = None;
                        st.asset_size = 0;
                        st.downloaded_bytes = 0;
                        st.progress_pct = 0;
                        st.downloaded_path = None;
                        st.error = None;
                        drop(st);
                        this.emit(&proxy);
                    }
                }
                Err(err) => {
                    this.set_error(&proxy, err);
                }
            }
        });
    }

    pub fn spawn_download(&self, configured_repo: String, proxy: EventLoopProxy<UserEvent>) {
        if self
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            self.emit(&proxy);
            return;
        }

        let maybe_target = self.target.lock().unwrap().clone();
        let this = self.clone();
        thread::spawn(move || {
            let _guard = BusyGuard(Arc::clone(&this.busy));
            let client = match build_github_client() {
                Ok(c) => c,
                Err(err) => {
                    this.set_error(&proxy, err);
                    return;
                }
            };

            if let Some(target) = maybe_target {
                this.perform_download(&client, &target, &proxy);
                return;
            }

            let Some(repo) = effective_repo(&configured_repo) else {
                this.set_error(&proxy, "Set a GitHub repository first.".into());
                return;
            };
            match fetch_latest_release(&client, &repo) {
                Ok(Some(rel)) => {
                    let best_asset = pick_best_asset_for_platform(&rel.assets);
                    let latest = resolve_release_version(
                        &rel.tag_name,
                        best_asset.map(|a| a.name.as_str()),
                    );
                    if is_newer_version(&latest, CURRENT_VERSION) {
                        if let Some((asset, expected_sha)) = select_platform_asset(&client, &rel.assets) {
                            let target = PendingDownloadTarget {
                                version: latest,
                                download_url: asset.browser_download_url,
                                asset_name: asset.name,
                                asset_size: asset.size,
                                expected_sha256: expected_sha,
                            };
                            *this.target.lock().unwrap() = Some(target.clone());
                            this.perform_download(&client, &target, &proxy);
                            return;
                        }
                    }
                    cleanup_old_updates();
                    let mut st = this.snapshot.lock().unwrap();
                    st.status = "up_to_date".into();
                    drop(st);
                    this.emit(&proxy);
                }
                Ok(None) => {
                    let mut st = this.snapshot.lock().unwrap();
                    st.status = "up_to_date".into();
                    drop(st);
                    this.emit(&proxy);
                }
                Err(err) => this.set_error(&proxy, err),
            }
        });
    }

    fn perform_download(
        &self,
        client: &Client,
        target: &PendingDownloadTarget,
        proxy: &EventLoopProxy<UserEvent>,
    ) {
        if !is_allowed_download_url(&target.download_url) {
            self.set_error(proxy, "Update URL blocked: untrusted download host.".into());
            return;
        }
        let Some(final_path) = update_file_path(&target.version, &target.asset_name) else {
            self.set_error(proxy, "Unable to locate local updates folder.".into());
            return;
        };

        if verify_existing_installer(&final_path, target.asset_size, target.expected_sha256.as_deref()) {
            let mut st = self.snapshot.lock().unwrap();
            st.status = "ready".into();
            st.asset_size = target.asset_size.max(
                fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0),
            );
            st.downloaded_bytes = st.asset_size;
            st.progress_pct = 100;
            st.downloaded_path = Some(final_path.to_string_lossy().into_owned());
            st.error = None;
            drop(st);
            self.emit(proxy);
            return;
        }

        if let Some(parent) = final_path.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                self.set_error(proxy, format!("Failed to create updates directory: {e}"));
                return;
            }
        }

        let part_path = final_path.with_extension(format!(
            "{}.part",
            final_path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("bin")
        ));

        {
            let mut st = self.snapshot.lock().unwrap();
            st.status = "downloading".into();
            st.downloaded_bytes = 0;
            st.progress_pct = 0;
            st.error = None;
        }
        self.emit(proxy);

        let mut resp = match client
            .get(&target.download_url)
            .header(USER_AGENT, format!("RustCloud/{CURRENT_VERSION}"))
            .send()
        {
            Ok(r) => r,
            Err(e) => {
                self.set_error(proxy, format!("Update download failed: {e}"));
                return;
            }
        };

        if !is_allowed_download_url(resp.url().as_str()) {
            self.set_error(proxy, "Update redirect blocked: untrusted host.".into());
            return;
        }
        if !resp.status().is_success() {
            self.set_error(
                proxy,
                format!("Update server returned HTTP {}", resp.status()),
            );
            return;
        }

        let total = resp
            .content_length()
            .filter(|&n| n > 0)
            .unwrap_or(target.asset_size);

        let mut out = match fs::File::create(&part_path) {
            Ok(f) => f,
            Err(e) => {
                self.set_error(proxy, format!("Cannot write installer file: {e}"));
                return;
            }
        };

        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut downloaded: u64 = 0;
        let mut last_emit = Instant::now();
        let mut last_pct: u8 = 0;

        loop {
            match resp.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if let Err(e) = out.write_all(&buf[..n]) {
                        let _ = fs::remove_file(&part_path);
                        self.set_error(proxy, format!("Disk write failed during update: {e}"));
                        return;
                    }
                    hasher.update(&buf[..n]);
                    downloaded += n as u64;
                    let pct = if total > 0 {
                        ((downloaded.saturating_mul(100)) / total).min(99) as u8
                    } else {
                        0
                    };
                    if pct != last_pct || last_emit.elapsed() >= Duration::from_millis(160) {
                        last_pct = pct;
                        last_emit = Instant::now();
                        {
                            let mut st = self.snapshot.lock().unwrap();
                            st.status = "downloading".into();
                            st.asset_size = total;
                            st.downloaded_bytes = downloaded;
                            st.progress_pct = pct;
                        }
                        self.emit(proxy);
                    }
                }
                Err(e) => {
                    let _ = fs::remove_file(&part_path);
                    self.set_error(proxy, format!("Network error during update: {e}"));
                    return;
                }
            }
        }
        let _ = out.flush();
        drop(out);

        if downloaded < 512 * 1024 || (target.asset_size > 0 && downloaded != target.asset_size) {
            let _ = fs::remove_file(&part_path);
            self.set_error(proxy, "Downloaded installer size mismatch.".into());
            return;
        }

        if let Some(expected) = target.expected_sha256.as_deref() {
            let actual = hex_lower(&hasher.finalize());
            if !actual.eq_ignore_ascii_case(expected) {
                let _ = fs::remove_file(&part_path);
                self.set_error(proxy, "Installer checksum verification failed.".into());
                return;
            }
        }

        if !verify_installer_magic(&part_path) {
            let _ = fs::remove_file(&part_path);
            self.set_error(proxy, "Downloaded file is not a valid installer package.".into());
            return;
        }

        let _ = fs::remove_file(&final_path);
        if let Err(e) = fs::rename(&part_path, &final_path) {
            let _ = fs::remove_file(&part_path);
            self.set_error(proxy, format!("Failed to finalize installer: {e}"));
            return;
        }

        {
            let mut st = self.snapshot.lock().unwrap();
            st.status = "ready".into();
            st.asset_size = downloaded;
            st.downloaded_bytes = downloaded;
            st.progress_pct = 100;
            st.downloaded_path = Some(final_path.to_string_lossy().into_owned());
            st.error = None;
        }
        self.emit(proxy);
    }

    fn set_error(&self, proxy: &EventLoopProxy<UserEvent>, err: String) {
        {
            let mut st = self.snapshot.lock().unwrap();
            st.status = "error".into();
            st.error = Some(err);
        }
        self.emit(proxy);
    }
}

struct BusyGuard(Arc<AtomicBool>);
impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub fn effective_repo(configured: &str) -> Option<String> {
    parse_github_repo(configured)
        .or_else(|| COMPILED_UPDATE_REPO.and_then(parse_github_repo))
}

pub fn parse_github_repo(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    for prefix in [
        "https://github.com/",
        "http://github.com/",
        "github.com/",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest;
            break;
        }
    }
    let s = s.trim_matches('/');
    let mut parts = s.split('/');
    let owner = parts.next()?.trim();
    let repo_raw = parts.next()?.trim();
    let repo = repo_raw.strip_suffix(".git").unwrap_or(repo_raw);
    if !is_valid_gh_segment(owner) || !is_valid_gh_segment(repo) {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

fn is_valid_gh_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg.len() <= 100
        && seg != "."
        && seg != ".."
        && !seg.contains("..")
        && seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

pub fn is_allowed_download_url(url: &str) -> bool {
    let Some(rest) = url.trim().strip_prefix("https://") else {
        return false;
    };
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    host == "github.com"
        || host == "api.github.com"
        || host.ends_with(".githubusercontent.com")
}

pub fn normalize_version_tag(tag: &str) -> &str {
    tag.trim()
        .strip_prefix('v')
        .or_else(|| tag.trim().strip_prefix('V'))
        .unwrap_or(tag.trim())
}

pub fn parse_semver(raw: &str) -> Option<((u64, u64, u64), Option<String>)> {
    let clean = normalize_version_tag(raw);
    if clean.is_empty() {
        return None;
    }
    let clean = clean.split('+').next().unwrap_or(clean);
    let (core, pre) = match clean.split_once('-') {
        Some((c, p)) => (c, Some(p.to_ascii_lowercase())),
        None => (clean, None),
    };
    let mut nums = core.split('.');
    let maj = nums.next()?.parse::<u64>().ok()?;
    let min = nums.next().unwrap_or("0").parse::<u64>().ok()?;
    let pat = nums.next().unwrap_or("0").parse::<u64>().ok()?;
    if nums.next().is_some() {
        return None;
    }
    Some(((maj, min, pat), pre))
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    let Some((a_core, a_pre)) = parse_semver(latest) else {
        return false;
    };
    let Some((b_core, b_pre)) = parse_semver(current) else {
        return false;
    };
    match a_core.cmp(&b_core) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => match (a_pre, b_pre) {
            (None, Some(_)) => true,
            (Some(_), None) => false,
            (Some(ap), Some(bp)) => ap > bp,
            (None, None) => false,
        },
    }
}

pub fn extract_version_from_asset_name(name: &str) -> Option<String> {
    let stem = name.trim();
    for part in stem.split(['-', '_']) {
        let trimmed = part.trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
        let segs: Vec<&str> = trimmed.split('.').collect();
        if segs.len() == 3 && segs.iter().all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())) {
            return Some(trimmed.to_string());
        }
    }
    None
}

pub fn resolve_release_version(tag_name: &str, asset_name: Option<&str>) -> String {
    if let Some(name) = asset_name {
        if let Some(ver) = extract_version_from_asset_name(name) {
            return ver;
        }
    }
    normalize_version_tag(tag_name).to_string()
}

fn build_github_client() -> Result<Client, String> {
    Client::builder()
        .timeout(Duration::from_secs(120))
        .connect_timeout(Duration::from_secs(10))
        .tcp_nodelay(true)
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))
}

fn fetch_latest_release(client: &Client, repo: &str) -> Result<Option<GithubRelease>, String> {
    let url = format!("https://api.github.com/repos/{repo}/releases/latest");
    let resp = client
        .get(&url)
        .header(USER_AGENT, format!("RustCloud/{CURRENT_VERSION}"))
        .header(ACCEPT, "application/vnd.github+json")
        .send()
        .map_err(|e| format!("Update check failed: {e}"))?;

    let status = resp.status();
    if status.as_u16() == 404 {
        let list_url = format!("https://api.github.com/repos/{repo}/releases?per_page=5");
        let list_resp = client
            .get(&list_url)
            .header(USER_AGENT, format!("RustCloud/{CURRENT_VERSION}"))
            .header(ACCEPT, "application/vnd.github+json")
            .send()
            .map_err(|e| format!("Update check failed: {e}"))?;
        if list_resp.status().as_u16() == 404 {
            return Err(format!("Repository '{repo}' not found on GitHub."));
        }
        if !list_resp.status().is_success() {
            return Err(format!("GitHub API returned HTTP {}", list_resp.status()));
        }
        let items: Vec<GithubRelease> = list_resp
            .json()
            .map_err(|e| format!("Release parse failed: {e}"))?;
        let picked = items
            .into_iter()
            .find(|r| !r.draft && !r.prerelease);
        return Ok(picked);
    }

    if status.as_u16() == 403 {
        return Err("GitHub API rate limit reached; try again later.".into());
    }
    if !status.is_success() {
        return Err(format!("GitHub API returned HTTP {status}"));
    }

    let rel: GithubRelease = resp
        .json()
        .map_err(|e| format!("Release metadata parse error: {e}"))?;
    if rel.draft {
        return Ok(None);
    }
    Ok(Some(rel))
}

fn pick_best_asset_for_platform<'a>(assets: &'a [ReleaseAsset]) -> Option<&'a ReleaseAsset> {
    if cfg!(target_os = "windows") {
        assets
            .iter()
            .find(|a| {
                let n = a.name.to_ascii_lowercase();
                n.ends_with(".exe") && n.contains("setup")
            })
            .or_else(|| {
                assets.iter().find(|a| {
                    let n = a.name.to_ascii_lowercase();
                    n.ends_with(".exe") && !n.contains("arm64")
                })
            })
    } else if cfg!(target_os = "macos") {
        let arch = std::env::consts::ARCH;
        assets
            .iter()
            .find(|a| {
                let n = a.name.to_ascii_lowercase();
                n.ends_with(".app.zip") && n.contains("universal")
            })
            .or_else(|| {
                assets.iter().find(|a| {
                    let n = a.name.to_ascii_lowercase();
                    n.ends_with(".app.zip")
                        && (n.contains(arch)
                            || (arch == "aarch64" && n.contains("arm64")))
                })
            })
            .or_else(|| {
                assets
                    .iter()
                    .find(|a| a.name.to_ascii_lowercase().ends_with(".app.zip"))
            })
            .or_else(|| {
                assets.iter().find(|a| {
                    let n = a.name.to_ascii_lowercase();
                    n.ends_with(".dmg") && n.contains("universal")
                })
            })
            .or_else(|| {
                assets
                    .iter()
                    .find(|a| a.name.to_ascii_lowercase().ends_with(".dmg"))
            })
    } else {
        None
    }
}

fn select_platform_asset(
    client: &Client,
    assets: &[ReleaseAsset],
) -> Option<(ReleaseAsset, Option<String>)> {
    let asset = pick_best_asset_for_platform(assets)?.clone();
    let api_sha = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(str::to_ascii_lowercase);

    let sha = api_sha.or_else(|| fetch_companion_sha256(client, assets, &asset.name));
    Some((asset, sha))
}

fn fetch_companion_sha256(
    client: &Client,
    assets: &[ReleaseAsset],
    target_name: &str,
) -> Option<String> {
    let exact_name = format!("{target_name}.sha256").to_ascii_lowercase();
    let candidate = assets
        .iter()
        .find(|a| a.name.to_ascii_lowercase() == exact_name)
        .or_else(|| {
            assets.iter().find(|a| {
                let n = a.name.to_ascii_lowercase();
                n == "sha256sums.txt" || n == "checksums.txt"
            })
        })?;

    if !is_allowed_download_url(&candidate.browser_download_url) {
        return None;
    }
    let resp = client
        .get(&candidate.browser_download_url)
        .header(USER_AGENT, format!("RustCloud/{CURRENT_VERSION}"))
        .send()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.text().ok()?;
    parse_sha256_for_file(&body, target_name)
}

fn parse_sha256_for_file(text: &str, target_name: &str) -> Option<String> {
    let lower_target = target_name.to_ascii_lowercase();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let first = parts.next()?;
        if first.len() == 64 && first.bytes().all(|b| b.is_ascii_hexdigit()) {
            if let Some(rest) = parts.next() {
                let clean_name = rest.trim_start_matches('*').to_ascii_lowercase();
                if clean_name == lower_target || clean_name.ends_with(&format!("/{lower_target}")) {
                    return Some(first.to_ascii_lowercase());
                }
            } else {
                return Some(first.to_ascii_lowercase());
            }
        }
    }
    None
}

fn truncate_notes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= 1600 {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(1600).collect();
    out.push_str("...");
    out
}

fn updates_base_dir() -> Option<PathBuf> {
    ProjectDirs::from("com", "rustcloud", "RustCloud")
        .map(|dirs| dirs.data_local_dir().join("updates"))
}

fn update_file_path(version: &str, asset_name: &str) -> Option<PathBuf> {
    let clean_name = Path::new(asset_name).file_name()?.to_string_lossy();
    let ver_safe: String = version
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
        .collect();
    Some(updates_base_dir()?.join(ver_safe).join(clean_name.as_ref()))
}

fn verify_installer_magic(path: &Path) -> bool {
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 4];
    if f.read_exact(&mut head).is_err() {
        return false;
    }
    let lower_raw = path.to_string_lossy().to_ascii_lowercase();
    let lower = lower_raw.strip_suffix(".part").unwrap_or(&lower_raw);
    if lower.ends_with(".exe") {
        &head[..2] == b"MZ"
    } else if lower.ends_with(".zip") {
        &head[..2] == b"PK"
    } else if lower.ends_with(".dmg") {
        fs::metadata(path).map(|m| m.len() >= 512 * 1024).unwrap_or(false)
    } else {
        false
    }
}

fn verify_existing_installer(
    path: &Path,
    expected_size: u64,
    expected_sha256: Option<&str>,
) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() < 512 * 1024 {
        return false;
    }
    if expected_size > 0 && meta.len() != expected_size {
        return false;
    }
    if !verify_installer_magic(path) {
        return false;
    }
    if let Some(expected) = expected_sha256 {
        let Ok(mut f) = fs::File::open(path) else {
            return false;
        };
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            match f.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => hasher.update(&buf[..n]),
                Err(_) => return false,
            }
        }
        let actual = hex_lower(&hasher.finalize());
        return actual.eq_ignore_ascii_case(expected);
    }
    true
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn cleanup_old_updates() {
    let Some(base) = updates_base_dir() else {
        return;
    };
    let Ok(entries) = fs::read_dir(&base) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                let mut contains_stale_asset = false;
                if let Ok(files) = fs::read_dir(&path) {
                    for f in files.flatten() {
                        let os_name = f.file_name();
                        if let Some(fname) = os_name.to_str() {
                            if let Some(asset_ver) = extract_version_from_asset_name(fname) {
                                if !is_newer_version(&asset_ver, CURRENT_VERSION) {
                                    contains_stale_asset = true;
                                    break;
                                }
                            }
                        }
                    }
                }
                if !is_newer_version(name, CURRENT_VERSION) || contains_stale_asset {
                    let _ = fs::remove_dir_all(&path);
                }
            }
        }
    }
}

#[cfg(any(target_os = "windows", test))]
fn ps_single_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[cfg(any(target_os = "windows", test))]
fn encode_powershell_encoded_command(script: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(any(target_os = "windows", test))]
fn build_windows_updater_script(
    pid: u32,
    setup_path: &Path,
    cur_exe: &Path,
    log_path: &Path,
    relaunch_after: bool,
) -> String {
    let setup_lit = ps_single_quote(&setup_path.to_string_lossy());
    let orig_exe_lit = ps_single_quote(&cur_exe.to_string_lossy());
    let log_lit = ps_single_quote(&log_path.to_string_lossy());
    let relaunch_lit = if relaunch_after { "'1'" } else { "'0'" };
    format!(
        r#"$ErrorActionPreference = 'Continue'
$targetPid = {pid}
$setup = {setup_lit}
$origExe = {orig_exe_lit}
$log = {log_lit}
$relaunch = {relaunch_lit}
$logDir = Split-Path -Parent $log
if ($logDir) {{ New-Item -ItemType Directory -Force -Path $logDir | Out-Null }}
function Write-Log([string]$m) {{
  try {{ Add-Content -LiteralPath $log -Value ("$(Get-Date -Format 'yyyy-MM-dd HH:mm:ss.fff') " + $m) -Encoding UTF8 }} catch {{}}
}}
try {{
  "started pid=$targetPid setup=$setup relaunch=$relaunch" | Set-Content -LiteralPath $log -Encoding UTF8
  Wait-Process -Id $targetPid -Timeout 20 -ErrorAction SilentlyContinue
  for ($i = 0; $i -lt 15; $i++) {{
    $alive = Get-Process rustcloud -ErrorAction SilentlyContinue
    if (-not $alive) {{ break }}
    Start-Sleep -Milliseconds 200
  }}
  Get-Process rustcloud -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  Start-Sleep -Milliseconds 600
  if (-not (Test-Path -LiteralPath $setup)) {{
    Write-Log "missing_setup=$setup"
    exit 1
  }}
  $p = Start-Process -FilePath $setup -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART','/CLOSEAPPLICATIONS','/FORCECLOSEAPPLICATIONS' -Wait -PassThru
  $exitCode = if ($null -ne $p) {{ $p.ExitCode }} else {{ -1 }}
  Write-Log "setup_exit=$exitCode"
  if ($relaunch -eq '1' -and ($null -eq $p -or $p.ExitCode -eq 0)) {{
    $cands = @()
    foreach ($rk in @(
      'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{{7E4B6C91-5F2A-4D88-9A1E-42F7B0C9E110}}_is1',
      'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{{7E4B6C91-5F2A-4D88-9A1E-42F7B0C9E110}}_is1'
    )) {{
      $loc = (Get-ItemProperty -Path $rk -ErrorAction SilentlyContinue).InstallLocation
      if ($loc) {{ $cands += (Join-Path $loc 'rustcloud.exe') }}
    }}
    if ($env:LOCALAPPDATA) {{ $cands += (Join-Path $env:LOCALAPPDATA 'Programs\RustCloud\rustcloud.exe') }}
    if ($origExe) {{ $cands += $origExe }}
    $exe = $cands | Where-Object {{ $_ -and (Test-Path -LiteralPath $_) }} | Select-Object -First 1
    Write-Log "relaunch_target=$exe"
    if ($exe) {{
      $wd = Split-Path -Parent $exe
      Start-Process -FilePath $exe -WorkingDirectory $wd
    }}
  }}
}} catch {{
  Write-Log ("error=" + $_.Exception.Message)
  exit 1
}}
"#
    )
}

pub fn apply_downloaded_update(installer_path: &Path, relaunch_after: bool) -> Result<(), String> {
    if !installer_path.is_file() {
        return Err("Update installer file not found.".into());
    }
    if !verify_installer_magic(installer_path) {
        return Err("Update installer file is corrupted.".into());
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

        let cur_exe = std::env::current_exe().unwrap_or_default();
        let pid = std::process::id();
        let log_dir = updates_base_dir()
            .or_else(|| installer_path.parent().map(Path::to_path_buf))
            .unwrap_or_else(std::env::temp_dir);
        let log_path = log_dir.join("last_update.log");
        let script =
            build_windows_updater_script(pid, installer_path, &cur_exe, &log_path, relaunch_after);
        let encoded = encode_powershell_encoded_command(&script);

        let ps_exe = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .map(|r| r.join("System32\\WindowsPowerShell\\v1.0\\powershell.exe"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("powershell.exe"));

        // Do not combine CREATE_NO_WINDOW with DETACHED_PROCESS: powershell.exe exits silently before running when launched from a GUI subsystem process.
        Command::new(&ps_exe)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-EncodedCommand",
                &encoded,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP)
            .spawn()
            .map_err(|e| format!("Failed to start installer helper: {e}"))?;
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        let pid = std::process::id().to_string();
        let lower = installer_path.to_string_lossy().to_ascii_lowercase();
        if lower.ends_with(".app.zip") {
            let cur_exe = std::env::current_exe().ok();
            let target_app = cur_exe
                .as_deref()
                .and_then(|p| p.parent())
                .and_then(|p| p.parent())
                .and_then(|p| p.parent())
                .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("app"))
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("/Applications/RustCloud.app"));
            let stage_dir = installer_path
                .parent()
                .unwrap_or_else(|| Path::new("/tmp"))
                .join("stage_app");

            let script = r#"
while kill -0 "$RC_UPD_PID" 2>/dev/null; do sleep 0.2; done
rm -rf "$RC_UPD_STAGE" && mkdir -p "$RC_UPD_STAGE"
ditto -xk "$RC_UPD_FILE" "$RC_UPD_STAGE" || exit 1
NEW_APP="$(find "$RC_UPD_STAGE" -maxdepth 2 -name '*.app' -print -quit)"
[ -n "$NEW_APP" ] || exit 1
rm -rf "$RC_UPD_APP" && ditto "$NEW_APP" "$RC_UPD_APP"
rm -rf "$RC_UPD_STAGE"
if [ "$RC_UPD_RELAUNCH" = "1" ]; then
  open -a "$RC_UPD_APP"
fi
"#;
            Command::new("sh")
                .args(["-c", script])
                .env("RC_UPD_PID", pid)
                .env("RC_UPD_FILE", installer_path)
                .env("RC_UPD_STAGE", stage_dir)
                .env("RC_UPD_APP", target_app)
                .env("RC_UPD_RELAUNCH", if relaunch_after { "1" } else { "0" })
                .spawn()
                .map_err(|e| format!("Failed to start macOS updater: {e}"))?;
            return Ok(());
        }
        if relaunch_after {
            Command::new("open")
                .arg(installer_path)
                .spawn()
                .map_err(|e| format!("Failed to open DMG: {e}"))?;
        }
        return Ok(());
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = (installer_path, relaunch_after);
        Err("Self-update is supported on Windows and macOS.".into())
    }
}

pub fn open_https_url(url: &str) -> Result<(), String> {
    if !is_allowed_download_url(url) {
        return Err("Only HTTPS GitHub URLs can be opened here.".into());
    }
    #[cfg(target_os = "windows")]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let wide_open: Vec<u16> = OsStr::new("open\0").encode_wide().collect();
        let wide_url: Vec<u16> = OsStr::new(url)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let res = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(wide_open.as_ptr()),
                PCWSTR(wide_url.as_ptr()),
                None,
                None,
                SW_SHOWNORMAL,
            )
        };
        if (res.0 as usize) <= 32 {
            return Err("Failed to open release page in browser.".into());
        }
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|e| format!("Failed to open URL: {e}"))?;
        return Ok(());
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = url;
        Err("Opening external URL is unsupported on this OS.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_tags_accurately() {
        assert!(is_newer_version("v0.2.0", "0.1.0"));
        assert!(is_newer_version("0.10.0", "v0.2.9"));
        assert!(is_newer_version("0.1.1", "0.1.0"));
        assert!(is_newer_version("0.2.0", "0.2.0-beta.1"));
        assert!(!is_newer_version("0.2.0-beta.1", "0.2.0"));
        assert!(!is_newer_version("v0.1.0", "0.1.0"));
        assert!(!is_newer_version("0.0.9", "0.1.0"));
    }

    #[test]
    fn parses_github_repos_and_validates_urls() {
        assert_eq!(
            parse_github_repo("donat/RustCloud"),
            Some("donat/RustCloud".into())
        );
        assert_eq!(
            parse_github_repo("https://github.com/donat/RustCloud.git"),
            Some("donat/RustCloud".into())
        );
        assert_eq!(
            parse_github_repo("https://github.com/donat/RustCloud/releases"),
            Some("donat/RustCloud".into())
        );
        assert_eq!(parse_github_repo("../bad/repo"), None);
        assert_eq!(parse_github_repo("onlyowner"), None);

        assert!(is_allowed_download_url(
            "https://github.com/user/RustCloud/releases/download/v0.2.0/RustCloud-0.2.0-Setup.exe"
        ));
        assert!(is_allowed_download_url(
            "https://objects.githubusercontent.com/github-production-release-asset-123/setup.exe"
        ));
        assert!(!is_allowed_download_url("http://github.com/user/repo"));
        assert!(!is_allowed_download_url("https://evil.example.com/setup.exe"));
    }

    #[test]
    fn selects_platform_asset_and_parses_sha256_file() {
        let assets = vec![
            ReleaseAsset {
                name: "RustCloud-0.2.0-Setup.exe".into(),
                browser_download_url: "https://github.com/u/r/releases/download/v0.2.0/RustCloud-0.2.0-Setup.exe".into(),
                size: 5_000_000,
                digest: None,
            },
            ReleaseAsset {
                name: "RustCloud-0.2.0-macOS-universal.app.zip".into(),
                browser_download_url: "https://github.com/u/r/releases/download/v0.2.0/RustCloud-0.2.0-macOS-universal.app.zip".into(),
                size: 9_000_000,
                digest: None,
            },
        ];
        let picked = pick_best_asset_for_platform(&assets).expect("asset matched OS");
        if cfg!(target_os = "windows") {
            assert!(picked.name.ends_with(".exe"));
        } else if cfg!(target_os = "macos") {
            assert!(picked.name.ends_with(".app.zip"));
        }

        let sums = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa *RustCloud-0.2.0-macOS-universal.app.zip\n\
                    bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb  RustCloud-0.2.0-Setup.exe\n";
        assert_eq!(
            parse_sha256_for_file(sums, "RustCloud-0.2.0-Setup.exe").as_deref(),
            Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
        );
    }

    #[test]
    fn verifies_magic_bytes_for_part_and_final_installers() {
        let dir = std::env::temp_dir().join(format!("rc_upd_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);

        let exe_part = dir.join("RustCloud-0.1.2-Setup.exe.part");
        fs::write(&exe_part, b"MZ\x90\x00test").unwrap();
        assert!(verify_installer_magic(&exe_part));

        let bad_part = dir.join("RustCloud-0.1.2-Setup.exe.part");
        fs::write(&bad_part, b"<html>404</html>").unwrap();
        assert!(!verify_installer_magic(&bad_part));

        let zip_part = dir.join("RustCloud-0.1.2-macOS-universal.app.zip.part");
        fs::write(&zip_part, b"PK\x03\x04test").unwrap();
        assert!(verify_installer_magic(&zip_part));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn encodes_windows_updater_script_without_unquoted_paths() {
        let setup = PathBuf::from(r"C:\Users\O'Connor Test\Downloads\RustCloud-0.1.5-Setup.exe");
        let exe = PathBuf::from(r"C:\Users\O'Connor Test\AppData\Local\Programs\RustCloud\rustcloud.exe");
        let log = PathBuf::from(r"C:\Users\O'Connor Test\updates\last_update.log");
        let script = build_windows_updater_script(4242, &setup, &exe, &log, true);
        assert!(script.contains("$targetPid = 4242"));
        assert!(script.contains("''Connor Test"));
        assert!(script.contains(r"Uninstall\{7E4B6C91-5F2A-4D88-9A1E-42F7B0C9E110}_is1'"));
        assert!(script.contains("$relaunch = '1'"));
        let b64 = encode_powershell_encoded_command("hi");
        assert_eq!(b64, "aABpAA==");
    }

    #[test]
    fn extracts_asset_version_and_prevents_mismatched_tag_loop() {
        assert_eq!(
            extract_version_from_asset_name("RustCloud-0.1.6-Setup.exe").as_deref(),
            Some("0.1.6")
        );
        assert_eq!(
            extract_version_from_asset_name("RustCloud-0.1.7-macOS-universal.dmg").as_deref(),
            Some("0.1.7")
        );
        assert_eq!(
            extract_version_from_asset_name("RustCloud-0.1.7-macOS-universal.app.zip").as_deref(),
            Some("0.1.7")
        );
        assert_eq!(extract_version_from_asset_name("checksums.txt"), None);

        // If GitHub release tag is v1.6.0 but installer inside is 0.1.6, 0.1.6 must NOT update-loop.
        let resolved = resolve_release_version("v1.6.0", Some("RustCloud-0.1.6-Setup.exe"));
        assert_eq!(resolved, "0.1.6");
        assert!(!is_newer_version(&resolved, "0.1.6"));
        assert!(!is_newer_version(&resolved, "0.1.7"));

        // If release tag has 4 segments like v0.1.3.2 but asset is 0.1.5, resolver uses 0.1.5 cleanly.
        let resolved_four = resolve_release_version("v0.1.3.2", Some("RustCloud-0.1.5-Setup.exe"));
        assert_eq!(resolved_four, "0.1.5");
        assert!(is_newer_version(&resolved_four, "0.1.4"));
    }
}
