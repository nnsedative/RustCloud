use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_DISCORD_CLIENT_ID: &str = "802958833214423081";
pub const RUSTCLOUD_WEBSITE_URL: &str = "https://nnsedative.github.io/RustCloud/";
const SOUNDCLOUD_ICON_URL: &str =
    "https://cdn.rcd.gg/PreMiD/websites/S/SoundCloud/assets/logo.png";

#[derive(Debug, Clone, PartialEq)]
pub struct PresenceSnapshot {
    pub enabled: bool,
    pub hide_paused: bool,
    pub show_button: bool,
    pub client_id: String,
    pub track_id: Option<u64>,
    pub title: String,
    pub artist: String,
    pub artwork_url: Option<String>,
    pub permalink_url: Option<String>,
    pub is_playing: bool,
    pub is_loading: bool,
    pub position_secs: f32,
    pub duration_secs: f32,
}

impl Default for PresenceSnapshot {
    fn default() -> Self {
        Self {
            enabled: true,
            hide_paused: false,
            show_button: true,
            client_id: DEFAULT_DISCORD_CLIENT_ID.to_string(),
            track_id: None,
            title: String::new(),
            artist: String::new(),
            artwork_url: None,
            permalink_url: None,
            is_playing: false,
            is_loading: false,
            position_secs: 0.0,
            duration_secs: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct SentActivityKey {
    client_id: String,
    track_id: u64,
    is_playing: bool,
    hide_paused: bool,
    show_button: bool,
    start_epoch_secs: Option<i64>,
    end_epoch_secs: Option<i64>,
}

struct SharedState {
    latest: PresenceSnapshot,
    version: u64,
    shutdown: bool,
}

#[derive(Clone)]
pub struct DiscordPresence {
    shared: Arc<(Mutex<SharedState>, Condvar)>,
}

impl DiscordPresence {
    pub fn start() -> Self {
        let shared = Arc::new((
            Mutex::new(SharedState {
                latest: PresenceSnapshot::default(),
                version: 0,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_shared = Arc::clone(&shared);
        thread::spawn(move || rpc_worker_loop(worker_shared));
        Self { shared }
    }

    pub fn update(&self, snap: PresenceSnapshot) {
        let (lock, cvar) = &*self.shared;
        let mut st = lock.lock().unwrap();
        if st.latest != snap {
            st.latest = snap;
            st.version = st.version.wrapping_add(1);
            cvar.notify_one();
        }
    }

    pub fn shutdown(&self) {
        let (lock, cvar) = &*self.shared;
        {
            let mut st = lock.lock().unwrap();
            st.shutdown = true;
            st.latest.enabled = false;
            st.latest.track_id = None;
            st.version = st.version.wrapping_add(1);
            cvar.notify_one();
        }
    }
}

enum IpcStream {
    #[cfg(windows)]
    Pipe(std::fs::File),
    #[cfg(unix)]
    Socket(std::os::unix::net::UnixStream),
}

impl IpcStream {
    fn write_frame(&mut self, opcode: u32, payload: &[u8]) -> std::io::Result<()> {
        let mut buf = Vec::with_capacity(8 + payload.len());
        buf.extend_from_slice(&opcode.to_le_bytes());
        buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(payload);
        match self {
            #[cfg(windows)]
            IpcStream::Pipe(f) => {
                f.write_all(&buf)?;
                f.flush()
            }
            #[cfg(unix)]
            IpcStream::Socket(s) => {
                s.write_all(&buf)?;
                s.flush()
            }
        }
    }

    fn read_frame(&mut self) -> std::io::Result<(u32, String)> {
        let mut hdr = [0u8; 8];
        match self {
            #[cfg(windows)]
            IpcStream::Pipe(f) => f.read_exact(&mut hdr)?,
            #[cfg(unix)]
            IpcStream::Socket(s) => s.read_exact(&mut hdr)?,
        }
        let op = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let len = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
        if len > 256 * 1024 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "oversized discord ipc frame",
            ));
        }
        let mut body = vec![0u8; len];
        match self {
            #[cfg(windows)]
            IpcStream::Pipe(f) => f.read_exact(&mut body)?,
            #[cfg(unix)]
            IpcStream::Socket(s) => s.read_exact(&mut body)?,
        }
        Ok((op, String::from_utf8_lossy(&body).into_owned()))
    }
}

#[cfg(windows)]
fn open_discord_ipc() -> Option<IpcStream> {
    use std::fs::OpenOptions;
    for i in 0..10 {
        let path = format!(r"\\.\pipe\discord-ipc-{i}");
        if let Ok(file) = OpenOptions::new().read(true).write(true).open(path) {
            return Some(IpcStream::Pipe(file));
        }
    }
    None
}

#[cfg(unix)]
fn open_discord_ipc() -> Option<IpcStream> {
    use std::os::unix::net::UnixStream;
    let mut dirs = Vec::new();
    for var in ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"] {
        if let Ok(v) = std::env::var(var) {
            if !v.trim().is_empty() {
                dirs.push(std::path::PathBuf::from(v));
            }
        }
    }
    dirs.push(std::path::PathBuf::from("/tmp"));

    for base in dirs {
        for sub in ["", "app/com.discordapp.Discord", "snap.discord"] {
            let root = if sub.is_empty() {
                base.clone()
            } else {
                base.join(sub)
            };
            for i in 0..10 {
                let path = root.join(format!("discord-ipc-{i}"));
                if let Ok(stream) = UnixStream::connect(&path) {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(800)));
                    return Some(IpcStream::Socket(stream));
                }
            }
        }
    }
    None
}

#[cfg(all(not(windows), not(unix)))]
fn open_discord_ipc() -> Option<IpcStream> {
    None
}

fn connect_and_handshake(client_id: &str) -> Option<IpcStream> {
    let mut stream = open_discord_ipc()?;
    let handshake = json!({ "v": 1, "client_id": client_id }).to_string();
    stream.write_frame(0, handshake.as_bytes()).ok()?;
    let (_op, resp) = stream.read_frame().ok()?;
    if resp.contains("ERROR") && !resp.contains("READY") {
        return None;
    }
    Some(stream)
}

pub fn clamp_discord_field(raw: &str, max_bytes: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "RustCloud".to_string();
    }
    if trimmed.len() <= max_bytes {
        if trimmed.chars().count() < 2 {
            return format!("{trimmed} ");
        }
        return trimmed.to_string();
    }
    let target = max_bytes.saturating_sub(3);
    let mut cut = 0usize;
    for (idx, ch) in trimmed.char_indices() {
        let next = idx + ch.len_utf8();
        if next > target {
            break;
        }
        cut = next;
    }
    let mut out = trimmed[..cut].trim_end().to_string();
    out.push_str("...");
    out
}

