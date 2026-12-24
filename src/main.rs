#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod audio;
mod config;
mod discord;
mod presence;
mod smart_crossfade;
mod soundcloud;
mod updater;

use crate::audio::{list_output_devices, AudioCommand, AudioEngine, CrossfadeMixStyle};
use crate::config::{AppConfig, EqSettings, UiSettings};
use crate::discord::{DiscordPresence, PresenceSnapshot};
use crate::presence::{PresenceActivityInfo, PresenceDesired, PresenceService};
use crate::smart_crossfade::{
    analyze_pcm_window, build_features_from_metadata, evaluate_compatibility,
    SmartCrossfadeCache, SmartCrossfadeOptions, SmartTransitionPlan,
};
use crate::soundcloud::{
    ConversationMessage, ConversationSummary, NotificationActivity, Playlist, ResolvedEntity,
    SoundCloudClient, Track, TrackComment, UserProfile,
};
use crate::updater::UpdaterHandle;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
#[allow(unused_imports)]
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{
    ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget,
};
use tao::window::{Icon, ResizeDirection, Window, WindowBuilder, WindowId};
use wry::{WebContext, WebView, WebViewBuilder};

#[cfg(target_os = "windows")]
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
#[cfg(target_os = "windows")]
use window_vibrancy::{
    apply_acrylic, apply_blur, apply_mica, clear_acrylic, clear_blur, clear_mica,
};
#[cfg(target_os = "windows")]
use windows::core::{w, PCWSTR};
#[cfg(target_os = "windows")]
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
#[cfg(target_os = "windows")]
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_DONOTROUND, DWMWCP_ROUND,
};
#[cfg(target_os = "windows")]
use windows::Win32::Graphics::Gdi::{
    EnumFontFamiliesExW, GetDC, GetMonitorInfoW, MonitorFromWindow, ReleaseDC, DEFAULT_CHARSET,
    LOGFONTW, MONITORINFO, MONITOR_DEFAULTTONEAREST, TEXTMETRICW,
};
#[cfg(target_os = "windows")]
use windows::Win32::UI::Controls::MARGINS;
#[cfg(target_os = "windows")]
use windows::Win32::UI::Shell::{
    DefSubclassProc, SHAppBarMessage, SetWindowSubclass, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT,
    ABE_TOP, ABM_GETAUTOHIDEBAR, APPBARDATA,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
#[cfg(target_os = "windows")]
use windows::Win32::System::Threading::GetCurrentProcess;
#[cfg(target_os = "windows")]
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetClientRect, GetWindowLongW, SetWindowLongW, SetWindowPos, GWL_STYLE,
    MINMAXINFO, STYLESTRUCT, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, WM_GETMINMAXINFO, WM_STYLECHANGING, WS_CAPTION,
};
#[cfg(target_os = "windows")]
use wry::WebViewBuilderExtWindows;

#[cfg(target_os = "macos")]
use muda::{Menu, PredefinedMenuItem, Submenu};
#[cfg(target_os = "macos")]
use tao::platform::macos::{WindowBuilderExtMacOS, WindowExtMacOS};
#[cfg(target_os = "macos")]
use window_vibrancy::{
    apply_vibrancy, clear_vibrancy, NSVisualEffectMaterial, NSVisualEffectState,
};

#[cfg(target_os = "windows")]
const WEBVIEW2_ARGS: &str = "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,Translate,OptimizationHints,MediaRouter,CalculateNativeWinOcclusion --autoplay-policy=no-user-gesture-required --renderer-process-limit=1 --js-flags=--max-old-space-size=64 --disk-cache-size=33554432";

#[cfg(target_os = "windows")]
unsafe extern "system" fn enum_font_families_cb(
    lpelf: *const LOGFONTW,
    _lpntm: *const TEXTMETRICW,
    _font_type: u32,
    lparam: LPARAM,
) -> i32 {
    if lpelf.is_null() || lparam.0 == 0 {
        return 1;
    }
    let set = &mut *(lparam.0 as *mut std::collections::BTreeSet<String>);
    let face = &(*lpelf).lfFaceName;
    let len = face.iter().position(|&c| c == 0).unwrap_or(face.len());
    if let Ok(name) = String::from_utf16(&face[..len]) {
        let trimmed = name.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('@') {
            set.insert(trimmed.to_string());
        }
    }
    1
}

#[cfg(target_os = "windows")]
fn platform_installed_fonts() -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    unsafe {
        let hdc = GetDC(HWND(std::ptr::null_mut()));
        if !hdc.is_invalid() {
            let mut lf = LOGFONTW::default();
            lf.lfCharSet = DEFAULT_CHARSET;
            EnumFontFamiliesExW(
                hdc,
                &lf,
                Some(enum_font_families_cb),
                LPARAM(&mut set as *mut _ as isize),
                0,
            );
            let _ = ReleaseDC(HWND(std::ptr::null_mut()), hdc);
        }
    }
    set.into_iter().collect()
}

#[cfg(target_os = "macos")]
fn platform_installed_fonts() -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    for core_face in [
        "SF Pro Text",
        "SF Pro Display",
        "Helvetica Neue",
        "Helvetica",
        "Avenir Next",
        "Georgia",
        "Menlo",
        "Monaco",
        "Courier New",
    ] {
        set.insert(core_face.to_string());
    }
    let mut dirs = vec![
        std::path::PathBuf::from("/System/Library/Fonts"),
        std::path::PathBuf::from("/System/Library/Fonts/Supplemental"),
        std::path::PathBuf::from("/Library/Fonts"),
    ];
    if let Ok(home) = std::env::var("HOME") {
        dirs.push(std::path::PathBuf::from(home).join("Library").join("Fonts"));
    }
    for dir in dirs {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if matches!(ext.as_str(), "ttf" | "otf" | "ttc") {
                    if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                        let base = stem.split('-').next().unwrap_or(stem).trim();
                        if !base.is_empty() && !base.starts_with('.') {
                            set.insert(base.to_string());
                        }
                    }
                }
            }
        }
    }
    set.into_iter().collect()
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn platform_installed_fonts() -> Vec<String> {
    Vec::new()
}

fn enumerate_installed_fonts() -> &'static Vec<String> {
    static INSTALLED_FONTS: OnceLock<Vec<String>> = OnceLock::new();
    INSTALLED_FONTS.get_or_init(platform_installed_fonts)
}

#[derive(Serialize)]
struct TrackUi<'a> {
    id: u64,
    title: &'a str,
    duration: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    artwork_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    permalink_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    playback_count: Option<u64>,
    q: &'static str,
    uid: u64,
    artist: &'a str,
}

impl<'a> From<&'a Track> for TrackUi<'a> {
    fn from(t: &'a Track) -> Self {
        let q = if t.media.transcodings.iter().any(|x| x.format.mime_type.contains("mp4")) {
            "AAC"
        } else if !t.media.transcodings.is_empty() {
            "MP3"
        } else {
            ""
        };
        let avatar_url = if t.artwork_url.is_none() {
            t.user.as_ref().and_then(|u| u.avatar_url.as_deref())
        } else {
            None
        };
        Self {
            id: t.id,
            title: &t.title,
            duration: t.duration,
            artwork_url: t.artwork_url.as_deref(),
            avatar_url,
            permalink_url: t.permalink_url.as_deref(),
            playback_count: t.playback_count,
            q,
            uid: t.user.as_ref().map(|u| u.id).unwrap_or(0),
            artist: t.artist_name(),
        }
    }
}

#[derive(Serialize)]
struct PlaylistUi<'a> {
    id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    urn: Option<&'a str>,
    title: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    artwork_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    creator: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    track_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_album: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tracks: Option<Vec<TrackUi<'a>>>,
}

#[derive(Serialize)]
struct UserUi<'a> {
    id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    urn: Option<&'a str>,
    username: &'a str,
    display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    avatar_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    permalink_url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    followers_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    followings_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    track_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    likes_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    playlist_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reposts_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    verified: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    city: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    country_code: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'a str>,
}

impl<'a> From<&'a UserProfile> for UserUi<'a> {
    fn from(u: &'a UserProfile) -> Self {
        Self {
            id: u.id,
            urn: u.urn.as_deref(),
            username: &u.username,
            display_name: u.display_name(),
            avatar_url: u.avatar_url.as_deref(),
            permalink_url: u.permalink_url.as_deref(),
            followers_count: u.followers_count,
            followings_count: u.followings_count,
            track_count: u.track_count,
            likes_count: u.likes_count,
            playlist_count: u.playlist_count,
            reposts_count: u.reposts_count,
            verified: u.verified,
            city: u.city.as_deref(),
            country_code: u.country_code.as_deref(),
            description: u.description.as_deref(),
        }
    }
}

#[derive(Serialize)]
struct CommentUi<'a> {
    id: u64,
    body: &'a str,
    created_at: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    timestamp: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    user: Option<UserUi<'a>>,
    replies: Vec<CommentUi<'a>>,
}

impl<'a> From<&'a TrackComment> for CommentUi<'a> {
    fn from(c: &'a TrackComment) -> Self {
        Self {
            id: c.id,
            body: &c.body,
            created_at: &c.created_at,
            timestamp: c.timestamp,
            user: c.user.as_ref().map(UserUi::from),
            replies: c.replies.iter().map(CommentUi::from).collect(),
        }
    }
}

fn to_ui_tracks(tracks: &[Track]) -> Vec<TrackUi<'_>> {
    tracks.iter().map(TrackUi::from).collect()
}

fn to_ui_users(users: &[UserProfile]) -> Vec<UserUi<'_>> {
    users.iter().map(UserUi::from).collect()
}

fn to_ui_playlists_summary(pls: &[Playlist]) -> Vec<PlaylistUi<'_>> {
    pls.iter()
        .map(|p| PlaylistUi {
            id: p.id,
            urn: p.urn.as_deref(),
            title: &p.title,
            artwork_url: p.best_artwork(),
            creator: p.user.as_ref().map(|u| u.username.as_str()),
            track_count: p.track_count.or(Some(p.tracks.len())),
            is_album: p.is_album,
            tracks: None,
        })
        .collect()
}

#[derive(Serialize)]
struct ActivityUi<'a> {
    uuid: &'a str,
    activity_type: &'a str,
    created_at: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    user: Option<UserUi<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    track: Option<TrackUi<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    playlist: Option<PlaylistUi<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment_body: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment_timestamp: Option<u64>,
}

fn to_ui_activities(items: &[NotificationActivity]) -> Vec<ActivityUi<'_>> {
    items
        .iter()
        .map(|a| {
            let track = a
                .track
                .as_ref()
                .or_else(|| a.comment.as_ref().and_then(|c| c.track.as_ref()))
                .filter(|t| t.id > 0)
                .map(TrackUi::from);
            let playlist = a.playlist.as_ref().map(|p| PlaylistUi {
                id: p.id,
                urn: p.urn.as_deref(),
                title: &p.title,
                artwork_url: p.best_artwork(),
                creator: p.user.as_ref().map(|u| u.username.as_str()),
                track_count: p.track_count.or(Some(p.tracks.len())),
                is_album: p.is_album,
                tracks: None,
            });
            ActivityUi {
                uuid: &a.uuid,
                activity_type: &a.activity_type,
                created_at: &a.created_at,
                user: a.user.as_ref().map(UserUi::from),
                track,
                playlist,
                comment_body: a.comment.as_ref().map(|c| c.body.as_str()),
                comment_timestamp: a.comment.as_ref().and_then(|c| c.timestamp),
            }
        })
        .collect()
}

#[derive(Serialize)]
struct MessageUi<'a> {
    content: &'a str,
    conversation_id: &'a str,
    sender_id: u64,
    sent_at: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    sender: Option<UserUi<'a>>,
}

impl<'a> From<&'a ConversationMessage> for MessageUi<'a> {
    fn from(m: &'a ConversationMessage) -> Self {
        Self {
            content: &m.content,
            conversation_id: &m.conversation_id,
            sender_id: m.sender_id(),
            sent_at: &m.sent_at,
            sender: m.sender.as_ref().map(UserUi::from),
        }
    }
}

#[derive(Serialize)]
struct ConversationUi<'a> {
    id: &'a str,
    other_user_id: u64,
    read: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    other_user: Option<UserUi<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_message: Option<MessageUi<'a>>,
}

fn to_ui_conversations(convs: &[ConversationSummary], self_uid: u64) -> Vec<ConversationUi<'_>> {
    convs
        .iter()
        .map(|c| ConversationUi {
            id: &c.id,
            other_user_id: c.other_user_id(self_uid),
            read: c.read,
            other_user: c.other_user(self_uid).map(UserUi::from),
            last_message: c.last_message.as_ref().map(MessageUi::from),
        })
        .collect()
}

fn to_ui_messages(msgs: &[ConversationMessage]) -> Vec<MessageUi<'_>> {
    msgs.iter().map(MessageUi::from).collect()
}

