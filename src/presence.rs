use crate::UserEvent;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tao::event_loop::EventLoopProxy;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceActivityInfo {
    pub title: String,
    pub artist: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnlineUserPublic {
    pub id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<PresenceActivityInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresenceStateUi {
    pub status: String, // "unconfigured" | "online" | "invisible" | "disabled" | "error"
    pub endpoint_configured: bool,
    pub online_count: usize,
    pub users: Vec<OnlineUserPublic>,
    pub error: Option<String>,
}

impl Default for PresenceStateUi {
    fn default() -> Self {
        Self {
            status: "unconfigured".into(),
            endpoint_configured: false,
            online_count: 0,
            users: Vec::new(),
            error: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresenceDesired {
    pub enabled: bool,
    pub invisible: bool,
    pub share_activity: bool,
    pub low_resource: bool,
    pub window_minimized: bool,
    pub endpoint: String,
    pub install_id: String,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
    pub activity: Option<PresenceActivityInfo>,
}

impl Default for PresenceDesired {
    fn default() -> Self {
        Self {
            enabled: true,
            invisible: false,
            share_activity: true,
            low_resource: false,
            window_minimized: false,
            endpoint: String::new(),
            install_id: String::new(),
            display_name: None,
            avatar_url: None,
            activity: None,
        }
    }
}

#[derive(Deserialize)]
struct ServerOnlineResp {
    #[serde(default)]
    online_count: usize,
    #[serde(default)]
    users: Vec<OnlineUserPublic>,
}

pub fn normalize_presence_endpoint(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let parsed = reqwest::Url::parse(trimmed).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host.is_empty() || host == "localhost" || host == "127.0.0.1" {
        return None;
    }
    Some(trimmed.to_string())
}

pub fn sanitize_public_avatar(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    let parsed = reqwest::Url::parse(s).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    if host == "sndcdn.com" || host.ends_with(".sndcdn.com") {
        Some(s.to_string())
    } else {
        None
    }
}

pub fn fallback_anonymous_name(install_id: &str) -> String {
    let suffix: String = install_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(4)
        .collect();
    if suffix.is_empty() {
        "Listener".into()
    } else {
        format!("Listener #{suffix}")
    }
}

pub fn build_heartbeat_payload(cfg: &PresenceDesired) -> serde_json::Value {
    let clean_name = cfg
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(48).collect::<String>())
        .unwrap_or_else(|| fallback_anonymous_name(&cfg.install_id));

    let clean_avatar = sanitize_public_avatar(cfg.avatar_url.as_deref());
    let activity = if cfg.share_activity {
        cfg.activity.as_ref().map(|a| {
            json!({
                "title": a.title.chars().take(80).collect::<String>(),
                "artist": a.artist.chars().take(56).collect::<String>(),
            })
        })
    } else {
        None
    };

    json!({
        "install_id": cfg.install_id,
        "display_name": clean_name,
        "avatar_url": clean_avatar,
        "activity": activity,
    })
}

struct WorkerShared {
    desired: PresenceDesired,
    snapshot: PresenceStateUi,
    version: u64,
    force_refresh: bool,
    shutdown: bool,
}

#[derive(Clone)]
pub struct PresenceService {
    inner: Arc<(Mutex<WorkerShared>, Condvar)>,
}

impl PresenceService {
    pub fn start(proxy: EventLoopProxy<UserEvent>, initial: PresenceDesired) -> Self {
        let mut init_snap = PresenceStateUi::default();
        init_snap.endpoint_configured = normalize_presence_endpoint(&initial.endpoint).is_some();
        if !init_snap.endpoint_configured {
            init_snap.status = if initial.invisible {
                "invisible".into()
            } else {
                "unconfigured".into()
            };
        }
        let inner = Arc::new((
            Mutex::new(WorkerShared {
                desired: initial,
                snapshot: init_snap,
                version: 1,
                force_refresh: true,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let clone = Arc::clone(&inner);
        thread::spawn(move || worker_loop(clone, proxy));
        Self { inner }
    }

    pub fn update_desired(&self, next: PresenceDesired) {
        let (lock, cvar) = &*self.inner;
        let mut st = lock.lock().unwrap();
        if st.desired != next {
            st.desired = next;
            st.version = st.version.wrapping_add(1);
            cvar.notify_one();
        }
    }

    pub fn refresh_now(&self) {
        let (lock, cvar) = &*self.inner;
        let mut st = lock.lock().unwrap();
        st.force_refresh = true;
        st.version = st.version.wrapping_add(1);
        cvar.notify_one();
    }

    pub fn snapshot(&self) -> PresenceStateUi {
        self.inner.0.lock().unwrap().snapshot.clone()
    }

    pub fn shutdown_and_leave(&self) {
        let (endpoint, install_id) = {
            let (lock, cvar) = &*self.inner;
            let mut st = lock.lock().unwrap();
            st.shutdown = true;
            st.version = st.version.wrapping_add(1);
            cvar.notify_one();
            (
                normalize_presence_endpoint(&st.desired.endpoint),
                st.desired.install_id.clone(),
            )
        };
        if let Some(ep) = endpoint {
            if !install_id.is_empty() {
                if let Ok(client) = Client::builder().timeout(Duration::from_millis(800)).build() {
                    let _ = client
                        .post(format!("{ep}/v1/leave"))
                        .json(&json!({ "install_id": install_id }))
                        .send();
                }
            }
        }
    }
}

fn emit_presence(proxy: &EventLoopProxy<UserEvent>, snap: &PresenceStateUi) {
    if let Ok(mut v) = serde_json::to_value(snap) {
        if let Some(obj) = v.as_object_mut() {
            obj.insert("type".into(), json!("presence_state"));
        }
        let _ = proxy.send_event(UserEvent::EvalJs(format!("window.__RC_ON_EVENT__({v});")));
    }
}

fn worker_loop(shared: Arc<(Mutex<WorkerShared>, Condvar)>, proxy: EventLoopProxy<UserEvent>) {
    let client = Client::builder()
        .timeout(Duration::from_secs(6))
        .connect_timeout(Duration::from_secs(4))
        .build()
        .unwrap_or_else(|_| Client::new());

    let mut was_announced_to: Option<String> = None;
    let mut last_sync = Instant::now() - Duration::from_secs(300);
    let mut seen_ver = 0u64;

    loop {
        let (cfg, force, shutdown) = {
            let (lock, cvar) = &*shared;
            let mut g = lock.lock().unwrap();
            let interval = if g.desired.low_resource {
                Duration::from_secs(120)
            } else {
                Duration::from_secs(45)
            };
            while !g.shutdown && g.version == seen_ver && last_sync.elapsed() < interval {
                let wait_for = interval.saturating_sub(last_sync.elapsed()).max(Duration::from_secs(1));
                let res = cvar.wait_timeout(g, wait_for).unwrap();
                g = res.0;
                if res.1.timed_out() {
                    break;
                }
            }
            let f = g.force_refresh;
            g.force_refresh = false;
            seen_ver = g.version;
            (g.desired.clone(), f, g.shutdown)
        };

        if shutdown {
            break;
        }

        let endpoint = normalize_presence_endpoint(&cfg.endpoint);
        let active_visible = cfg.enabled && !cfg.invisible;

        // If user went invisible or disabled presence, send explicit leave once if previously announced
        if !active_visible || endpoint.is_none() {
            if let Some(prev_ep) = was_announced_to.take() {
                if !cfg.install_id.is_empty() {
                    let _ = client
                        .post(format!("{prev_ep}/v1/leave"))
                        .json(&json!({ "install_id": cfg.install_id }))
                        .send();
                }
            }
            let snap = PresenceStateUi {
                status: if endpoint.is_none() {
                    if cfg.invisible {
                        "invisible".into()
                    } else {
                        "unconfigured".into()
                    }
                } else if cfg.invisible {
                    "invisible".into()
                } else {
                    "disabled".into()
                },
                endpoint_configured: endpoint.is_some(),
                online_count: 0,
                users: Vec::new(),
                error: None,
            };
            shared.0.lock().unwrap().snapshot = snap.clone();
            emit_presence(&proxy, &snap);
            last_sync = Instant::now();
            continue;
        }

        let Some(ep) = endpoint else {
            continue;
        };

        // Pause background polling while minimized unless forced
        if cfg.window_minimized && !force {
            last_sync = Instant::now();
            continue;
        }

        let min_interval = if cfg.low_resource {
            Duration::from_secs(110)
        } else {
            Duration::from_secs(30)
        };
        if !force && was_announced_to.as_deref() == Some(ep.as_str()) && last_sync.elapsed() < min_interval {
            continue;
        }

        let hb_payload = build_heartbeat_payload(&cfg);
        let hb_res = client
            .post(format!("{ep}/v1/heartbeat"))
            .header("User-Agent", format!("RustCloud/{}", crate::updater::CURRENT_VERSION))
            .json(&hb_payload)
            .send();

        let next_snap = match hb_res {
            Ok(resp) if resp.status().is_success() => {
                was_announced_to = Some(ep.clone());
                match resp.json::<ServerOnlineResp>() {
                    Ok(parsed) => PresenceStateUi {
                        status: "online".into(),
                        endpoint_configured: true,
                        online_count: parsed.online_count.max(parsed.users.len()),
                        users: parsed.users.into_iter().take(64).collect(),
                        error: None,
                    },
                    Err(_) => match client.get(format!("{ep}/v1/online")).send() {
                        Ok(r2) if r2.status().is_success() => {
                            let parsed = r2.json::<ServerOnlineResp>().unwrap_or(ServerOnlineResp {
                                online_count: 0,
                                users: Vec::new(),
                            });
                            PresenceStateUi {
                                status: "online".into(),
                                endpoint_configured: true,
                                online_count: parsed.online_count.max(parsed.users.len()),
                                users: parsed.users.into_iter().take(64).collect(),
                                error: None,
                            }
                        }
                        _ => PresenceStateUi {
                            status: "error".into(),
                            endpoint_configured: true,
                            online_count: 0,
                            users: Vec::new(),
                            error: Some("Failed to parse presence response".into()),
                        },
                    },
                }
            }
            Ok(resp) => PresenceStateUi {
                status: "error".into(),
                endpoint_configured: true,
                online_count: 0,
                users: Vec::new(),
                error: Some(format!("Presence server HTTP {}", resp.status())),
            },
            Err(err) => PresenceStateUi {
                status: "error".into(),
                endpoint_configured: true,
                online_count: 0,
                users: Vec::new(),
                error: Some(format!("Presence offline: {err}")),
            },
        };

        last_sync = Instant::now();
        shared.0.lock().unwrap().snapshot = next_snap.clone();
        emit_presence(&proxy, &next_snap);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_https_endpoints_and_untrusted_avatars() {
        assert_eq!(normalize_presence_endpoint(""), None);
        assert_eq!(normalize_presence_endpoint("http://example.com"), None);
        assert_eq!(normalize_presence_endpoint("https://127.0.0.1"), None);
        assert_eq!(
            normalize_presence_endpoint("https://presence.example.workers.dev/"),
            Some("https://presence.example.workers.dev".into())
        );

        assert_eq!(
            sanitize_public_avatar(Some("https://i1.sndcdn.com/avatars-abc.jpg")),
            Some("https://i1.sndcdn.com/avatars-abc.jpg".into())
        );
        assert_eq!(
            sanitize_public_avatar(Some("https://evil.com/tracker.png")),
            None
        );
    }

    #[test]
    fn heartbeat_never_contains_tokens_or_hidden_activity() {
        let cfg = PresenceDesired {
            enabled: true,
            invisible: false,
            share_activity: false,
            low_resource: false,
            window_minimized: false,
            endpoint: "https://presence.example.workers.dev".into(),
            install_id: "abcd1234ef56".into(),
            display_name: None,
            avatar_url: Some("https://evil.example/avatar.jpg".into()),
            activity: Some(PresenceActivityInfo {
                title: "Secret Track".into(),
                artist: "Artist".into(),
            }),
        };
        let payload = build_heartbeat_payload(&cfg);
        let text = payload.to_string();
        assert!(!text.contains("oauth"));
        assert!(!text.contains("Secret Track"));
        assert_eq!(payload["display_name"], "Listener #abcd");
        assert!(payload["avatar_url"].is_null());
    }
}