pub fn upgrade_artwork_url(url: Option<&str>) -> String {
    if let Some(u) = url {
        let t = u.trim();
        if t.starts_with("https://") {
            return t.replace("-large.", "-t500x500.");
        }
    }
    SOUNDCLOUD_ICON_URL.to_string()
}

fn effective_client_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) && trimmed.len() >= 16 {
        trimmed.to_string()
    } else {
        DEFAULT_DISCORD_CLIENT_ID.to_string()
    }
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn build_set_activity_payload(snap: &PresenceSnapshot, now_secs: i64, nonce: &str) -> (Value, Option<SentActivityKey>) {
    let Some(track_id) = snap.track_id else {
        let clear = json!({
            "cmd": "SET_ACTIVITY",
            "args": { "pid": std::process::id(), "activity": Value::Null },
            "nonce": nonce
        });
        return (clear, None);
    };

    if !snap.enabled || (!snap.is_playing && !snap.is_loading && snap.hide_paused) {
        let clear = json!({
            "cmd": "SET_ACTIVITY",
            "args": { "pid": std::process::id(), "activity": Value::Null },
            "nonce": nonce
        });
        return (clear, None);
    }

    let cid = effective_client_id(&snap.client_id);
    let details = clamp_discord_field(&snap.title, 128);
    let raw_artist = if snap.artist.trim().is_empty() {
        "SoundCloud"
    } else {
        snap.artist.trim()
    };
    let state_text = if snap.is_playing {
        clamp_discord_field(raw_artist, 128)
    } else if snap.is_loading {
        clamp_discord_field(&format!("Buffering · {raw_artist}"), 128)
    } else {
        clamp_discord_field(&format!("Paused · {raw_artist}"), 128)
    };

    let (start_ts, end_ts) = if snap.is_playing && !snap.is_loading && snap.duration_secs > 1.0 {
        let pos = snap.position_secs.max(0.0).min(snap.duration_secs) as i64;
        let dur = (snap.duration_secs.round() as i64).max(1);
        let start = now_secs - pos;
        (Some(start), Some(start + dur))
    } else {
        (None, None)
    };

    let large_img = upgrade_artwork_url(snap.artwork_url.as_deref());
    let mut activity = json!({
        "type": 2,
        "status_display_type": 1,
        "details": details,
        "state": state_text,
        "assets": {
            "large_image": large_img,
            "large_text": "RustCloud",
            "small_image": SOUNDCLOUD_ICON_URL,
            "small_text": if snap.is_playing { "RustCloud" } else { "Paused" }
        }
    });

    if let (Some(st), Some(en)) = (start_ts, end_ts) {
        activity["timestamps"] = json!({ "start": st, "end": en });
    }
    if snap.show_button {
        activity["buttons"] = json!([{
            "label": "Listen on RustCloud",
            "url": RUSTCLOUD_WEBSITE_URL
        }]);
    }

    let payload = json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": std::process::id(),
            "activity": activity
        },
        "nonce": nonce
    });

    let key = SentActivityKey {
        client_id: cid,
        track_id,
        is_playing: snap.is_playing,
        hide_paused: snap.hide_paused,
        show_button: snap.show_button,
        start_epoch_secs: start_ts,
        end_epoch_secs: end_ts,
    };
    (payload, Some(key))
}