#[derive(Debug)]
enum UserEvent {
    EvalJs(String),
    IpcRaw(String),
    AudioTick,
    CheckLoginCookie,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum IpcCmd {
    #[serde(rename = "ready")]
    Ready,
    #[serde(rename = "win_drag")]
    WinDrag,
    #[serde(rename = "win_minimize")]
    WinMinimize,
    #[serde(rename = "win_maximize")]
    WinMaximize,
    #[serde(rename = "win_resize")]
    WinResize { dir: String },
    #[serde(rename = "win_close")]
    WinClose,
    #[serde(rename = "bootstrap")]
    Bootstrap,
    #[serde(rename = "load_home")]
    LoadHome,
    #[serde(rename = "search")]
    Search { query: String },
    #[serde(rename = "search_all")]
    SearchAll { query: String },
    #[serde(rename = "open_playlist")]
    OpenPlaylist { id: u64 },
    #[serde(rename = "open_playlist_ref")]
    OpenPlaylistRef { id: Option<u64>, urn: Option<String> },
    #[serde(rename = "open_artist")]
    OpenArtist { id: u64 },
    #[serde(rename = "open_profile")]
    OpenProfile { id: u64, is_self: bool },
    #[serde(rename = "toggle_follow")]
    ToggleFollow { user_id: u64 },
    #[serde(rename = "update_my_profile")]
    UpdateMyProfile {
        full_name: String,
        city: String,
        description: String,
    },
    #[serde(rename = "load_comments")]
    LoadComments { track_id: u64 },
    #[serde(rename = "post_comment")]
    PostComment {
        track_id: u64,
        body: String,
        timestamp_ms: Option<u64>,
    },
    #[serde(rename = "clear_queue")]
    ClearQueue,
    #[serde(rename = "toggle_like")]
    ToggleLike { id: u64 },
    #[serde(rename = "play_track")]
    PlayTrack { tracks: Vec<Track>, index: usize },
    #[serde(rename = "play_from_source")]
    PlayFromSource { source: String, track_id: u64 },
    #[serde(rename = "play_pause")]
    PlayPause,
    #[serde(rename = "next")]
    Next,
    #[serde(rename = "prev")]
    Prev,
    #[serde(rename = "seek")]
    Seek { secs: f32 },
    #[serde(rename = "set_volume")]
    SetVolume { value: f32 },
    #[serde(rename = "set_shuffle")]
    SetShuffle { value: bool },
    #[serde(rename = "set_repeat")]
    SetRepeat { value: String },
    #[serde(rename = "update_eq")]
    UpdateEq { eq: EqSettings },
    #[serde(rename = "update_ui_settings")]
    UpdateUiSettings { ui: UiSettings },
    #[serde(rename = "list_audio_devices")]
    ListAudioDevices,
    #[serde(rename = "set_audio_output")]
    SetAudioOutput { device: Option<String> },
    #[serde(rename = "open_sc_login")]
    OpenScLogin,
    #[serde(rename = "open_soundcloud_web")]
    OpenSoundCloudWeb {
        url: String,
        #[serde(default)]
        refresh_kind: Option<String>,
    },
    #[serde(rename = "login_with_token")]
    LoginWithToken { token: String },
    #[serde(rename = "logout")]
    Logout,
    #[serde(rename = "load_notifications")]
    LoadNotifications {
        filter: Option<String>,
        next_href: Option<String>,
    },
    #[serde(rename = "mark_notifications_seen")]
    MarkNotificationsSeen { latest_at: String },
    #[serde(rename = "load_conversations")]
    LoadConversations { next_href: Option<String> },
    #[serde(rename = "open_conversation")]
    OpenConversation {
        other_user_id: u64,
        next_href: Option<String>,
    },
    #[serde(rename = "send_chat_message")]
    SendChatMessage {
        other_user_id: u64,
        contents: String,
        #[serde(default)]
        track_id: Option<u64>,
    },
    #[serde(rename = "toggle_conversation_read")]
    ToggleConversationRead { other_user_id: u64, read: bool },
    #[serde(rename = "resolve_chat_links")]
    ResolveChatLinks { urls: Vec<String> },
    #[serde(rename = "search_chat_users")]
    SearchChatUsers { query: String },
    #[serde(rename = "clear_caches")]
    ClearCaches,
    #[serde(rename = "check_updates")]
    CheckUpdates {
        #[serde(default)]
        manual: bool,
    },
    #[serde(rename = "download_update")]
    DownloadUpdate,
    #[serde(rename = "install_update")]
    InstallUpdate,
    #[serde(rename = "open_release_url")]
    OpenReleaseUrl { url: String },
    #[serde(rename = "refresh_presence")]
    RefreshPresence,
    #[serde(rename = "request_system_metrics")]
    RequestSystemMetrics,
}

struct AppState {
    config: AppConfig,
    sc: SoundCloudClient,
    audio: AudioEngine,
    discord: DiscordPresence,
    presence: PresenceService,
    updater: UpdaterHandle,
    collections: std::collections::HashMap<String, Arc<Vec<Track>>>,
    queue: Arc<Vec<Track>>,
    queue_index: Option<usize>,
    current_track: Option<Track>,
    liked_ids: std::collections::HashSet<u64>,
    following_ids: std::collections::HashSet<u64>,
    resolved_link_cache: HashMap<String, serde_json::Value>,
    search_seq: Arc<AtomicU64>,
    search_cache: HashMap<String, (Instant, Arc<Vec<Track>>, serde_json::Value)>,
    smart_cache: SmartCrossfadeCache,
    last_smart_plan: Option<(u64, u64, SmartTransitionPlan)>,
    user_id: Option<u64>,
    user_urn: Option<String>,
    user_display_name: Option<String>,
    user_avatar_url: Option<String>,
    shuffle: bool,
    repeat: String,
    window_minimized: bool,
    update_launched: bool,
}

fn get_process_memory_mb() -> Option<f32> {
    #[cfg(target_os = "windows")]
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS::default();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb).as_bool() {
            return Some((pmc.WorkingSetSize as f32) / (1024.0 * 1024.0));
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(statm) = std::fs::read_to_string("/proc/self/statm") {
            if let Some(rss_pages) = statm.split_whitespace().nth(1).and_then(|s| s.parse::<u64>().ok()) {
                return Some(((rss_pages * 4096) as f32) / (1024.0 * 1024.0));
            }
        }
        None
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "linux")))]
    {
        None
    }
}

fn build_presence_desired(st: &AppState) -> PresenceDesired {
    let ui = &st.config.ui;
    let activity = st.current_track.as_ref().map(|t| PresenceActivityInfo {
        title: t.title.clone(),
        artist: t.artist_name().to_string(),
    });
    PresenceDesired {
        enabled: ui.presence_enabled,
        invisible: ui.presence_invisible,
        share_activity: ui.presence_share_activity,
        low_resource: ui.low_resource_mode,
        window_minimized: st.window_minimized,
        endpoint: ui.presence_endpoint.clone(),
        install_id: st.config.install_id.clone(),
        display_name: st.user_display_name.clone(),
        avatar_url: st.user_avatar_url.clone(),
        activity,
    }
}

fn sync_presence_state(state: &Arc<Mutex<AppState>>) {
    let (svc, desired) = {
        let st = state.lock().unwrap();
        (st.presence.clone(), build_presence_desired(&st))
    };
    svc.update_desired(desired);
}

fn enforce_resource_limits(st: &mut AppState) {
    let low = st.config.ui.low_resource_mode;
    st.smart_cache.set_capacity(if low { 32 } else { 128 });
    let search_cap = if low { 8 } else { SEARCH_CACHE_MAX };
    while st.search_cache.len() > search_cap {
        if let Some(k) = st
            .search_cache
            .iter()
            .min_by_key(|(_, (t, _, _))| *t)
            .map(|(k, _)| k.clone())
        {
            st.search_cache.remove(&k);
        } else {
            break;
        }
    }
    if low && st.resolved_link_cache.len() > 24 {
        st.resolved_link_cache.clear();
    }
    if low {
        if let Ok(mut guard) = art_cache().lock() {
            while guard.0.len() > 12 {
                if let Some(old) = guard.0.pop_front() {
                    guard.1.remove(&old);
                } else {
                    break;
                }
            }
        }
    }
}

fn sync_discord_presence(state: &Arc<Mutex<AppState>>, snap: Option<&crate::audio::AudioState>) {
    let (discord, payload) = {
        let st = state.lock().unwrap();
        let audio_snap = snap.cloned().unwrap_or_else(|| st.audio.snapshot());
        let ui = &st.config.ui;
        let track = st.current_track.as_ref();
        let dur = track
            .map(|t| {
                if audio_snap.duration_secs > 1.0 {
                    audio_snap.duration_secs
                } else {
                    (t.duration as f32) / 1000.0
                }
            })
            .unwrap_or(0.0);
        let p = PresenceSnapshot {
            enabled: ui.discord_rpc,
            hide_paused: ui.discord_hide_paused,
            show_button: ui.discord_show_button,
            client_id: ui.discord_client_id.clone(),
            track_id: track.map(|t| t.id),
            title: track.map(|t| t.title.clone()).unwrap_or_default(),
            artist: track
                .map(|t| t.artist_name().to_string())
                .unwrap_or_else(|| "SoundCloud".to_string()),
            artwork_url: track.and_then(|t| t.best_artwork_url()),
            permalink_url: track.and_then(|t| t.permalink_url.clone()),
            is_playing: audio_snap.is_playing,
            is_loading: audio_snap.is_loading,
            position_secs: audio_snap.position_secs,
            duration_secs: dur,
        };
        (st.discord.clone(), p)
    };
    discord.update(payload);
}

fn push_event(proxy: &EventLoopProxy<UserEvent>, payload: serde_json::Value) {
    let js = format!("window.__RC_ON_EVENT__({});", payload);
    let _ = proxy.send_event(UserEvent::EvalJs(js));
}

fn parse_hex_rgb(hex: &str) -> (u8, u8, u8) {
    let h = hex.trim().trim_start_matches('#');
    if h.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&h[0..2], 16),
            u8::from_str_radix(&h[2..4], 16),
            u8::from_str_radix(&h[4..6], 16),
        ) {
            return (r, g, b);
        }
    }
    (20, 13, 10)
}

#[cfg(target_os = "windows")]
fn set_window_corners(window: &Window, round: bool) {
    let hwnd = HWND(window.hwnd() as _);
    let pref = if round { DWMWCP_ROUND } else { DWMWCP_DONOTROUND };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const _ as *const _,
            std::mem::size_of_val(&pref) as u32,
        );
    }
}

#[cfg(not(target_os = "windows"))]
fn set_window_corners(_window: &Window, _round: bool) {}

#[cfg(target_os = "windows")]
unsafe extern "system" fn frameless_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uid: usize,
    _data: usize,
) -> LRESULT {
    // Prevent tao's SetWindowFlags from re-adding WS_CAPTION when toggling maximize/minimize/topmost;
    // leaving WS_CAPTION set alongside DwmExtendFrameIntoClientArea(-1) makes Windows 11 DWM paint
    // native titlebar buttons on top of custom HTML window controls.
    if msg == WM_STYLECHANGING && wparam.0 == (GWL_STYLE.0 as usize) && lparam.0 != 0 {
        let ss = &mut *(lparam.0 as *mut STYLESTRUCT);
        ss.styleNew &= !WS_CAPTION.0;
    }

    let lres = DefSubclassProc(hwnd, msg, wparam, lparam);

    // Without WS_CAPTION, Windows defaults maximized ptMaxSize/ptMaxPosition to the full monitor
    // plus resize frame (-7,-7..+55px past rcWork) while tao's WM_NCCALCSIZE clips CR to rcWork,
    // leaving a blurred Acrylic non-client overhang below the player dock. Clamp maximize bounds
    // to the exact work area (minus tao's 1px auto-hide taskbar allowance) so WR == CR.
    if msg == WM_GETMINMAXINFO && lparam.0 != 0 {
        let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let mut work = mi.rcWork;
            let mon = mi.rcMonitor;
            for edge in [ABE_BOTTOM, ABE_LEFT, ABE_TOP, ABE_RIGHT] {
                let mut abd = APPBARDATA {
                    cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                    uEdge: edge,
                    ..Default::default()
                };
                if SHAppBarMessage(ABM_GETAUTOHIDEBAR, &mut abd) != 0 {
                    match edge {
                        ABE_BOTTOM => work.bottom -= 1,
                        ABE_LEFT => work.left += 1,
                        ABE_TOP => work.top += 1,
                        ABE_RIGHT => work.right -= 1,
                        _ => {}
                    }
                }
            }
            mmi.ptMaxPosition = POINT {
                x: work.left - mon.left,
                y: work.top - mon.top,
            };
            mmi.ptMaxSize = POINT {
                x: (work.right - work.left).max(1),
                y: (work.bottom - work.top).max(1),
            };
        }
    }

    lres
}