fn should_send_update(
    prev: &Option<SentActivityKey>,
    next: &Option<SentActivityKey>,
    has_sent_any: bool,
) -> bool {
    if !has_sent_any && next.is_none() {
        return false;
    }
    match (prev, next) {
        (None, None) => has_sent_any,
        (Some(_), None) | (None, Some(_)) => true,
        (Some(a), Some(b)) => {
            if a.client_id != b.client_id
                || a.track_id != b.track_id
                || a.is_playing != b.is_playing
                || a.hide_paused != b.hide_paused
                || a.show_button != b.show_button
            {
                return true;
            }
            match (a.start_epoch_secs, b.start_epoch_secs) {
                (Some(s1), Some(s2)) => {
                    (s1 - s2).abs() >= 2
                        || (a.end_epoch_secs.unwrap_or(0) - b.end_epoch_secs.unwrap_or(0)).abs() >= 2
                }
                (None, None) => false,
                _ => true,
            }
        }
    }
}

fn send_ipc_json(stream: &mut IpcStream, payload: &Value) -> bool {
    let text = payload.to_string();
    if stream.write_frame(1, text.as_bytes()).is_err() {
        return false;
    }
    stream.read_frame().is_ok()
}

fn rpc_worker_loop(shared: Arc<(Mutex<SharedState>, Condvar)>) {
    let (lock, cvar) = &*shared;
    let mut conn: Option<IpcStream> = None;
    let mut conn_cid = String::new();
    let mut last_sent: Option<SentActivityKey> = None;
    let mut has_active_presence = false;
    let mut last_connect_attempt = Instant::now() - Duration::from_secs(10);
    let mut seen_version = 0u64;
    let mut nonce_seq = 0u64;

    loop {
        let (snap, shutdown_now, version_now) = {
            let mut guard = lock.lock().unwrap();
            while !guard.shutdown && guard.version == seen_version {
                // Periodically retry connecting while a track is active and Discord was closed at launch
                if conn.is_none() && guard.latest.enabled && guard.latest.track_id.is_some() {
                    let res = cvar.wait_timeout(guard, Duration::from_secs(4)).unwrap();
                    guard = res.0;
                    if res.1.timed_out() {
                        break;
                    }
                } else {
                    guard = cvar.wait(guard).unwrap();
                }
            }
            (guard.latest.clone(), guard.shutdown, guard.version)
        };
        seen_version = version_now;

        if shutdown_now {
            if let Some(ref mut s) = conn {
                let clear = json!({
                    "cmd": "SET_ACTIVITY",
                    "args": { "pid": std::process::id(), "activity": Value::Null },
                    "nonce": "shutdown"
                });
                let _ = send_ipc_json(s, &clear);
            }
            break;
        }

        let cid = effective_client_id(&snap.client_id);
        if conn.is_some() && conn_cid != cid {
            if let Some(ref mut s) = conn {
                let clear = json!({
                    "cmd": "SET_ACTIVITY",
                    "args": { "pid": std::process::id(), "activity": Value::Null },
                    "nonce": "rebind"
                });
                let _ = send_ipc_json(s, &clear);
            }
            conn = None;
            last_sent = None;
            has_active_presence = false;
        }

        let want_active = snap.enabled && snap.track_id.is_some() && (snap.is_playing || snap.is_loading || !snap.hide_paused);
        if !want_active {
            if has_active_presence {
                if let Some(ref mut s) = conn {
                    nonce_seq += 1;
                    let clear = json!({
                        "cmd": "SET_ACTIVITY",
                        "args": { "pid": std::process::id(), "activity": Value::Null },
                        "nonce": format!("rc-{nonce_seq}")
                    });
                    if !send_ipc_json(s, &clear) {
                        conn = None;
                    }
                }
                has_active_presence = false;
                last_sent = None;
            }
            if !snap.enabled {
                conn = None;
            }
            continue;
        }

        if conn.is_none() {
            if last_connect_attempt.elapsed() < Duration::from_secs(4) {
                continue;
            }
            last_connect_attempt = Instant::now();
            if let Some(stream) = connect_and_handshake(&cid) {
                conn = Some(stream);
                conn_cid = cid.clone();
                last_sent = None;
            } else {
                continue;
            }
        }

        nonce_seq += 1;
        let now_secs = unix_now_secs();
        let (payload, next_key) = build_set_activity_payload(&snap, now_secs, &format!("rc-{nonce_seq}"));
        if !should_send_update(&last_sent, &next_key, has_active_presence) {
            continue;
        }

        if let Some(ref mut s) = conn {
            if send_ipc_json(s, &payload) {
                has_active_presence = next_key.is_some();
                last_sent = next_key;
            } else {
                conn = None;
                last_sent = None;
                has_active_presence = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_listening_payload_with_timeline_and_button() {
        let mut snap = PresenceSnapshot {
            enabled: true,
            hide_paused: false,
            show_button: true,
            client_id: DEFAULT_DISCORD_CLIENT_ID.into(),
            track_id: Some(42),
            title: "sleep mode [prod. cry 4 me]".into(),
            artist: "ONDA ANDAR".into(),
            artwork_url: Some("https://i1.sndcdn.com/artworks-abc-large.jpg".into()),
            permalink_url: Some("https://soundcloud.com/artist/sleep-mode".into()),
            is_playing: true,
            is_loading: false,
            position_secs: 32.0,
            duration_secs: 173.0,
        };
        let (payload, key) = build_set_activity_payload(&snap, 1_700_000_100, "n1");
        let act = &payload["args"]["activity"];
        assert_eq!(act["type"], 2);
        assert_eq!(act["status_display_type"], 1);
        assert_eq!(act["details"], "sleep mode [prod. cry 4 me]");
        assert_eq!(act["state"], "ONDA ANDAR");
        assert_eq!(act["timestamps"]["start"], 1_700_000_068);
        assert_eq!(act["timestamps"]["end"], 1_700_000_241);
        assert_eq!(
            act["assets"]["large_image"],
            "https://i1.sndcdn.com/artworks-abc-t500x500.jpg"
        );
        assert_eq!(act["buttons"][0]["label"], "Listen on RustCloud");
        assert_eq!(act["buttons"][0]["url"], RUSTCLOUD_WEBSITE_URL);
        assert!(key.is_some());

        snap.show_button = false;
        let (no_btn_payload, no_btn_key) = build_set_activity_payload(&snap, 1_700_000_100, "n2");
        assert!(no_btn_payload["args"]["activity"].get("buttons").is_none());
        assert_ne!(key, no_btn_key);
    }

    #[test]
    fn suppresses_timestamps_when_paused_and_clears_when_hidden() {
        let mut snap = PresenceSnapshot {
            enabled: true,
            hide_paused: false,
            show_button: true,
            client_id: DEFAULT_DISCORD_CLIENT_ID.into(),
            track_id: Some(7),
            title: "A".into(),
            artist: "".into(),
            artwork_url: None,
            permalink_url: None,
            is_playing: false,
            is_loading: false,
            position_secs: 15.0,
            duration_secs: 120.0,
        };
        let (paused_payload, _) = build_set_activity_payload(&snap, 1_700_000_000, "p1");
        assert_eq!(paused_payload["args"]["activity"]["details"], "A ");
        assert!(paused_payload["args"]["activity"].get("timestamps").is_none());

        snap.hide_paused = true;
        let (clear_payload, key) = build_set_activity_payload(&snap, 1_700_000_000, "p2");
        assert!(clear_payload["args"]["activity"].is_null());
        assert!(key.is_none());
    }

    #[test]
    fn ignores_1s_playback_jitter_but_detects_seek() {
        let base = SentActivityKey {
            client_id: DEFAULT_DISCORD_CLIENT_ID.into(),
            track_id: 1,
            is_playing: true,
            hide_paused: false,
            show_button: true,
            start_epoch_secs: Some(1_700_000_000),
            end_epoch_secs: Some(1_700_000_180),
        };
        let same_playback = SentActivityKey {
            start_epoch_secs: Some(1_700_000_001),
            end_epoch_secs: Some(1_700_000_181),
            ..base.clone()
        };
        assert!(!should_send_update(&Some(base.clone()), &Some(same_playback), true));

        let sought = SentActivityKey {
            start_epoch_secs: Some(1_699_999_960),
            end_epoch_secs: Some(1_700_000_140),
            ..base.clone()
        };
        assert!(should_send_update(&Some(base), &Some(sought), true));
    }
}