#[cfg(target_os = "windows")]
fn strip_ws_caption(window: &Window) {
    let hwnd = HWND(window.hwnd() as _);
    unsafe {
        let cur = GetWindowLongW(hwnd, GWL_STYLE);
        let next = cur & !(WS_CAPTION.0 as i32);
        if next != cur {
            SetWindowLongW(hwnd, GWL_STYLE, next);
            let _ = SetWindowPos(
                hwnd,
                HWND::default(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

#[cfg(target_os = "windows")]
fn install_frameless_mode(window: &Window) {
    let hwnd = HWND(window.hwnd() as _);
    unsafe {
        let _ = SetWindowSubclass(hwnd, Some(frameless_subclass_proc), 0x5243, 0);
    }
    strip_ws_caption(window);
}

#[cfg(target_os = "macos")]
fn install_frameless_mode(window: &Window) {
    window.set_has_shadow(true);
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn install_frameless_mode(_window: &Window) {}

#[cfg(target_os = "windows")]
fn extend_glass_frame(window: &Window) {
    let hwnd = HWND(window.hwnd() as _);
    let margins = MARGINS {
        cxLeftWidth: -1,
        cxRightWidth: -1,
        cyTopHeight: -1,
        cyBottomHeight: -1,
    };
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
    }
}

#[cfg(target_os = "windows")]
fn sync_webview_bounds(window: &Window, webview: &WebView) {
    if window.is_minimized() {
        return;
    }
    let hwnd = HWND(window.hwnd() as _);
    let mut rc = RECT::default();
    if unsafe { GetClientRect(hwnd, &mut rc) }.is_err() {
        return;
    }
    let cw = (rc.right - rc.left).max(0) as u32;
    let ch = (rc.bottom - rc.top).max(0) as u32;
    if cw == 0 || ch == 0 {
        return;
    }
    let _ = webview.set_bounds(wry::Rect {
        position: PhysicalPosition::new(0, 0).into(),
        size: PhysicalSize::new(cw, ch).into(),
    });
    // Also synchronize WRY_WEBVIEW immediately without SWP_ASYNCWINDOWPOS lag so rapid
    // minimize/maximize/stretch cycles cannot leave WebView2 clipped or offset.
    unsafe {
        if let Ok(wv_hwnd) =
            FindWindowExW(hwnd, HWND::default(), w!("WRY_WEBVIEW"), PCWSTR::null())
        {
            if !wv_hwnd.0.is_null() {
                let _ = SetWindowPos(
                    wv_hwnd,
                    HWND::default(),
                    0,
                    0,
                    cw as i32,
                    ch as i32,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn sync_webview_bounds(_window: &Window, _webview: &WebView) {}

fn effective_backdrop_mode(ui: &UiSettings) -> &str {
    if ui.low_resource_mode {
        "solid"
    } else {
        ui.backdrop_mode.as_str()
    }
}

#[cfg(target_os = "windows")]
fn apply_window_backdrop(window: &Window, ui: &UiSettings) {
    let _ = clear_acrylic(window);
    let _ = clear_mica(window);
    let _ = clear_blur(window);
    extend_glass_frame(window);

    let (r, g, b) = parse_hex_rgb(&ui.bg_hex);
    let alpha = ((ui.glass_opacity.clamp(0.25, 1.0) * 210.0) as u8).max(30);

    match effective_backdrop_mode(ui) {
        "acrylic" => {
            if apply_acrylic(window, Some((r, g, b, alpha))).is_err() {
                let _ = apply_blur(window, Some((r, g, b, alpha)));
            }
        }
        "mica" => {
            let _ = apply_mica(window, Some(true));
        }
        "blur" => {
            let _ = apply_blur(window, Some((r, g, b, alpha)));
        }
        _ => {}
    }
    window.set_always_on_top(ui.always_on_top);
}

#[cfg(target_os = "macos")]
fn apply_window_backdrop(window: &Window, ui: &UiSettings) {
    let _ = clear_vibrancy(window);
    let radius = Some(if window.is_maximized() {
        0.0
    } else {
        ui.corner_radius.clamp(4.0, 24.0) as f64
    });

    match effective_backdrop_mode(ui) {
        "acrylic" => {
            let _ = apply_vibrancy(
                window,
                NSVisualEffectMaterial::HudWindow,
                Some(NSVisualEffectState::Active),
                radius,
            );
        }
        "mica" => {
            let _ = apply_vibrancy(
                window,
                NSVisualEffectMaterial::UnderWindowBackground,
                None,
                radius,
            );
        }
        "blur" => {
            let _ = apply_vibrancy(window, NSVisualEffectMaterial::Sidebar, None, radius);
        }
        _ => {}
    }
    window.set_always_on_top(ui.always_on_top);
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
fn apply_window_backdrop(window: &Window, ui: &UiSettings) {
    window.set_always_on_top(ui.always_on_top);
}

#[cfg(target_os = "macos")]
fn init_app_menu() -> Option<Menu> {
    let menu = Menu::new();
    let app_menu = Submenu::new("RustCloud", true);
    let _ = app_menu.append_items(&[
        &PredefinedMenuItem::hide(None),
        &PredefinedMenuItem::hide_others(None),
        &PredefinedMenuItem::show_all(None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::quit(None),
    ]);
    let edit_menu = Submenu::new("Edit", true);
    let _ = edit_menu.append_items(&[
        &PredefinedMenuItem::undo(None),
        &PredefinedMenuItem::redo(None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::cut(None),
        &PredefinedMenuItem::copy(None),
        &PredefinedMenuItem::paste(None),
        &PredefinedMenuItem::select_all(None),
    ]);
    let _ = menu.append(&app_menu);
    let _ = menu.append(&edit_menu);
    menu.init_for_nsapp();
    Some(menu)
}

#[cfg(not(target_os = "macos"))]
fn init_app_menu() -> Option<()> {
    None
}

fn build_main_window<T>(event_loop: &EventLoop<T>, app_icon: Option<Icon>) -> Window {
    let builder = WindowBuilder::new()
        .with_title("RustCloud")
        .with_transparent(true)
        .with_inner_size(LogicalSize::new(1160.0, 760.0))
        .with_min_inner_size(LogicalSize::new(820.0, 540.0));

    #[cfg(target_os = "windows")]
    let builder = builder
        .with_window_icon(app_icon.clone())
        .with_taskbar_icon(app_icon)
        .with_decorations(false)
        .with_undecorated_shadow(false)
        .with_no_redirection_bitmap(true);

    #[cfg(target_os = "macos")]
    let builder = builder
        .with_window_icon(app_icon)
        .with_decorations(true)
        .with_resizable(true)
        .with_titlebar_transparent(true)
        .with_title_hidden(true)
        .with_titlebar_buttons_hidden(true)
        .with_fullsize_content_view(true)
        .with_has_shadow(true);

    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let builder = builder.with_window_icon(app_icon).with_decorations(false);

    builder.build(event_loop).expect("Failed to create window")
}

fn apply_webview_platform_args<'a>(builder: WebViewBuilder<'a>) -> WebViewBuilder<'a> {
    #[cfg(target_os = "windows")]
    {
        builder.with_additional_browser_args(WEBVIEW2_ARGS)
    }
    #[cfg(not(target_os = "windows"))]
    {
        builder
    }
}

fn is_allowed_artwork_url(raw_url: &str) -> bool {
    let Some(rest) = raw_url.trim().strip_prefix("https://") else {
        return false;
    };
    let Some(host) = rest.split('/').next() else {
        return false;
    };
    !host.is_empty()
        && host.ends_with(".sndcdn.com")
        && !host.starts_with('.')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

fn art_cache() -> &'static Mutex<(VecDeque<String>, HashMap<String, (String, Vec<u8>)>)> {
    static ART_CACHE: OnceLock<Mutex<(VecDeque<String>, HashMap<String, (String, Vec<u8>)>)>> =
        OnceLock::new();
    ART_CACHE.get_or_init(|| Mutex::new((VecDeque::new(), HashMap::new())))
}

fn fetch_cached_sndcdn_artwork(raw_url: &str) -> Option<(String, Vec<u8>)> {
    let trimmed = raw_url.trim();
    if !is_allowed_artwork_url(trimmed) {
        return None;
    }

    let cache = art_cache();

    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.1.get(trimmed) {
            return Some(hit.clone());
        }
    }

    static ART_CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    let client = ART_CLIENT.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(5))
            .user_agent("RustCloud/0.1.0")
            .build()
            .unwrap_or_else(|_| reqwest::blocking::Client::new())
    });

    let resp = client.get(trimmed).send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("image/jpeg")
        .to_string();
    if !ctype.starts_with("image/") {
        return None;
    }
    let bytes = resp.bytes().ok()?;
    if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
        return None;
    }
    let vec_bytes = bytes.to_vec();

    if let Ok(mut guard) = cache.lock() {
        if !guard.1.contains_key(trimmed) {
            if guard.0.len() >= 48 {
                if let Some(old) = guard.0.pop_front() {
                    guard.1.remove(&old);
                }
            }
            guard.0.push_back(trimmed.to_string());
            guard.1
                .insert(trimmed.to_string(), (ctype.clone(), vec_bytes.clone()));
        }
    }

    Some((ctype, vec_bytes))
}

fn backdrop_key(ui: &UiSettings) -> (String, String, u8, bool, i32) {
    let alpha = ((ui.glass_opacity.clamp(0.25, 1.0) * 210.0) as u8).max(30);
    // Coarse step (8) avoids DWM kernel re-compositing storms while dragging opacity slider
    let bucket = alpha / 8;
    (
        effective_backdrop_mode(ui).to_string(),
        ui.bg_hex.clone(),
        bucket,
        ui.always_on_top,
        ui.corner_radius.round() as i32,
    )
}

fn apply_window_backdrop_if_needed(
    window: &Window,
    ui: &UiSettings,
    last_key: &mut Option<(String, String, u8, bool, i32)>,
) {
    let k = backdrop_key(ui);
    if last_key.as_ref() != Some(&k) {
        *last_key = Some(k);
        apply_window_backdrop(window, ui);
    }
}

const SEARCH_CACHE_TTL_SECS: u64 = 300;
const SEARCH_CACHE_MAX: usize = 32;

fn spawn_parallel_search(
    state: Arc<Mutex<AppState>>,
    proxy: EventLoopProxy<UserEvent>,
    raw_query: String,
) {
    let trimmed = raw_query.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    let cache_key = trimmed.to_lowercase();

    let (my_seq, cached_hit, mut sc_base) = {
        let mut st = state.lock().unwrap();
        let seq = st.search_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let hit = st.search_cache.get(&cache_key).and_then(|(ts, tr, payload)| {
            if ts.elapsed() < Duration::from_secs(SEARCH_CACHE_TTL_SECS) {
                Some((Arc::clone(tr), payload.clone()))
            } else {
                None
            }
        });
        if let Some((ref tr_arc, _)) = hit {
            st.collections.insert("search".into(), Arc::clone(tr_arc));
        }
        (seq, hit, st.sc.clone())
    };

    if let Some((_tracks_arc, mut payload)) = cached_hit {
        payload["query"] = json!(trimmed);
        payload["partial"] = json!(false);
        push_event(&proxy, payload);
        push_event(&proxy, json!({ "type": "status", "text": "", "is_err": false }));
        return;
    }

    push_event(&proxy, json!({ "type": "status", "text": "Searching...", "is_err": false }));

    thread::spawn(move || {
        let seq_arc = { state.lock().unwrap().search_seq.clone() };
        if sc_base.client_id.as_deref().map(|s| s.trim().is_empty()).unwrap_or(true) {
            if let Ok(cid) = sc_base.ensure_client_id() {
                let mut st = state.lock().unwrap();
                st.sc.client_id = Some(cid.clone());
                st.config.client_id = Some(cid);
                st.config.save();
            }
        }
        if seq_arc.load(Ordering::SeqCst) != my_seq {
            return;
        }

        let q = &trimmed;
        let mut sc_t = sc_base.clone();
        let mut sc_u = sc_base.clone();
        let mut sc_p = sc_base.clone();
        let mut sc_a = sc_base;

        std::thread::scope(|scope| {
            let h_users = scope.spawn(|| sc_u.search_users(q, 14));
            let h_pls = scope.spawn(|| sc_p.search_playlists(q, 12));
            let h_albs = scope.spawn(|| sc_a.search_albums(q, 12));

            let tracks_res = sc_t.search_tracks(q, 25);
            let users_res = h_users.join().unwrap_or_else(|_| Ok(Vec::new()));

            if seq_arc.load(Ordering::SeqCst) != my_seq {
                return;
            }

            if tracks_res.is_err() && users_res.is_err() {
                let err = tracks_res
                    .err()
                    .or_else(|| users_res.err())
                    .unwrap_or_else(|| "Search failed".into());
                push_event(
                    &proxy,
                    json!({ "type": "search_error", "query": trimmed, "error": err }),
                );
                push_event(&proxy, json!({ "type": "status", "text": err, "is_err": true }));
                return;
            }

            let tracks = tracks_res.unwrap_or_default();
            let users = users_res.unwrap_or_default();
            let tracks_arc = Arc::new(tracks);
            let ui_tracks = serde_json::to_value(to_ui_tracks(&tracks_arc)).unwrap_or_else(|_| json!([]));
            let ui_users = serde_json::to_value(to_ui_users(&users)).unwrap_or_else(|_| json!([]));

            {
                let mut st = state.lock().unwrap();
                st.collections.insert("search".into(), Arc::clone(&tracks_arc));
            }

            // Stream tracks & artists immediately without waiting on heavy playlists/albums JSON
            if !h_pls.is_finished() || !h_albs.is_finished() {
                push_event(
                    &proxy,
                    json!({
                        "type": "search_results",
                        "query": trimmed,
                        "partial": true,
                        "tracks": ui_tracks,
                        "users": ui_users,
                        "playlists": [],
                        "albums": []
                    }),
                );
            }

            let playlists = h_pls.join().unwrap_or_else(|_| Ok(Vec::new())).unwrap_or_default();
            let albums = h_albs.join().unwrap_or_else(|_| Ok(Vec::new())).unwrap_or_default();

            let final_payload = json!({
                "type": "search_results",
                "query": trimmed,
                "partial": false,
                "tracks": ui_tracks,
                "users": ui_users,
                "playlists": to_ui_playlists_summary(&playlists),
                "albums": to_ui_playlists_summary(&albums)
            });

            {
                let mut st = state.lock().unwrap();
                if st.search_cache.len() >= SEARCH_CACHE_MAX {
                    if let Some(oldest_key) = st
                        .search_cache
                        .iter()
                        .min_by_key(|(_, (t, _, _))| *t)
                        .map(|(k, _)| k.clone())
                    {
                        st.search_cache.remove(&oldest_key);
                    }
                }
                st.search_cache.insert(
                    cache_key,
                    (Instant::now(), tracks_arc, final_payload.clone()),
                );
            }

            if seq_arc.load(Ordering::SeqCst) == my_seq {
                push_event(&proxy, final_payload);
                push_event(&proxy, json!({ "type": "status", "text": "", "is_err": false }));
            }
        });
    });
}

fn push_home_feed(
    mut sc: SoundCloudClient,
    state: Arc<Mutex<AppState>>,
    proxy: EventLoopProxy<UserEvent>,
    user_id: Option<u64>,
    seed_track_id: Option<u64>,
) {
    let feed = sc.get_home_feed(user_id, seed_track_id);
    let recent_tracks: Vec<Track> = feed.recently_played.iter().map(|e| e.track.clone()).collect();
    let recent_ui: Vec<serde_json::Value> = feed
        .recently_played
        .iter()
        .map(|e| {
            json!({
                "track": TrackUi::from(&e.track),
                "played_at": e.played_at,
                "context_title": e.context_title,
                "context_id": e.context_id,
                "context_urn": e.context_urn,
            })
        })
        .collect();
    let payload = json!({
        "type": "home_data",
        "more_like_tracks": to_ui_tracks(&feed.more_like_tracks),
        "more_like_playlists": to_ui_playlists_summary(&feed.more_like_playlists),
        "recently_played": recent_ui,
        "suggested_playlists": to_ui_playlists_summary(&feed.suggested_playlists),
        "new_tracks": to_ui_tracks(&feed.new_tracks),
        "artists_to_follow": to_ui_users(&feed.artists_to_follow),
    });
    {
        let mut st = state.lock().unwrap();
        st.collections.insert("home_more".into(), Arc::new(feed.more_like_tracks));
        st.collections.insert("home_recent".into(), Arc::new(recent_tracks));
        st.collections.insert("home_new".into(), Arc::new(feed.new_tracks.clone()));
        st.collections.insert("stream".into(), Arc::new(feed.new_tracks));
    }
    push_event(&proxy, payload);
}

fn spawn_open_playlist(
    mut sc: SoundCloudClient,
    state: Arc<Mutex<AppState>>,
    proxy: EventLoopProxy<UserEvent>,
    id: Option<u64>,
    urn: Option<String>,
) {
    push_event(&proxy, json!({ "type": "status", "text": "Loading playlist...", "is_err": false }));
    thread::spawn(move || match sc.get_playlist_any(id, urn.as_deref()) {
        Ok(pl) => {
            let pl_ui = PlaylistUi {
                id: pl.id,
                urn: pl.urn.as_deref(),
                title: &pl.title,
                artwork_url: pl.best_artwork(),
                creator: pl.user.as_ref().map(|u| u.username.as_str()),
                track_count: pl.track_count.or(Some(pl.tracks.len())),
                is_album: pl.is_album,
                tracks: Some(to_ui_tracks(&pl.tracks)),
            };
            push_event(&proxy, json!({ "type": "playlist_opened", "playlist": pl_ui }));
            state.lock().unwrap().collections.insert("playlist".into(), Arc::new(pl.tracks));
            push_event(&proxy, json!({ "type": "status", "text": "", "is_err": false }));
        }
        Err(err) => {
            push_event(&proxy, json!({ "type": "status", "text": err, "is_err": true }));
        }
    });
}

fn spawn_open_profile(
    mut sc: SoundCloudClient,
    state: Arc<Mutex<AppState>>,
    proxy: EventLoopProxy<UserEvent>,
    target_id: u64,
    is_self: bool,
) {
    push_event(&proxy, json!({ "type": "status", "text": "Loading profile...", "is_err": false }));
    thread::spawn(move || {
        let prof = if is_self {
            sc.get_me().ok().or_else(|| sc.get_user_profile(target_id).ok())
        } else {
            sc.get_user_profile(target_id).ok()
        };
        let popular = sc.get_user_toptracks(target_id, 30).unwrap_or_default();
        let tracks = sc.get_user_tracks(target_id, 40).unwrap_or_default();
        let playlists = sc.get_user_playlists_only(target_id, 30).unwrap_or_default();
        let albums = sc.get_user_albums(target_id, 30).unwrap_or_default();
        let reposts = sc.get_user_reposts(target_id, 30).unwrap_or_default();
        let followings = if is_self {
            sc.get_user_followings(target_id, 100).unwrap_or_default()
        } else {
            Vec::new()
        };
        {
            let mut st = state.lock().unwrap();
            st.collections.insert("artist_popular".into(), Arc::new(popular.clone()));
            st.collections.insert("artist".into(), Arc::new(tracks.clone()));
            st.collections.insert("artist_reposts".into(), Arc::new(reposts.clone()));
        }
        push_event(
            &proxy,
            json!({
                "type": "profile_loaded",
                "is_self": is_self,
                "profile": prof.as_ref().map(UserUi::from),
                "popular": to_ui_tracks(&popular),
                "tracks": to_ui_tracks(&tracks),
                "playlists": to_ui_playlists_summary(&playlists),
                "albums": to_ui_playlists_summary(&albums),
                "reposts": to_ui_tracks(&reposts),
                "followings": to_ui_users(&followings)
            }),
        );
        push_event(&proxy, json!({ "type": "status", "text": "", "is_err": false }));
    });
}

fn run_bootstrap(state: Arc<Mutex<AppState>>, proxy: EventLoopProxy<UserEvent>) {
    push_event(&proxy, json!({ "type": "status", "text": "Loading SoundCloud...", "is_err": false }));
    let (mut sc, has_token) = {
        let st = state.lock().unwrap();
        let has = st
            .config
            .oauth_token
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        (st.sc.clone(), has)
    };

    thread::spawn(move || {
        if let Ok(cid) = sc.ensure_client_id() {
            let mut st = state.lock().unwrap();
            st.sc.client_id = Some(cid.clone());
            st.config.client_id = Some(cid);
            st.config.save();
        }

        if has_token {
            match sc.get_me() {
                Ok(profile) => {
                    let uid = profile.id;
                    let urn = profile
                        .urn
                        .clone()
                        .unwrap_or_else(|| format!("soundcloud:users:{uid}"));
                    {
                        let mut st = state.lock().unwrap();
                        st.user_id = Some(uid);
                        st.user_urn = Some(urn);
                        st.user_display_name = Some(profile.display_name());
                        st.user_avatar_url = profile.avatar_url.clone();
                    }
                    sync_presence_state(&state);
                    push_event(&proxy, json!({ "type": "profile", "user": UserUi::from(&profile) }));

                    if let Ok(fids) = sc.get_user_followings_ids(uid) {
                        {
                            let mut st = state.lock().unwrap();
                            st.following_ids = fids.iter().copied().collect();
                        }
                        push_event(&proxy, json!({ "type": "following_ids", "ids": fids }));
                    }

                    if let Ok(pls) = sc.get_my_playlists(100) {
                        push_event(&proxy, json!({ "type": "playlists", "playlists": to_ui_playlists_summary(&pls) }));
                    }

                    let sc_base = sc.clone();
                    let mut seed_tid: Option<u64> = None;
                    let mut total_likes = 0usize;
                    let _ = sc.get_likes_paginated(uid, |page, is_first| {
                        if seed_tid.is_none() {
                            seed_tid = page.first().map(|t| t.id);
                        }
                        total_likes += page.len();
                        push_event(
                            &proxy,
                            json!({
                                "type": if is_first { "likes" } else { "likes_append" },
                                "tracks": to_ui_tracks(&page)
                            }),
                        );
                        {
                            let mut st = state.lock().unwrap();
                            if is_first {
                                st.liked_ids.clear();
                                for t in &page {
                                    st.liked_ids.insert(t.id);
                                }
                                st.collections.insert("likes".into(), Arc::new(page));
                            } else {
                                for t in &page {
                                    st.liked_ids.insert(t.id);
                                }
                                let entry = st
                                    .collections
                                    .entry("likes".into())
                                    .or_insert_with(|| Arc::new(Vec::new()));
                                Arc::make_mut(entry).extend(page);
                            }
                        }
                        if is_first {
                            let sc_home = sc_base.clone();
                            let st_home = Arc::clone(&state);
                            let px_home = proxy.clone();
                            let fseed = seed_tid;
                            thread::spawn(move || {
                                push_home_feed(sc_home, st_home, px_home, Some(uid), fseed);
                            });
                        }
                        push_event(
                            &proxy,
                            json!({
                                "type": "status",
                                "text": format!("Loaded {total_likes} likes..."),
                                "is_err": false
                            }),
                        );
                    });
                    if total_likes == 0 {
                        push_home_feed(sc.clone(), Arc::clone(&state), proxy.clone(), Some(uid), None);
                    }
                    spawn_notifications_fetch(sc.clone(), Arc::clone(&state), proxy.clone(), None, None);
                    spawn_conversations_fetch(sc, Arc::clone(&state), proxy.clone(), uid, None);
                    push_event(&proxy, json!({ "type": "status", "text": "", "is_err": false }));
                    return;
                }
                Err(err) => {
                    push_event(&proxy, json!({ "type": "auth_error", "message": err.clone() }));
                    push_event(&proxy, json!({ "type": "status", "text": err, "is_err": true }));
                    push_home_feed(sc, Arc::clone(&state), proxy.clone(), None, None);
                    return;
                }
            }
        }

        push_home_feed(sc, Arc::clone(&state), proxy.clone(), None, None);
        push_event(&proxy, json!({ "type": "status", "text": "", "is_err": false }));
    });
}

fn start_track_playback(
    state: Arc<Mutex<AppState>>,
    proxy: EventLoopProxy<UserEvent>,
    track: Track,
) {
    start_track_playback_with_mode(state, proxy, track, false);
}

fn peek_upcoming_track(st: &AppState) -> Option<Track> {
    if st.queue.is_empty() || st.repeat == "one" {
        return None;
    }
    let cur = st.queue_index?;
    if cur + 1 < st.queue.len() {
        Some(st.queue[cur + 1].clone())
    } else if st.repeat == "all" && !st.queue.is_empty() {
        Some(st.queue[0].clone())
    } else {
        None
    }
}

fn spawn_smart_crossfade_analysis(state: Arc<Mutex<AppState>>, proxy: EventLoopProxy<UserEvent>) {
    let (sc, cur_opt, next_opt, ui, audio_engine) = {
        let st = state.lock().unwrap();
        (
            st.sc.clone(),
            st.current_track.clone(),
            peek_upcoming_track(&st),
            st.config.ui.clone(),
            st.audio.clone(),
        )
    };
    if ui.crossfade_mode != "smart" {
        return;
    }
    let (Some(cur), Some(next)) = (cur_opt, next_opt) else {
        push_event(
            &proxy,
            json!({
                "type": "smart_crossfade_status",
                "status": "waiting",
                "summary": "Add another track to analyze upcoming transition"
            }),
        );
        return;
    };

    push_event(
        &proxy,
        json!({
            "type": "smart_crossfade_status",
            "status": "analyzing",
            "current_id": cur.id,
            "next_id": next.id,
            "next_title": next.title,
            "summary": format!("Analyzing transition -> {}...", next.title)
        }),
    );

    thread::spawn(move || {
        let opts = SmartCrossfadeOptions {
            check_bpm: ui.smart_crossfade_bpm,
            check_key: ui.smart_crossfade_key,
            vocal_aware_eq: ui.smart_crossfade_vocal_eq,
            low_resource_mode: ui.low_resource_mode,
        };
        let base_fade = ui.crossfade_secs.clamp(1.0, 12.0);

        let cur_cached = { state.lock().unwrap().smart_cache.get(cur.id).cloned() };
        let cur_feat = if let Some(mut c) = cur_cached {
            if !ui.low_resource_mode && c.outro_vocal_ratio.is_none() {
                if let Some((sr, tail_pcm)) = audio_engine.extract_pcm_window(cur.id, true, 12.0) {
                    let est = analyze_pcm_window(&tail_pcm, sr);
                    c = build_features_from_metadata(&cur, None, Some((est, true)));
                    state.lock().unwrap().smart_cache.insert(c.clone());
                }
            }
            c
        } else {
            let wf = if !ui.low_resource_mode {
                cur.waveform_url
                    .as_deref()
                    .and_then(|u| sc.fetch_waveform_peaks(u).ok())
            } else {
                None
            };
            let pcm_est = if !ui.low_resource_mode {
                audio_engine
                    .extract_pcm_window(cur.id, false, 12.0)
                    .map(|(sr, pcm)| (analyze_pcm_window(&pcm, sr), false))
            } else {
                None
            };
            let feat = build_features_from_metadata(&cur, wf.as_deref(), pcm_est);
            state.lock().unwrap().smart_cache.insert(feat.clone());
            feat
        };

        let next_cached = { state.lock().unwrap().smart_cache.get(next.id).cloned() };
        let next_feat = if let Some(n) = next_cached {
            n
        } else {
            // In Low Resource Mode we avoid network/DSP on upcoming tracks unless already cached
            let wf = if !ui.low_resource_mode {
                next.waveform_url
                    .as_deref()
                    .and_then(|u| sc.fetch_waveform_peaks(u).ok())
            } else {
                None
            };
            let feat = build_features_from_metadata(&next, wf.as_deref(), None);
            state.lock().unwrap().smart_cache.insert(feat.clone());
            feat
        };

        let plan = evaluate_compatibility(&cur_feat, &next_feat, base_fade, opts);
        {
            let mut st = state.lock().unwrap();
            st.last_smart_plan = Some((cur.id, next.id, plan.clone()));
        }
        push_event(
            &proxy,
            json!({
                "type": "smart_crossfade_status",
                "status": "ready",
                "current_id": cur.id,
                "next_id": next.id,
                "next_title": next.title,
                "plan": plan
            }),
        );
    });
}

fn start_track_playback_with_mode(
    state: Arc<Mutex<AppState>>,
    proxy: EventLoopProxy<UserEvent>,
    track: Track,
    is_auto_crossfade: bool,
) {
    let tid = track.id;
    let expected_duration_secs = (track.duration as f32) / 1000.0;
    let (mut sc, fade_secs, mix_style) = {
        let mut st = state.lock().unwrap();
        let was_playing = st.audio.snapshot().is_playing;
        let same_track = st.current_track.as_ref().map(|t| t.id) == Some(tid);
        let prev_id = st.current_track.as_ref().map(|t| t.id);
        let mode = st.config.ui.crossfade_mode.as_str();
        let (xf_secs, style) = if mode != "off" && st.config.ui.crossfade_enabled && !same_track {
            let base = st.config.ui.crossfade_secs.clamp(0.5, 12.0);
            if is_auto_crossfade {
                if mode == "smart" {
                    if let Some((from_id, to_id, ref plan)) = st.last_smart_plan {
                        if Some(from_id) == prev_id && to_id == tid {
                            (plan.recommended_fade_secs, plan.mix_style)
                        } else {
                            (base, CrossfadeMixStyle::Standard)
                        }
                    } else {
                        (base, CrossfadeMixStyle::Standard)
                    }
                } else {
                    (base, CrossfadeMixStyle::Standard)
                }
            } else if st.config.ui.crossfade_on_skip && was_playing {
                (base.min(0.85), CrossfadeMixStyle::Standard)
            } else {
                (0.0, CrossfadeMixStyle::Standard)
            }
        } else {
            (0.0, CrossfadeMixStyle::Standard)
        };
        st.current_track = Some(track.clone());
        if xf_secs <= 0.02 {
            // Stop prior track immediately when crossfade is disabled or inapplicable
            st.audio.send(AudioCommand::Stop);
        }
        (st.sc.clone(), xf_secs, style)
    };
    push_event(&proxy, json!({ "type": "track_started", "track": TrackUi::from(&track) }));
    sync_discord_presence(&state, None);
    sync_presence_state(&state);
    spawn_smart_crossfade_analysis(Arc::clone(&state), proxy.clone());
    if !is_auto_crossfade {
        push_event(&proxy, json!({ "type": "status", "text": "Buffering stream...", "is_err": false }));
    }

    thread::spawn(move || match sc.resolve_track_audio(&track) {
        Ok(resolved) => {
            let st = state.lock().unwrap();
            if st.current_track.as_ref().map(|t| t.id) == Some(tid) {
                st.audio.send(AudioCommand::LoadAndPlay {
                    track_id: tid,
                    resolved,
                    expected_duration_secs,
                    fade_secs,
                    mix_style,
                });
                push_event(&proxy, json!({ "type": "status", "text": "", "is_err": false }));
            }
        }
        Err(err) => {
            push_event(&proxy, json!({ "type": "status", "text": err, "is_err": true }));
        }
    });
}

fn play_next_track(state: Arc<Mutex<AppState>>, proxy: EventLoopProxy<UserEvent>, auto: bool) {
    play_next_track_with_mode(state, proxy, auto, false);
}

fn play_next_track_with_mode(
    state: Arc<Mutex<AppState>>,
    proxy: EventLoopProxy<UserEvent>,
    auto: bool,
    is_auto_crossfade: bool,
) {
    let next_track = {
        let mut st = state.lock().unwrap();
        if st.queue.is_empty() {
            return;
        }
        if auto && st.repeat == "one" {
            if is_auto_crossfade {
                None
            } else {
                st.current_track.clone()
            }
        } else {
            let len = st.queue.len();
            let idx = if st.shuffle && len > 1 {
                let cur = st.queue_index.unwrap_or(0);
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.subsec_nanos() as usize)
                    .unwrap_or(1);
                let mut c = nanos % len;
                if c == cur {
                    c = (c + 1) % len;
                }
                Some(c)
            } else if let Some(cur) = st.queue_index {
                if cur + 1 < len {
                    Some(cur + 1)
                } else if st.repeat == "all" || !auto {
                    Some(0)
                } else {
                    None
                }
            } else {
                Some(0)
            };
            idx.map(|i| {
                st.queue_index = Some(i);
                st.queue[i].clone()
            })
        }
    };
    if let Some(t) = next_track {
        start_track_playback_with_mode(state, proxy, t, is_auto_crossfade);
    }
}

fn push_audio_devices(state: &Arc<Mutex<AppState>>, proxy: &EventLoopProxy<UserEvent>) {
    let st_arc = Arc::clone(state);
    let px = proxy.clone();
    thread::spawn(move || {
        let devices = list_output_devices();
        let (selected, active) = {
            let st = st_arc.lock().unwrap();
            (st.config.output_device.clone(), st.audio.snapshot().active_device)
        };
        push_event(
            &px,
            json!({
                "type": "audio_devices",
                "devices": devices,
                "selected": selected,
                "active": active
            }),
        );
    });
}

fn extract_sc_urls(text: &str) -> Vec<String> {
    let Ok(re) = regex::Regex::new(r#"(?:https?://)?(?:on\.|www\.|m\.)?soundcloud\.com/[^\s<>"']+"#) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for m in re.find_iter(text) {
        let clean = m
            .as_str()
            .trim_end_matches(&[')', ']', ',', '.', ';', '"', '\''][..])
            .to_string();
        if !out.contains(&clean) {
            out.push(clean);
        }
    }
    out
}

fn spawn_notifications_fetch(
    mut sc: SoundCloudClient,
    state: Arc<Mutex<AppState>>,
    proxy: EventLoopProxy<UserEvent>,
    filter: Option<String>,
    next_href: Option<String>,
) {
    thread::spawn(move || {
        let filter_key = filter.clone().unwrap_or_else(|| "all".into());
        let is_append = next_href.is_some();
        match sc.get_activities(filter.as_deref(), next_href.as_deref(), 30) {
            Ok(page) => {
                let last_seen = {
                    let st = state.lock().unwrap();
                    st.config.last_seen_activity_at.clone()
                };
                push_event(
                    &proxy,
                    json!({
                        "type": "notifications_loaded",
                        "filter": filter_key,
                        "append": is_append,
                        "items": to_ui_activities(&page.items),
                        "next_href": page.next_href,
                        "last_seen_at": last_seen
                    }),
                );
            }
            Err(err) => {
                push_event(
                    &proxy,
                    json!({
                        "type": "notifications_error",
                        "filter": filter_key,
                        "error": err
                    }),
                );
            }
        }
    });
}

fn spawn_conversations_fetch(
    mut sc: SoundCloudClient,
    _state: Arc<Mutex<AppState>>,
    proxy: EventLoopProxy<UserEvent>,
    uid: u64,
    next_href: Option<String>,
) {
    thread::spawn(move || {
        let is_append = next_href.is_some();
        match sc.get_conversations(uid, next_href.as_deref(), 30) {
            Ok(page) => {
                let unread_ids = sc.get_unread_conversation_ids(uid).unwrap_or_default();
                push_event(
                    &proxy,
                    json!({
                        "type": "conversations_loaded",
                        "append": is_append,
                        "conversations": to_ui_conversations(&page.items, uid),
                        "unread_ids": unread_ids,
                        "next_href": page.next_href
                    }),
                );
            }
            Err(err) => {
                push_event(
                    &proxy,
                    json!({
                        "type": "conversations_error",
                        "error": err
                    }),
                );
            }
        }
    });
}

fn spawn_resolve_chat_links(
    mut sc: SoundCloudClient,
    state: Arc<Mutex<AppState>>,
    proxy: EventLoopProxy<UserEvent>,
    urls: Vec<String>,
) {
    if urls.is_empty() {
        return;
    }
    thread::spawn(move || {
        let mut results = serde_json::Map::new();
        let mut pending = Vec::new();
        {
            let st = state.lock().unwrap();
            for u in urls {
                if let Some(cached) = st.resolved_link_cache.get(&u) {
                    results.insert(u, cached.clone());
                } else {
                    pending.push(u);
                }
            }
        }
        if !results.is_empty() {
            push_event(
                &proxy,
                json!({ "type": "chat_links_resolved", "links": results }),
            );
            results = serde_json::Map::new();
        }
        // Resolve direct soundcloud.com URLs first so visible track embeds pop in immediately
        pending.sort_by_key(|u| if u.contains("on.soundcloud.com/") { 1 } else { 0 });
        for u in pending.into_iter().take(24) {
            let entry = match sc.resolve_soundcloud_url(&u) {
                Ok(ResolvedEntity::Track(track)) => {
                    json!({ "kind": "track", "track": TrackUi::from(&track) })
                }
                Ok(ResolvedEntity::Playlist(pl)) => {
                    let sum = to_ui_playlists_summary(std::slice::from_ref(&pl));
                    json!({ "kind": "playlist", "playlist": sum.into_iter().next() })
                }
                Err(_) => json!({ "kind": "none" }),
            };
            let push_now = entry.get("kind").and_then(|k| k.as_str()) != Some("none");
            state
                .lock()
                .unwrap()
                .resolved_link_cache
                .insert(u.clone(), entry.clone());
            results.insert(u, entry);
            if push_now || results.len() >= 3 {
                push_event(
                    &proxy,
                    json!({ "type": "chat_links_resolved", "links": results }),
                );
                results = serde_json::Map::new();
            }
        }
        if !results.is_empty() {
            push_event(
                &proxy,
                json!({ "type": "chat_links_resolved", "links": results }),
            );
        }
    });
}

fn build_sc_popup(
    el_target: &EventLoopWindowTarget<UserEvent>,
    app_icon: &Option<Icon>,
    title: &str,
    url: &str,
    width: f64,
    height: f64,
) -> Option<(WindowId, WebView, Window, WebContext)> {
    let builder = WindowBuilder::new()
        .with_title(title)
        .with_window_icon(app_icon.clone())
        .with_inner_size(LogicalSize::new(width, height));
    #[cfg(target_os = "windows")]
    let builder = builder.with_taskbar_icon(app_icon.clone());
    let win = builder.build(el_target).ok()?;
    let mut web_ctx = WebContext::new(AppConfig::webview_data_dir());
    let wv = apply_webview_platform_args(WebViewBuilder::with_web_context(&mut web_ctx))
        .with_url(url)
        .build(&win)
        .ok()?;
    Some((win.id(), wv, win, web_ctx))
}

fn prepare_app_exit(state: &Arc<Mutex<AppState>>, relaunch_after: bool) -> Result<(), String> {
    let (maybe_installer, presence_svc) = {
        let st = state.lock().unwrap();
        st.config.save();
        st.discord.shutdown();
        let inst = if st.update_launched {
            None
        } else if relaunch_after || st.config.ui.auto_update_mode == "auto" {
            st.updater.ready_installer_path()
        } else {
            None
        };
        (inst, st.presence.clone())
    };
    presence_svc.shutdown_and_leave();
    if let Some(path) = maybe_installer {
        crate::updater::apply_downloaded_update(&path, relaunch_after)?;
        state.lock().unwrap().update_launched = true;
    }
    thread::sleep(Duration::from_millis(60));
    Ok(())
}

fn main() {
    let config = AppConfig::load();
    let sc = SoundCloudClient::new(config.client_id.clone(), config.oauth_token.clone());
    let audio = AudioEngine::new(
        config.eq.clone(),
        config.volume,
        config.output_device.clone(),
    );
    let initial_ui = config.ui.clone();
    audio.send(AudioCommand::ConfigureCrossfade {
        enabled: initial_ui.crossfade_enabled,
        secs: initial_ui.crossfade_secs,
        curve: initial_ui.crossfade_curve.clone(),
    });
    let updater = UpdaterHandle::new(&initial_ui.update_repo);

    let (save_tx, save_rx) = crossbeam_channel::unbounded::<AppConfig>();
    thread::spawn(move || {
        while let Ok(mut latest) = save_rx.recv() {
            thread::sleep(Duration::from_millis(350));
            while let Ok(newer) = save_rx.try_recv() {
                latest = newer;
            }
            latest.save();
        }
    });

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let _app_menu = init_app_menu();
    let proxy = event_loop.create_proxy();

    let presence_init = PresenceDesired {
        enabled: initial_ui.presence_enabled,
        invisible: initial_ui.presence_invisible,
        share_activity: initial_ui.presence_share_activity,
        low_resource: initial_ui.low_resource_mode,
        window_minimized: false,
        endpoint: initial_ui.presence_endpoint.clone(),
        install_id: config.install_id.clone(),
        display_name: None,
        avatar_url: None,
        activity: None,
    };
    let presence = PresenceService::start(proxy.clone(), presence_init);

    let state = Arc::new(Mutex::new(AppState {
        config,
        sc,
        audio,
        discord: DiscordPresence::start(),
        presence,
        updater,
        collections: std::collections::HashMap::new(),
        queue: Arc::new(Vec::new()),
        queue_index: None,
        current_track: None,
        liked_ids: std::collections::HashSet::new(),
        following_ids: std::collections::HashSet::new(),
        resolved_link_cache: HashMap::new(),
        search_seq: Arc::new(AtomicU64::new(0)),
        search_cache: HashMap::new(),
        smart_cache: SmartCrossfadeCache::new(if initial_ui.low_resource_mode { 32 } else { 128 }),
        last_smart_plan: None,
        user_id: None,
        user_urn: None,
        user_display_name: None,
        user_avatar_url: None,
        shuffle: false,
        repeat: "off".into(),
        window_minimized: false,
        update_launched: false,
    }));

    let app_icon = Icon::from_rgba(include_bytes!("../assets/icon_64.rgba").to_vec(), 64, 64).ok();
    let window = build_main_window(&event_loop, app_icon.clone());

    install_frameless_mode(&window);
    apply_window_backdrop(&window, &initial_ui);
    let mut last_backdrop = Some(backdrop_key(&initial_ui));
    set_window_corners(&window, true);

    let ipc_proxy = proxy.clone();
    let mut main_web_ctx = WebContext::new(AppConfig::webview_data_dir());
    let main_wv_builder = apply_webview_platform_args(WebViewBuilder::with_web_context(&mut main_web_ctx))
        .with_transparent(true)
        .with_background_color((0, 0, 0, 0))
        .with_custom_protocol("rustcloud".into(), |_wv_id, req| {
            let uri = req.uri();
            if uri.path() == "/art" {
                if let Some(q) = uri.query() {
                    for pair in q.split('&') {
                        if let Some(raw_val) = pair.strip_prefix("u=") {
                            if let Ok(decoded) = urlencoding::decode(raw_val) {
                                if let Some((ctype, bytes)) = fetch_cached_sndcdn_artwork(&decoded) {
                                    return wry::http::Response::builder()
                                        .header("Content-Type", ctype)
                                        .header("Access-Control-Allow-Origin", "*")
                                        .header("Cache-Control", "public, max-age=86400")
                                        .body(std::borrow::Cow::Owned(bytes))
                                        .unwrap();
                                }
                            }
                        }
                    }
                }
                return wry::http::Response::builder()
                    .status(404)
                    .header("Access-Control-Allow-Origin", "*")
                    .body(std::borrow::Cow::Borrowed(&[][..]))
                    .unwrap();
            }
            wry::http::Response::builder()
                .header("Content-Type", "text/html; charset=utf-8")
                .body(std::borrow::Cow::Borrowed(include_str!("ui.html").as_bytes()))
                .unwrap()
        })
        .with_url("rustcloud://localhost/")
        .with_ipc_handler(move |req| {
            let _ = ipc_proxy.send_event(UserEvent::IpcRaw(req.into_body()));
        });
    let webview = main_wv_builder
        .build(&window)
        .expect("Failed to build WebView");

    // Background audio & cookie polling ticker
    let tick_proxy = proxy.clone();
    thread::spawn(move || loop {
        thread::sleep(Duration::from_millis(120));
        let _ = tick_proxy.send_event(UserEvent::AudioTick);
        let _ = tick_proxy.send_event(UserEvent::CheckLoginCookie);
    });

    let main_id = window.id();
    let mut login_popup: Option<(WindowId, WebView, Window, WebContext)> = None;
    let mut sc_web_popup: Option<(WindowId, WebView, Window, WebContext, Option<String>)> = None;
    let mut cookie_ticks = 0u32;
    let mut last_maximized = window.is_maximized();
    let mut last_active_device = String::new();
    let mut last_tick_key: Option<(bool, bool, u32, u32)> = None;
    let mut startup_update_checked = false;

    event_loop.run(move |event, el_target, control_flow| {
        let _keep_web_ctx = &main_web_ctx;
        let _keep_app_menu = &_app_menu;
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                window_id,
                event: WindowEvent::Resized(new_size),
                ..
            } => {
                if window_id == main_id && new_size.width > 0 && new_size.height > 0 {
                    sync_webview_bounds(&window, &webview);
                    let max_now = window.is_maximized();
                    if max_now != last_maximized {
                        last_maximized = max_now;
                        set_window_corners(&window, !max_now);
                        if cfg!(target_os = "macos") {
                            let ui_now = state.lock().unwrap().config.ui.clone();
                            apply_window_backdrop(&window, &ui_now);
                        }
                        push_event(&proxy, json!({ "type": "maximized_state", "value": max_now }));
                    }
                }
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::Moved(_),
                ..
            } => {
                if window_id == main_id && !window.is_minimized() {
                    sync_webview_bounds(&window, &webview);
                }
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::Focused(true),
                ..
            } => {
                if window_id == main_id && !window.is_minimized() {
                    sync_webview_bounds(&window, &webview);
                }
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } => {
                if window_id == main_id {
                    let _ = prepare_app_exit(&state, false);
                    *control_flow = ControlFlow::Exit;
                } else if login_popup.as_ref().map(|(id, _, _, _)| *id) == Some(window_id) {
                    login_popup = None;
                } else if sc_web_popup.as_ref().map(|(id, _, _, _, _)| *id) == Some(window_id) {
                    let refresh_kind = if let Some((_, wv, _, _, kind)) = sc_web_popup.take() {
                        if let Ok(cookies) = wv.cookies_for_url("https://soundcloud.com") {
                            if let Some(tok) = cookies.iter().find(|c| c.name() == "oauth_token") {
                                let val = tok.value().to_string();
                                if !val.trim().is_empty() {
                                    let mut st = state.lock().unwrap();
                                    if st.config.oauth_token.as_deref() != Some(val.as_str()) {
                                        st.config.oauth_token = Some(val.clone());
                                        st.sc.oauth_token = Some(val);
                                        st.config.save();
                                    }
                                }
                            }
                        }
                        kind
                    } else {
                        None
                    };
                    match refresh_kind.as_deref() {
                        Some("follow") => {
                            let (mut sc, uid) = {
                                let st = state.lock().unwrap();
                                (st.sc.clone(), st.user_id)
                            };
                            if let Some(uid) = uid {
                                let st_arc = Arc::clone(&state);
                                let p = proxy.clone();
                                thread::spawn(move || {
                                    if let Ok(fids) = sc.get_user_followings_ids(uid) {
                                        {
                                            let mut st = st_arc.lock().unwrap();
                                            st.following_ids = fids.iter().copied().collect();
                                        }
                                        push_event(&p, json!({ "type": "following_ids", "ids": fids }));
                                    }
                                    push_event(&p, json!({ "type": "follow_sync_done" }));
                                });
                            }
                        }
                        Some("messages") => {
                            let (sc, uid) = {
                                let st = state.lock().unwrap();
                                (st.sc.clone(), st.user_id)
                            };
                            if let Some(uid) = uid {
                                spawn_conversations_fetch(sc, Arc::clone(&state), proxy.clone(), uid, None);
                            }
                            push_event(&proxy, json!({ "type": "refresh_active_chat" }));
                        }
                        Some("likes") => {
                            let (mut sc, uid) = {
                                let st = state.lock().unwrap();
                                (st.sc.clone(), st.user_id)
                            };
                            if let Some(uid) = uid {
                                let st_arc = Arc::clone(&state);
                                let p = proxy.clone();
                                thread::spawn(move || {
                                    let _ = sc.get_likes_paginated(uid, |page, is_first| {
                                        push_event(
                                            &p,
                                            json!({
                                                "type": if is_first { "likes" } else { "likes_append" },
                                                "tracks": to_ui_tracks(&page)
                                            }),
                                        );
                                        let mut st = st_arc.lock().unwrap();
                                        if is_first {
                                            st.liked_ids.clear();
                                            for t in &page {
                                                st.liked_ids.insert(t.id);
                                            }
                                            st.collections.insert("likes".into(), Arc::new(page));
                                        } else {
                                            for t in &page {
                                                st.liked_ids.insert(t.id);
                                            }
                                            let entry = st
                                                .collections
                                                .entry("likes".into())
                                                .or_insert_with(|| Arc::new(Vec::new()));
                                            Arc::make_mut(entry).extend(page);
                                        }
                                    });
                                    push_event(&p, json!({ "type": "like_sync_done" }));
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            Event::UserEvent(uev) => match uev {
                UserEvent::EvalJs(js) => {
                    let _ = webview.evaluate_script(&js);
                }
                UserEvent::AudioTick => {
                    let is_min_now = window.is_minimized();
                    let (snap, cur_id, low_res, min_changed) = {
                        let mut st = state.lock().unwrap();
                        let changed = st.window_minimized != is_min_now;
                        if changed {
                            st.window_minimized = is_min_now;
                        }
                        (
                            st.audio.snapshot(),
                            st.current_track.as_ref().map(|t| t.id),
                            st.config.ui.low_resource_mode,
                            changed,
                        )
                    };
                    if min_changed {
                        sync_presence_state(&state);
                        push_event(&proxy, json!({ "type": "window_minimized", "value": is_min_now }));
                    }
                    if let Some(fid) = snap.finished_track_id {
                        if cur_id == Some(fid) {
                            state.lock().unwrap().audio.clear_finished();
                            play_next_track(Arc::clone(&state), proxy.clone(), true);
                        }
                    } else if let Some(xf_id) = snap.crossfade_next_track_id {
                        if cur_id == Some(xf_id) {
                            state.lock().unwrap().audio.clear_crossfade();
                            play_next_track_with_mode(Arc::clone(&state), proxy.clone(), true, true);
                        }
                    }
                    if let Some(err) = &snap.error {
                        push_event(&proxy, json!({ "type": "status", "text": err, "is_err": true }));
                    }
                    if !snap.active_device.is_empty() && snap.active_device != last_active_device {
                        last_active_device = snap.active_device.clone();
                        push_audio_devices(&state, &proxy);
                    }
                    let quant = if low_res { 2.0 } else { 10.0 };
                    let tick_key = (
                        snap.is_playing,
                        snap.is_loading,
                        (snap.position_secs * quant) as u32,
                        (snap.duration_secs * 10.0) as u32,
                    );
                    if Some(tick_key) != last_tick_key {
                        last_tick_key = Some(tick_key);
                        sync_discord_presence(&state, Some(&snap));
                        if !is_min_now {
                            let payload = json!({
                                "type": "audio_tick",
                                "audio": {
                                    "is_playing": snap.is_playing,
                                    "is_loading": snap.is_loading,
                                    "position_secs": snap.position_secs,
                                    "duration_secs": snap.duration_secs
                                }
                            });
                            let _ = webview.evaluate_script(&format!("window.__RC_ON_EVENT__({});", payload));
                        }
                    }
                }
                UserEvent::CheckLoginCookie => {
                    if login_popup.is_some() {
                        cookie_ticks = cookie_ticks.wrapping_add(1);
                        if cookie_ticks % 6 == 0 {
                            if let Some((_, ref l_wv, ref _w, _)) = login_popup {
                                if let Ok(cookies) = l_wv.cookies_for_url("https://soundcloud.com") {
                                    if let Some(tok) = cookies.iter().find(|c| c.name() == "oauth_token") {
                                        let val = tok.value().to_string();
                                        if !val.trim().is_empty() {
                                            {
                                                let mut st = state.lock().unwrap();
                                                st.config.oauth_token = Some(val.clone());
                                                st.sc.oauth_token = Some(val);
                                                st.config.save();
                                            }
                                            login_popup = None;
                                            run_bootstrap(Arc::clone(&state), proxy.clone());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                UserEvent::IpcRaw(raw) => {
                    let Ok(cmd) = serde_json::from_str::<IpcCmd>(&raw) else {
                        return;
                    };
                    match cmd {
                        IpcCmd::Ready => {
                            let (cfg_payload, upd_payload, pres_snap, upd_handle, repo, mode) = {
                                let st = state.lock().unwrap();
                                let snap = st.updater.snapshot();
                                let mut upd_val = serde_json::to_value(&snap).unwrap_or_else(|_| json!({}));
                                if let Some(obj) = upd_val.as_object_mut() {
                                    obj.insert("type".into(), json!("update_state"));
                                }
                                let p_snap = st.presence.snapshot();
                                let mut p_val = serde_json::to_value(&p_snap).unwrap_or_else(|_| json!({}));
                                if let Some(obj) = p_val.as_object_mut() {
                                    obj.insert("type".into(), json!("presence_state"));
                                }
                                (
                                    json!({
                                        "type": "init_config",
                                        "ui": st.config.ui,
                                        "eq": st.config.eq,
                                        "volume": st.config.volume,
                                        "app_version": crate::updater::CURRENT_VERSION,
                                        "installed_fonts": enumerate_installed_fonts(),
                                        "app_rss_mb": get_process_memory_mb()
                                    }),
                                    upd_val,
                                    p_val,
                                    st.updater.clone(),
                                    st.config.ui.update_repo.clone(),
                                    st.config.ui.auto_update_mode.clone(),
                                )
                            };
                            push_event(&proxy, cfg_payload);
                            push_event(&proxy, upd_payload);
                            push_event(&proxy, pres_snap);
                            push_audio_devices(&state, &proxy);
                            run_bootstrap(Arc::clone(&state), proxy.clone());
                            if !startup_update_checked {
                                startup_update_checked = true;
                                if mode != "off" && crate::updater::effective_repo(&repo).is_some() {
                                    let p = proxy.clone();
                                    let auto_dl = mode == "auto";
                                    thread::spawn(move || {
                                        thread::sleep(Duration::from_secs(3));
                                        upd_handle.spawn_check_and_maybe_download(repo, auto_dl, false, p);
                                    });
                                }
                            }
                        }
                        IpcCmd::WinDrag => {
                            let _ = window.drag_window();
                        }
                        IpcCmd::WinMinimize => {
                            window.set_minimized(true);
                        }
                        IpcCmd::WinMaximize => {
                            let next_max = !window.is_maximized();
                            set_window_corners(&window, !next_max);
                            window.set_maximized(next_max);
                            last_maximized = next_max;
                            if cfg!(target_os = "macos") {
                                let ui_now = state.lock().unwrap().config.ui.clone();
                                apply_window_backdrop(&window, &ui_now);
                            }
                            sync_webview_bounds(&window, &webview);
                            push_event(&proxy, json!({ "type": "maximized_state", "value": next_max }));
                        }
                        IpcCmd::WinResize { dir } => {
                            if !window.is_maximized() {
                                let rd = match dir.as_str() {
                                    "n" => Some(ResizeDirection::North),
                                    "s" => Some(ResizeDirection::South),
                                    "e" => Some(ResizeDirection::East),
                                    "w" => Some(ResizeDirection::West),
                                    "ne" => Some(ResizeDirection::NorthEast),
                                    "nw" => Some(ResizeDirection::NorthWest),
                                    "se" => Some(ResizeDirection::SouthEast),
                                    "sw" => Some(ResizeDirection::SouthWest),
                                    _ => None,
                                };
                                if let Some(d) = rd {
                                    let _ = window.drag_resize_window(d);
                                }
                            }
                        }
                        IpcCmd::WinClose => {
                            let _ = prepare_app_exit(&state, false);
                            *control_flow = ControlFlow::Exit;
                        }
                        IpcCmd::Bootstrap => {
                            run_bootstrap(Arc::clone(&state), proxy.clone());
                        }
                        IpcCmd::LoadHome => {
                            let (sc, uid, seed_tid) = {
                                let st = state.lock().unwrap();
                                let seed = st
                                    .collections
                                    .get("likes")
                                    .and_then(|v| v.first().map(|t| t.id));
                                (st.sc.clone(), st.user_id, seed)
                            };
                            let st_arc = Arc::clone(&state);
                            let p = proxy.clone();
                            push_event(&p, json!({ "type": "status", "text": "Refreshing Home...", "is_err": false }));
                            thread::spawn(move || {
                                push_home_feed(sc, st_arc, p.clone(), uid, seed_tid);
                                push_event(&p, json!({ "type": "status", "text": "", "is_err": false }));
                            });
                        }
                        IpcCmd::Search { query } | IpcCmd::SearchAll { query } => {
                            spawn_parallel_search(Arc::clone(&state), proxy.clone(), query);
                        }
                        IpcCmd::OpenPlaylist { id } => {
                            let sc = state.lock().unwrap().sc.clone();
                            spawn_open_playlist(sc, Arc::clone(&state), proxy.clone(), Some(id), None);
                        }
                        IpcCmd::OpenPlaylistRef { id, urn } => {
                            let sc = state.lock().unwrap().sc.clone();
                            spawn_open_playlist(sc, Arc::clone(&state), proxy.clone(), id, urn);
                        }
                        IpcCmd::OpenArtist { id } => {
                            let (sc, self_uid) = {
                                let st = state.lock().unwrap();
                                (st.sc.clone(), st.user_id)
                            };
                            spawn_open_profile(sc, Arc::clone(&state), proxy.clone(), id, self_uid == Some(id));
                        }
                        IpcCmd::OpenProfile { id, is_self } => {
                            let (sc, self_uid) = {
                                let st = state.lock().unwrap();
                                (st.sc.clone(), st.user_id)
                            };
                            let target_id = if is_self { self_uid.unwrap_or(id) } else { id };
                            if target_id == 0 {
                                return;
                            }
                            spawn_open_profile(sc, Arc::clone(&state), proxy.clone(), target_id, self_uid == Some(target_id));
                        }
                        IpcCmd::ToggleFollow { user_id } => {
                            let (mut sc, target_follow) = {
                                let st = state.lock().unwrap();
                                (st.sc.clone(), !st.following_ids.contains(&user_id))
                            };
                            let st_arc = Arc::clone(&state);
                            let p = proxy.clone();
                            thread::spawn(move || match sc.set_follow(user_id, target_follow) {
                                Ok(()) => {
                                    {
                                        let mut st = st_arc.lock().unwrap();
                                        if target_follow {
                                            st.following_ids.insert(user_id);
                                        } else {
                                            st.following_ids.remove(&user_id);
                                        }
                                    }
                                    push_event(&p, json!({ "type": "follow_updated", "user_id": user_id, "following": target_follow }));
                                }
                                Err(err) => {
                                    push_event(&p, json!({ "type": "follow_error", "user_id": user_id, "error": err }));
                                    push_event(&p, json!({ "type": "status", "text": err, "is_err": true }));
                                }
                            });
                        }
                        IpcCmd::UpdateMyProfile { full_name, city, description } => {
                            let (mut sc, urn) = {
                                let st = state.lock().unwrap();
                                (
                                    st.sc.clone(),
                                    st.user_urn
                                        .clone()
                                        .or_else(|| st.user_id.map(|id| format!("soundcloud:users:{id}"))),
                                )
                            };
                            let Some(user_urn) = urn else {
                                push_event(&proxy, json!({ "type": "status", "text": "Sign in to edit profile.", "is_err": true }));
                                return;
                            };
                            let p = proxy.clone();
                            thread::spawn(move || match sc.update_my_profile(&user_urn, &full_name, &city, &description) {
                                Ok(updated) => {
                                    push_event(&p, json!({ "type": "profile", "user": UserUi::from(&updated) }));
                                    push_event(&p, json!({ "type": "profile_edited", "user": UserUi::from(&updated) }));
                                    push_event(&p, json!({ "type": "status", "text": "Profile updated", "is_err": false }));
                                }
                                Err(err) => {
                                    push_event(&p, json!({ "type": "profile_edit_error", "error": err }));
                                    push_event(&p, json!({ "type": "status", "text": err, "is_err": true }));
                                }
                            });
                        }
                        IpcCmd::LoadComments { track_id } => {
                            let mut sc = state.lock().unwrap().sc.clone();
                            let p = proxy.clone();
                            thread::spawn(move || match sc.get_track_comments(track_id, 80) {
                                Ok(comments) => {
                                    let ui_comments: Vec<CommentUi> = comments.iter().map(CommentUi::from).collect();
                                    push_event(&p, json!({ "type": "comments_loaded", "track_id": track_id, "comments": ui_comments }));
                                }
                                Err(err) => {
                                    push_event(&p, json!({ "type": "comments_error", "track_id": track_id, "error": err }));
                                }
                            });
                        }
                        IpcCmd::PostComment { track_id, body, timestamp_ms } => {
                            let mut sc = state.lock().unwrap().sc.clone();
                            let p = proxy.clone();
                            thread::spawn(move || match sc.post_track_comment(track_id, &body, timestamp_ms) {
                                Ok(cm) => {
                                    let ui_cm = CommentUi::from(&cm);
                                    push_event(&p, json!({ "type": "comment_posted", "track_id": track_id, "comment": ui_cm }));
                                }
                                Err(err) => {
                                    push_event(&p, json!({ "type": "comment_post_error", "track_id": track_id, "error": err }));
                                    push_event(&p, json!({ "type": "status", "text": err, "is_err": true }));
                                }
                            });
                        }
                        IpcCmd::ClearQueue => {
                            state.lock().unwrap().queue = Arc::new(Vec::new());
                            state.lock().unwrap().queue_index = None;
                        }
                        IpcCmd::ToggleLike { id } => {
                            let (uid, mut sc, target_like) = {
                                let st = state.lock().unwrap();
                                (
                                    st.user_id,
                                    st.sc.clone(),
                                    !st.liked_ids.contains(&id),
                                )
                            };
                            if let Some(uid) = uid {
                                let st_arc = Arc::clone(&state);
                                let p = proxy.clone();
                                thread::spawn(move || match sc.set_like(uid, id, target_like) {
                                    Ok(()) => {
                                        let mut st = st_arc.lock().unwrap();
                                        if target_like {
                                            st.liked_ids.insert(id);
                                        } else {
                                            st.liked_ids.remove(&id);
                                        }
                                        push_event(&p, json!({ "type": "like_updated", "id": id, "liked": target_like }));
                                    }
                                    Err(err) => {
                                        push_event(&p, json!({ "type": "like_error", "id": id, "error": err }));
                                        push_event(&p, json!({ "type": "status", "text": err, "is_err": true }));
                                    }
                                });
                            }
                        }
                        IpcCmd::PlayTrack { tracks, index } => {
                            if let Some(track) = tracks.get(index).cloned() {
                                {
                                    let mut st = state.lock().unwrap();
                                    st.queue = Arc::new(tracks);
                                    st.queue_index = Some(index);
                                }
                                start_track_playback(Arc::clone(&state), proxy.clone(), track);
                            }
                        }
                        IpcCmd::PlayFromSource { source, track_id } => {
                            let found = {
                                let mut st = state.lock().unwrap();
                                let list = if source == "queue" {
                                    Arc::clone(&st.queue)
                                } else {
                                    st.collections.get(&source).cloned().unwrap_or_else(|| Arc::clone(&st.queue))
                                };
                                if let Some(idx) = list.iter().position(|t| t.id == track_id).or_else(|| (!list.is_empty()).then_some(0)) {
                                    let track = list[idx].clone();
                                    st.queue = list;
                                    st.queue_index = Some(idx);
                                    Some(track)
                                } else {
                                    None
                                }
                            };
                            if let Some(track) = found {
                                start_track_playback(Arc::clone(&state), proxy.clone(), track);
                            }
                        }
                        IpcCmd::PlayPause => {
                            let st = state.lock().unwrap();
                            let snap = st.audio.snapshot();
                            if snap.is_playing {
                                st.audio.send(AudioCommand::Pause);
                            } else {
                                st.audio.send(AudioCommand::Resume);
                            }
                        }
                        IpcCmd::Next => {
                            play_next_track(Arc::clone(&state), proxy.clone(), false);
                        }
                        IpcCmd::Prev => {
                            let prev_track = {
                                let mut st = state.lock().unwrap();
                                if st.audio.snapshot().position_secs > 4.0 {
                                    st.audio.send(AudioCommand::SeekSecs(0.0));
                                    None
                                } else if st.queue.is_empty() {
                                    None
                                } else {
                                    let len = st.queue.len();
                                    let prev_idx = match st.queue_index {
                                        Some(0) | None => len - 1,
                                        Some(i) => i - 1,
                                    };
                                    st.queue_index = Some(prev_idx);
                                    Some(st.queue[prev_idx].clone())
                                }
                            };
                            if let Some(t) = prev_track {
                                start_track_playback(Arc::clone(&state), proxy.clone(), t);
                            }
                        }
                        IpcCmd::Seek { secs } => {
                            state.lock().unwrap().audio.send(AudioCommand::SeekSecs(secs));
                        }
                        IpcCmd::SetVolume { value } => {
                            let mut st = state.lock().unwrap();
                            st.config.volume = value;
                            st.audio.send(AudioCommand::SetVolume(value));
                            let _ = save_tx.send(st.config.clone());
                        }
                        IpcCmd::SetShuffle { value } => {
                            state.lock().unwrap().shuffle = value;
                            spawn_smart_crossfade_analysis(Arc::clone(&state), proxy.clone());
                        }
                        IpcCmd::SetRepeat { value } => {
                            state.lock().unwrap().repeat = value;
                            spawn_smart_crossfade_analysis(Arc::clone(&state), proxy.clone());
                        }
                        IpcCmd::UpdateEq { eq } => {
                            let mut st = state.lock().unwrap();
                            st.config.eq = eq.clone();
                            st.audio.send(AudioCommand::UpdateEq(eq));
                            let _ = save_tx.send(st.config.clone());
                        }
                        IpcCmd::UpdateUiSettings { mut ui } => {
                            ui.normalize();
                            apply_window_backdrop_if_needed(&window, &ui, &mut last_backdrop);
                            let (upd_snap, need_smart_refresh) = {
                                let mut st = state.lock().unwrap();
                                st.audio.send(AudioCommand::ConfigureCrossfade {
                                    enabled: ui.crossfade_enabled,
                                    secs: ui.crossfade_secs,
                                    curve: ui.crossfade_curve.clone(),
                                });
                                st.updater.sync_repo(&ui.update_repo);
                                let smart_changed = st.config.ui.crossfade_mode != ui.crossfade_mode
                                    || st.config.ui.smart_crossfade_bpm != ui.smart_crossfade_bpm
                                    || st.config.ui.smart_crossfade_key != ui.smart_crossfade_key
                                    || st.config.ui.smart_crossfade_vocal_eq != ui.smart_crossfade_vocal_eq
                                    || st.config.ui.low_resource_mode != ui.low_resource_mode;
                                let snap = st.updater.snapshot();
                                st.config.ui = ui;
                                enforce_resource_limits(&mut st);
                                let _ = save_tx.send(st.config.clone());
                                (snap, smart_changed)
                            };
                            if let Ok(mut v) = serde_json::to_value(&upd_snap) {
                                if let Some(obj) = v.as_object_mut() {
                                    obj.insert("type".into(), json!("update_state"));
                                }
                                push_event(&proxy, v);
                            }
                            sync_discord_presence(&state, None);
                            sync_presence_state(&state);
                            if need_smart_refresh {
                                spawn_smart_crossfade_analysis(Arc::clone(&state), proxy.clone());
                            }
                        }
                        IpcCmd::ListAudioDevices => {
                            push_audio_devices(&state, &proxy);
                        }
                        IpcCmd::SetAudioOutput { device } => {
                            {
                                let mut st = state.lock().unwrap();
                                st.config.output_device = device.clone();
                                st.audio.send(AudioCommand::SetOutputDevice(device));
                                let _ = save_tx.send(st.config.clone());
                            }
                            let st_clone = Arc::clone(&state);
                            let p = proxy.clone();
                            thread::spawn(move || {
                                thread::sleep(Duration::from_millis(90));
                                push_audio_devices(&st_clone, &p);
                            });
                        }
                        IpcCmd::OpenScLogin => {
                            if login_popup.is_none() {
                                login_popup = build_sc_popup(
                                    el_target,
                                    &app_icon,
                                    "Sign in to SoundCloud",
                                    "https://soundcloud.com/signin",
                                    480.0,
                                    680.0,
                                );
                            }
                        }
                        IpcCmd::OpenSoundCloudWeb { url, refresh_kind } => {
                            if !crate::soundcloud::is_allowed_soundcloud_page_url(&url) {
                                push_event(
                                    &proxy,
                                    json!({ "type": "status", "text": "Only soundcloud.com URLs can be opened here.", "is_err": true }),
                                );
                                return;
                            }
                            sc_web_popup = None;
                            if let Some((id, wv, win, ctx)) = build_sc_popup(
                                el_target,
                                &app_icon,
                                "SoundCloud Web",
                                &url,
                                960.0,
                                720.0,
                            ) {
                                sc_web_popup = Some((id, wv, win, ctx, refresh_kind));
                            }
                        }
                        IpcCmd::LoginWithToken { token } => {
                            let clean = token
                                .trim()
                                .trim_start_matches("OAuth ")
                                .trim_matches('"')
                                .to_string();
                            if !clean.is_empty() {
                                {
                                    let mut st = state.lock().unwrap();
                                    st.config.oauth_token = Some(clean.clone());
                                    st.sc.oauth_token = Some(clean);
                                    st.search_cache.clear();
                                    st.search_seq.fetch_add(1, Ordering::Relaxed);
                                    st.config.save();
                                }
                                run_bootstrap(Arc::clone(&state), proxy.clone());
                            }
                        }
                        IpcCmd::Logout => {
                            {
                                let mut st = state.lock().unwrap();
                                st.config.oauth_token = None;
                                st.sc.oauth_token = None;
                                st.user_id = None;
                                st.user_urn = None;
                                st.user_display_name = None;
                                st.user_avatar_url = None;
                                st.liked_ids.clear();
                                st.following_ids.clear();
                                st.search_cache.clear();
                                st.search_seq.fetch_add(1, Ordering::Relaxed);
                                st.config.save();
                            }
                            sync_presence_state(&state);
                            push_event(&proxy, json!({ "type": "profile", "user": serde_json::Value::Null }));
                            push_event(&proxy, json!({ "type": "following_ids", "ids": [] }));
                            push_event(&proxy, json!({ "type": "likes", "tracks": [] }));
                            push_event(&proxy, json!({ "type": "playlists", "playlists": [] }));
                            push_event(&proxy, json!({ "type": "notifications_loaded", "filter": "all", "append": false, "items": [], "next_href": serde_json::Value::Null, "last_seen_at": serde_json::Value::Null }));
                            push_event(&proxy, json!({ "type": "conversations_loaded", "append": false, "conversations": [], "unread_ids": [], "next_href": serde_json::Value::Null }));
                            run_bootstrap(Arc::clone(&state), proxy.clone());
                        }
                        IpcCmd::LoadNotifications { filter, next_href } => {
                            let sc = state.lock().unwrap().sc.clone();
                            spawn_notifications_fetch(sc, Arc::clone(&state), proxy.clone(), filter, next_href);
                        }
                        IpcCmd::MarkNotificationsSeen { latest_at } => {
                            if !latest_at.trim().is_empty() {
                                let mut st = state.lock().unwrap();
                                st.config.last_seen_activity_at = Some(latest_at);
                                let _ = save_tx.send(st.config.clone());
                            }
                        }
                        IpcCmd::LoadConversations { next_href } => {
                            let (sc, uid) = {
                                let st = state.lock().unwrap();
                                (st.sc.clone(), st.user_id)
                            };
                            if let Some(uid) = uid {
                                spawn_conversations_fetch(sc, Arc::clone(&state), proxy.clone(), uid, next_href);
                            }
                        }
                        IpcCmd::OpenConversation { other_user_id, next_href } => {
                            let (mut sc, uid) = {
                                let st = state.lock().unwrap();
                                (st.sc.clone(), st.user_id)
                            };
                            let Some(uid) = uid else {
                                push_event(&proxy, json!({ "type": "status", "text": "Sign in to open messages.", "is_err": true }));
                                return;
                            };
                            let is_append = next_href.is_some();
                            let st_arc = Arc::clone(&state);
                            let p = proxy.clone();
                            thread::spawn(move || {
                                let other_profile = sc.get_user_profile(other_user_id).ok();
                                match sc.get_conversation_messages(uid, other_user_id, next_href.as_deref(), 40) {
                                    Ok(page) => {
                                        if !is_append {
                                            let _ = sc.set_conversation_read(uid, other_user_id, true);
                                        }
                                        let mut urls = Vec::new();
                                        for m in &page.items {
                                            for u in extract_sc_urls(&m.content) {
                                                if !urls.contains(&u) {
                                                    urls.push(u);
                                                }
                                            }
                                        }
                                        push_event(
                                            &p,
                                            json!({
                                                "type": "conversation_messages",
                                                "other_user_id": other_user_id,
                                                "other_user": other_profile.as_ref().map(UserUi::from),
                                                "append": is_append,
                                                "messages": to_ui_messages(&page.items),
                                                "next_href": page.next_href
                                            }),
                                        );
                                        spawn_resolve_chat_links(sc, st_arc, p, urls);
                                    }
                                    Err(err) => {
                                        push_event(
                                            &p,
                                            json!({
                                                "type": "conversation_error",
                                                "other_user_id": other_user_id,
                                                "error": err
                                            }),
                                        );
                                    }
                                }
                            });
                        }
                        IpcCmd::SendChatMessage {
                            other_user_id,
                            contents,
                            track_id,
                        } => {
                            let (mut sc, uid) = {
                                let st = state.lock().unwrap();
                                (st.sc.clone(), st.user_id)
                            };
                            let Some(uid) = uid else {
                                push_event(&proxy, json!({ "type": "status", "text": "Sign in to send messages.", "is_err": true }));
                                return;
                            };
                            let st_arc = Arc::clone(&state);
                            let p = proxy.clone();
                            thread::spawn(move || {
                                let mut body = contents.trim().to_string();
                                let mut attached_track_url: Option<String> = None;
                                if let Some(tid) = track_id {
                                    if let Ok(tr) = sc.get_track(tid) {
                                        if let Some(perm) = tr.permalink_url.clone() {
                                            if !body.contains(&perm) {
                                                if body.is_empty() {
                                                    body = perm.clone();
                                                } else {
                                                    body = format!("{body}\n{perm}");
                                                }
                                            }
                                            st_arc.lock().unwrap().resolved_link_cache.insert(
                                                perm.clone(),
                                                json!({ "kind": "track", "track": TrackUi::from(&tr) }),
                                            );
                                            attached_track_url = Some(perm);
                                        }
                                    }
                                }
                                match sc.send_conversation_message(uid, other_user_id, &body) {
                                    Ok(sent_opt) => {
                                        let msgs = sc.get_conversation_messages(uid, other_user_id, None, 40).ok();
                                        let convs = sc.get_conversations(uid, None, 30).ok();
                                        if let Some(ref cpage) = convs {
                                            push_event(
                                                &p,
                                                json!({
                                                    "type": "conversations_loaded",
                                                    "append": false,
                                                    "conversations": to_ui_conversations(&cpage.items, uid),
                                                    "unread_ids": [],
                                                    "next_href": cpage.next_href
                                                }),
                                            );
                                        }
                                        if let Some(mpage) = msgs {
                                            let mut urls = Vec::new();
                                            for m in &mpage.items {
                                                for u in extract_sc_urls(&m.content) {
                                                    if !urls.contains(&u) {
                                                        urls.push(u);
                                                    }
                                                }
                                            }
                                            push_event(
                                                &p,
                                                json!({
                                                    "type": "conversation_messages",
                                                    "other_user_id": other_user_id,
                                                    "append": false,
                                                    "messages": to_ui_messages(&mpage.items),
                                                    "next_href": mpage.next_href
                                                }),
                                            );
                                            spawn_resolve_chat_links(sc, Arc::clone(&st_arc), p.clone(), urls);
                                        } else if let Some(msg) = sent_opt {
                                            let urls = extract_sc_urls(&msg.content);
                                            push_event(
                                                &p,
                                                json!({
                                                    "type": "chat_message_sent",
                                                    "other_user_id": other_user_id,
                                                    "message": MessageUi::from(&msg)
                                                }),
                                            );
                                            spawn_resolve_chat_links(sc, Arc::clone(&st_arc), p.clone(), urls);
                                        }
                                        push_event(
                                            &p,
                                            json!({
                                                "type": "chat_send_ok",
                                                "other_user_id": other_user_id,
                                                "track_url": attached_track_url
                                            }),
                                        );
                                        push_event(&p, json!({ "type": "status", "text": "Sent to chat", "is_err": false }));
                                    }
                                    Err(err) => {
                                        push_event(
                                            &p,
                                            json!({
                                                "type": "chat_send_error",
                                                "other_user_id": other_user_id,
                                                "error": err
                                            }),
                                        );
                                        push_event(&p, json!({ "type": "status", "text": err, "is_err": true }));
                                    }
                                }
                            });
                        }
                        IpcCmd::ToggleConversationRead { other_user_id, read } => {
                            let (mut sc, uid) = {
                                let st = state.lock().unwrap();
                                (st.sc.clone(), st.user_id)
                            };
                            if let Some(uid) = uid {
                                let p = proxy.clone();
                                thread::spawn(move || {
                                    if sc.set_conversation_read(uid, other_user_id, read).is_ok() {
                                        push_event(
                                            &p,
                                            json!({
                                                "type": "conversation_read_updated",
                                                "other_user_id": other_user_id,
                                                "read": read
                                            }),
                                        );
                                    }
                                });
                            }
                        }
                        IpcCmd::ResolveChatLinks { urls } => {
                            let sc = state.lock().unwrap().sc.clone();
                            spawn_resolve_chat_links(sc, Arc::clone(&state), proxy.clone(), urls);
                        }
                        IpcCmd::SearchChatUsers { query } => {
                            let mut sc = state.lock().unwrap().sc.clone();
                            let p = proxy.clone();
                            thread::spawn(move || {
                                let users = if query.trim().is_empty() {
                                    Vec::new()
                                } else {
                                    sc.search_users(&query, 15).unwrap_or_default()
                                };
                                push_event(
                                    &p,
                                    json!({
                                        "type": "chat_user_search",
                                        "query": query,
                                        "users": to_ui_users(&users)
                                    }),
                                );
                            });
                        }
                        IpcCmd::ClearCaches => {
                            {
                                let mut st = state.lock().unwrap();
                                st.resolved_link_cache.clear();
                                st.search_cache.clear();
                            }
                            if let Ok(mut guard) = art_cache().lock() {
                                guard.0.clear();
                                guard.1.clear();
                            }
                            push_event(&proxy, json!({ "type": "status", "text": "Artwork, link, and search caches cleared", "is_err": false }));
                        }
                        IpcCmd::CheckUpdates { manual } => {
                            let (upd, repo, mode) = {
                                let st = state.lock().unwrap();
                                (
                                    st.updater.clone(),
                                    st.config.ui.update_repo.clone(),
                                    st.config.ui.auto_update_mode.clone(),
                                )
                            };
                            let auto_dl = mode == "auto";
                            upd.spawn_check_and_maybe_download(repo, auto_dl, manual, proxy.clone());
                        }
                        IpcCmd::DownloadUpdate => {
                            let (upd, repo) = {
                                let st = state.lock().unwrap();
                                (st.updater.clone(), st.config.ui.update_repo.clone())
                            };
                            upd.spawn_download(repo, proxy.clone());
                        }
                        IpcCmd::InstallUpdate => {
                            let (upd, repo, ready_path) = {
                                let st = state.lock().unwrap();
                                (
                                    st.updater.clone(),
                                    st.config.ui.update_repo.clone(),
                                    st.updater.ready_installer_path(),
                                )
                            };
                            if ready_path.is_some() {
                                match prepare_app_exit(&state, true) {
                                    Ok(()) => *control_flow = ControlFlow::Exit,
                                    Err(err) => {
                                        push_event(
                                            &proxy,
                                            json!({ "type": "status", "text": err, "is_err": true }),
                                        );
                                    }
                                }
                            } else {
                                upd.spawn_check_and_maybe_download(repo, true, true, proxy.clone());
                            }
                        }
                        IpcCmd::OpenReleaseUrl { url } => {
                            if let Err(err) = crate::updater::open_https_url(&url) {
                                push_event(&proxy, json!({ "type": "status", "text": err, "is_err": true }));
                            }
                        }
                        IpcCmd::RefreshPresence => {
                            let svc = state.lock().unwrap().presence.clone();
                            svc.refresh_now();
                        }
                        IpcCmd::RequestSystemMetrics => {
                            push_event(
                                &proxy,
                                json!({
                                    "type": "system_metrics",
                                    "app_rss_mb": get_process_memory_mb()
                                }),
                            );
                        }
                    }
                }
            },
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::{enumerate_installed_fonts, is_allowed_artwork_url};

    #[test]
    fn validates_sndcdn_artwork_hosts_strictly() {
        assert!(is_allowed_artwork_url("https://i1.sndcdn.com/artworks-abc-large.jpg"));
        assert!(is_allowed_artwork_url("https://a-v2.sndcdn.com/assets/logo.png"));
        assert!(!is_allowed_artwork_url("http://i1.sndcdn.com/artworks-abc.jpg"));
        assert!(!is_allowed_artwork_url("https://127.0.0.1/secret.png"));
        assert!(!is_allowed_artwork_url("https://sndcdn.com.evil.com/a.jpg"));
        assert!(!is_allowed_artwork_url("https://.sndcdn.com/a.jpg"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn enumerates_installed_windows_fonts() {
        let fonts = enumerate_installed_fonts();
        assert!(!fonts.is_empty(), "expected installed Windows fonts");
        assert!(fonts.iter().any(|f| f.eq_ignore_ascii_case("Arial") || f.eq_ignore_ascii_case("Segoe UI")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn enumerates_installed_macos_fonts() {
        let fonts = enumerate_installed_fonts();
        assert!(!fonts.is_empty(), "expected installed macOS fonts");
        assert!(fonts.iter().any(|f| f.eq_ignore_ascii_case("Helvetica Neue") || f.eq_ignore_ascii_case("Menlo")));
    }
}
