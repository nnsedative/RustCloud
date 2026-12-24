use regex::Regex;
use reqwest::blocking::Client;
use reqwest::header::{AUTHORIZATION, USER_AGENT};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[cfg(target_os = "macos")]
const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[cfg(not(target_os = "macos"))]
const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserProfile {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub urn: Option<String>,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub full_name: Option<String>,
    #[serde(default)]
    pub first_name: Option<String>,
    #[serde(default)]
    pub last_name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub permalink_url: Option<String>,
    #[serde(default)]
    pub followers_count: Option<u64>,
    #[serde(default)]
    pub followings_count: Option<u64>,
    #[serde(default)]
    pub track_count: Option<u64>,
    #[serde(default)]
    pub likes_count: Option<u64>,
    #[serde(default)]
    pub playlist_count: Option<u64>,
    #[serde(default)]
    pub reposts_count: Option<u64>,
    #[serde(default)]
    pub verified: Option<bool>,
    #[serde(default)]
    pub city: Option<String>,
    #[serde(default)]
    pub country_code: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

impl UserProfile {
    pub fn display_name(&self) -> String {
        if let Some(full) = self.full_name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            return full.to_string();
        }
        let first = self.first_name.as_deref().map(str::trim).unwrap_or("");
        let last = self.last_name.as_deref().map(str::trim).unwrap_or("");
        let joined = format!("{first} {last}").trim().to_string();
        if !joined.is_empty() {
            return joined;
        }
        self.username.clone()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackUser {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub verified: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TranscodingFormat {
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub mime_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transcoding {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub preset: String,
    #[serde(default)]
    pub duration: u64,
    #[serde(default)]
    pub snipped: bool,
    #[serde(default)]
    pub format: TranscodingFormat,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Media {
    #[serde(default)]
    pub transcodings: Vec<Transcoding>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Track {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub duration: u64, // milliseconds
    #[serde(default)]
    pub full_duration: Option<u64>,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub waveform_url: Option<String>,
    #[serde(default)]
    pub permalink_url: Option<String>,
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(default)]
    pub tag_list: Option<String>,
    #[serde(default)]
    pub bpm: Option<f32>,
    #[serde(default)]
    pub key_signature: Option<String>,
    #[serde(default)]
    pub playback_count: Option<u64>,
    #[serde(default)]
    pub likes_count: Option<u64>,
    #[serde(default)]
    pub user: Option<TrackUser>,
    #[serde(default)]
    pub media: Media,
    #[serde(default)]
    pub streamable: Option<bool>,
    #[serde(default)]
    pub track_authorization: Option<String>,
}

#[allow(dead_code)]
impl Track {
    pub fn artist_name(&self) -> &str {
        self.user
            .as_ref()
            .map(|u| u.username.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown Artist")
    }

    pub fn best_artwork_url(&self) -> Option<String> {
        self.artwork_url
            .as_ref()
            .or_else(|| self.user.as_ref().and_then(|u| u.avatar_url.as_ref()))
            .map(|u| u.replace("-large.", "-t500x500."))
    }

    pub fn duration_secs(&self) -> f32 {
        (self.duration as f32) / 1000.0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Playlist {
    #[serde(default, deserialize_with = "de_opt_u64_id")]
    pub id: u64,
    #[serde(default)]
    pub urn: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub short_title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub calculated_artwork_url: Option<String>,
    #[serde(default)]
    pub track_count: Option<usize>,
    #[serde(default)]
    pub is_album: Option<bool>,
    #[serde(default)]
    pub user: Option<TrackUser>,
    #[serde(default)]
    pub tracks: Vec<Track>,
}

impl Playlist {
    pub fn best_artwork(&self) -> Option<&str> {
        self.artwork_url
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.calculated_artwork_url
                    .as_deref()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                self.user
                    .as_ref()
                    .and_then(|u| u.avatar_url.as_deref())
                    .filter(|s| !s.is_empty())
            })
    }
}

fn de_opt_u64_id<'de, D>(de: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(de)?;
    match val {
        serde_json::Value::Number(n) => Ok(n.as_u64().unwrap_or(0)),
        serde_json::Value::String(s) => {
            if let Ok(n) = s.parse::<u64>() {
                return Ok(n);
            }
            Ok(s.rsplit(':').next().and_then(|p| p.parse::<u64>().ok()).unwrap_or(0))
        }
        _ => Ok(0),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackComment {
    pub id: u64,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub timestamp: Option<u64>,
    #[serde(default)]
    pub user: Option<UserProfile>,
    #[serde(default)]
    pub replies: Vec<TrackComment>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityComment {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub timestamp: Option<u64>,
    #[serde(default)]
    pub track_id: Option<u64>,
    #[serde(default)]
    pub track: Option<Track>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationActivity {
    #[serde(default)]
    pub uuid: String,
    #[serde(rename = "type", default)]
    pub activity_type: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub user: Option<UserProfile>,
    #[serde(default)]
    pub track: Option<Track>,
    #[serde(default)]
    pub playlist: Option<Playlist>,
    #[serde(default)]
    pub comment: Option<ActivityComment>,
}

#[derive(Debug, Clone, Default)]
pub struct NotificationPage {
    pub items: Vec<NotificationActivity>,
    pub next_href: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationMessage {
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub conversation_id: String,
    #[serde(default)]
    pub sender_urn: Option<String>,
    #[serde(default)]
    pub sender_type: Option<String>,
    #[serde(default)]
    pub sent_at: String,
    #[serde(default)]
    pub sender: Option<UserProfile>,
}

impl ConversationMessage {
    pub fn sender_id(&self) -> u64 {
        if let Some(id) = self.sender.as_ref().map(|u| u.id).filter(|&id| id > 0) {
            return id;
        }
        self.sender_urn
            .as_deref()
            .and_then(|u| u.rsplit(':').next())
            .and_then(|p| p.parse::<u64>().ok())
            .unwrap_or(0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationSummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub last_message: Option<ConversationMessage>,
    #[serde(default)]
    pub users: Vec<UserProfile>,
}

impl ConversationSummary {
    pub fn other_user_id(&self, self_uid: u64) -> u64 {
        if let Some(u) = self.users.iter().find(|u| u.id != 0 && u.id != self_uid) {
            return u.id;
        }
        self.id
            .split(':')
            .filter_map(|p| p.parse::<u64>().ok())
            .find(|&id| id != self_uid)
            .unwrap_or(0)
    }

    pub fn other_user(&self, self_uid: u64) -> Option<&UserProfile> {
        self.users.iter().find(|u| u.id != 0 && u.id != self_uid)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ConversationPage {
    pub items: Vec<ConversationSummary>,
    pub next_href: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ConversationMessagesPage {
    pub items: Vec<ConversationMessage>,
    pub next_href: Option<String>,
}

#[derive(Debug, Clone)]
pub enum ResolvedEntity {
    Track(Track),
    Playlist(Playlist),
}

fn is_datadome_challenge(status: reqwest::StatusCode, body: &str) -> bool {
    let low = body.to_ascii_lowercase();
    low.contains("geo.captcha-delivery.com")
        || low.contains("datadome")
        || (status == reqwest::StatusCode::FORBIDDEN && low.contains("captcha"))
}

pub fn is_allowed_soundcloud_page_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    matches!(
        parsed.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com" | "on.soundcloud.com")
    )
}

#[derive(Debug, Clone)]
pub struct PlayHistoryEntry {
    pub track: Track,
    pub played_at: u64,
    pub context_title: Option<String>,
    pub context_id: Option<u64>,
    pub context_urn: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct HomeFeed {
    pub more_like_tracks: Vec<Track>,
    pub more_like_playlists: Vec<Playlist>,
    pub recently_played: Vec<PlayHistoryEntry>,
    pub suggested_playlists: Vec<Playlist>,
    pub new_tracks: Vec<Track>,
    pub artists_to_follow: Vec<UserProfile>,
}

#[derive(Debug, Deserialize)]
struct CollectionResponse<T> {
    #[serde(default = "Vec::new")]
    collection: Vec<T>,
    #[serde(default)]
    next_href: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StreamItem {
    #[serde(default)]
    track: Option<Track>,
    #[serde(default)]
    playlist: Option<Playlist>,
}

#[derive(Debug, Deserialize)]
struct LikedTrackItem {
    #[serde(default)]
    track: Option<Track>,
}

#[derive(Debug, Deserialize)]
struct LibraryItem {
    #[serde(default)]
    playlist: Option<Playlist>,
}

#[derive(Debug, Deserialize)]
struct StreamUrlResponse {
    url: String,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct WaveformResponse {
    #[serde(default)]
    samples: Vec<f32>,
    #[serde(default)]
    height: f32,
}

#[derive(Debug, Clone)]
pub enum ResolvedAudio {
    ProgressiveMp3(String),
    HlsPlaylist { url: String, mime_type: String },
}

#[derive(Clone)]
pub struct SoundCloudClient {
    http: Client,
    pub client_id: Option<String>,
    pub oauth_token: Option<String>,
}

impl SoundCloudClient {
    pub fn new(client_id: Option<String>, oauth_token: Option<String>) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(12))
            .pool_max_idle_per_host(8)
            .pool_idle_timeout(Duration::from_secs(90))
            .tcp_nodelay(true)
            .user_agent(UA)
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            http,
            client_id,
            oauth_token,
        }
    }

    pub fn ensure_client_id(&mut self) -> Result<String, String> {
        if let Some(id) = &self.client_id {
            if !id.trim().is_empty() {
                return Ok(id.clone());
            }
        }
        let discovered = self.discover_client_id()?;
        self.client_id = Some(discovered.clone());
        Ok(discovered)
    }

    pub fn refresh_client_id(&mut self) -> Result<String, String> {
        let discovered = self.discover_client_id()?;
        self.client_id = Some(discovered.clone());
        Ok(discovered)
    }

    fn discover_client_id(&self) -> Result<String, String> {
        let html = self
            .http
            .get("https://soundcloud.com")
            .header(USER_AGENT, UA)
            .send()
            .map_err(|e| format!("Failed to reach soundcloud.com: {e}"))?
            .text()
            .map_err(|e| format!("Failed to read soundcloud.com HTML: {e}"))?;

        let script_re = Regex::new(r#"https://a-v2\.sndcdn\.com/assets/[^"'\s]+\.js"#)
            .map_err(|e| e.to_string())?;
        let cid_re =
            Regex::new(r#"client_id\s*:\s*["']([a-zA-Z0-9]{20,40})["']"#)
                .map_err(|e| e.to_string())?;

        let scripts: Vec<&str> = script_re.find_iter(&html).map(|m| m.as_str()).collect();
        for script_url in scripts.into_iter().rev().take(10) {
            if let Ok(resp) = self.http.get(script_url).header(USER_AGENT, UA).send() {
                if let Ok(js) = resp.text() {
                    if let Some(caps) = cid_re.captures(&js) {
                        if let Some(m) = caps.get(1) {
                            return Ok(m.as_str().to_string());
                        }
                    }
                }
            }
        }

        Err("Could not discover SoundCloud client_id from web assets".into())
    }

    fn with_client_id(url: &str, cid: &str) -> String {
        if let Some(pos) = url.find("client_id=") {
            let prefix = &url[..pos];
            let rest = &url[pos + "client_id=".len()..];
            let suffix = rest.find('&').map(|i| &rest[i..]).unwrap_or("");
            return format!("{prefix}client_id={cid}{suffix}");
        }
        let sep = if url.contains('?') { '&' } else { '?' };
        format!("{url}{sep}client_id={cid}")
    }

    fn get_json_str(&mut self, url: &str, use_auth: bool) -> Result<String, String> {
        let cid = self.ensure_client_id()?;
        let full_url = Self::with_client_id(url, &cid);

        let build_req = |client: &Client, target: &str, oauth: Option<&str>| {
            let mut req = client.get(target).header(USER_AGENT, UA);
            if use_auth {
                if let Some(tok) = oauth {
                    let clean = tok.trim();
                    if !clean.is_empty() {
                        req = req.header(AUTHORIZATION, format!("OAuth {clean}"));
                    }
                }
            }
            req
        };

        let resp = build_req(&self.http, &full_url, self.oauth_token.as_deref())
            .send()
            .map_err(|e| format!("Network error: {e}"))?;
        let status = resp.status();

        if status.as_u16() == 401 || status.as_u16() == 403 {
            // Refresh public client_id once and retry (even for authenticated calls if client_id rotated)
            if let Ok(new_cid) = self.refresh_client_id() {
                let retry_url = Self::with_client_id(url, &new_cid);
                let retry = build_req(&self.http, &retry_url, self.oauth_token.as_deref())
                    .send()
                    .map_err(|e| format!("Network error on retry: {e}"))?;
                if retry.status().is_success() {
                    return retry.text().map_err(|e| e.to_string());
                }
                if !use_auth || self.oauth_token.is_none() {
                    return Err(format!("SoundCloud API error {}", retry.status()));
                }
                return Err(format!(
                    "SoundCloud session expired ({}). Please sign in again.",
                    retry.status()
                ));
            }
            if !use_auth || self.oauth_token.is_none() {
                return Err(format!("SoundCloud API error {status}"));
            }
            return Err(format!(
                "SoundCloud session expired ({status}). Please sign in again."
            ));
        }

        if !status.is_success() {
            return Err(format!("SoundCloud API error: {status}"));
        }

        resp.text().map_err(|e| e.to_string())
    }

    pub fn get_me(&mut self) -> Result<UserProfile, String> {
        if self
            .oauth_token
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            return Err("Токен аккаунта не задан".into());
        }
        let text = self.get_json_str("https://api-v2.soundcloud.com/me", true)?;
        serde_json::from_str(&text).map_err(|e| format!("Invalid profile JSON: {e}"))
    }

    pub fn get_stream(&mut self, limit: usize) -> Result<Vec<Track>, String> {
        let mut next_url = Some(format!(
            "https://api-v2.soundcloud.com/stream?limit={limit}&linked_partitioning=1"
        ));
        let mut tracks = Vec::new();
        for _ in 0..3 {
            let Some(url) = next_url.take() else { break };
            let text = self.get_json_str(&url, true)?;
            let parsed: CollectionResponse<StreamItem> =
                serde_json::from_str(&text).map_err(|e| format!("Stream parse error: {e}"))?;
            for item in parsed.collection {
                if let Some(t) = item.track {
                    tracks.push(t);
                } else if let Some(p) = item.playlist {
                    tracks.extend(p.tracks);
                }
            }
            next_url = parsed.next_href.filter(|s| !s.is_empty() && s != &url);
        }
        Ok(tracks)
    }

    pub fn get_likes_paginated<F>(
        &mut self,
        user_id: u64,
        mut on_page: F,
    ) -> Result<(), String>
    where
        F: FnMut(Vec<Track>, bool),
    {
        let mut next_url = Some(format!(
            "https://api-v2.soundcloud.com/users/{user_id}/track_likes?limit=200&offset=0&linked_partitioning=1"
        ));
        let mut seen_urls = std::collections::HashSet::new();

        for page_idx in 0..100 {
            let Some(url) = next_url.take() else { break };
            if !seen_urls.insert(url.clone()) {
                break;
            }
            let text = self.get_json_str(&url, true)?;
            let parsed: CollectionResponse<LikedTrackItem> =
                serde_json::from_str(&text).map_err(|e| format!("Likes parse error: {e}"))?;
            let page_tracks: Vec<Track> = parsed
                .collection
                .into_iter()
                .filter_map(|item| item.track)
                .collect();
            on_page(page_tracks, page_idx == 0);
            next_url = parsed.next_href.filter(|s| !s.is_empty());
        }
        Ok(())
    }

    pub fn get_my_playlists(&mut self, limit: usize) -> Result<Vec<Playlist>, String> {
        let mut next_url = Some(format!(
            "https://api-v2.soundcloud.com/me/library/all?limit={limit}&offset=0&linked_partitioning=1"
        ));
        let mut all = Vec::new();
        let mut seen_urls = std::collections::HashSet::new();

        for _ in 0..20 {
            let Some(url) = next_url.take() else { break };
            if !seen_urls.insert(url.clone()) {
                break;
            }
            let text = self.get_json_str(&url, true)?;
            let parsed: CollectionResponse<LibraryItem> =
                serde_json::from_str(&text).map_err(|e| format!("Playlists parse error: {e}"))?;
            all.extend(
                parsed
                    .collection
                    .into_iter()
                    .filter_map(|item| item.playlist),
            );
            next_url = parsed.next_href.filter(|s| !s.is_empty());
        }
        Ok(all)
    }

    pub fn hydrate_tracks(&mut self, tracks: &mut Vec<Track>) {
        // SoundCloud often returns stub track IDs after the first ~5 tracks; hydrate them in batches
        let missing_ids: Vec<u64> = tracks
            .iter()
            .filter(|t| t.title.is_empty() || t.media.transcodings.is_empty())
            .map(|t| t.id)
            .collect();

        if !missing_ids.is_empty() {
            let mut hydrated = Vec::new();
            for chunk in missing_ids.chunks(40) {
                let ids_str = chunk
                    .iter()
                    .map(|id| id.to_string())
                    .collect::<Vec<_>>()
                    .join(",");
                let batch_url = format!("https://api-v2.soundcloud.com/tracks?ids={ids_str}");
                if let Ok(batch_json) = self.get_json_str(&batch_url, true) {
                    if let Ok(batch_tracks) = serde_json::from_str::<Vec<Track>>(&batch_json) {
                        hydrated.extend(batch_tracks);
                    }
                }
            }
            for stub in tracks.iter_mut() {
                if stub.title.is_empty() || stub.media.transcodings.is_empty() {
                    if let Some(full) = hydrated.iter().find(|h| h.id == stub.id) {
                        *stub = full.clone();
                    }
                }
            }
        }
        tracks.retain(|t| !t.title.is_empty());
    }

    pub fn get_playlist_tracks(&mut self, playlist_id: u64) -> Result<Playlist, String> {
        let url = format!("https://api-v2.soundcloud.com/playlists/{playlist_id}");
        let text = self.get_json_str(&url, true)?;
        let mut pl: Playlist =
            serde_json::from_str(&text).map_err(|e| format!("Playlist parse error: {e}"))?;
        self.hydrate_tracks(&mut pl.tracks);
        Ok(pl)
    }

    pub fn get_system_playlist(&mut self, urn: &str) -> Result<Playlist, String> {
        let url = format!("https://api-v2.soundcloud.com/system-playlists/{urn}");
        let text = self.get_json_str(&url, true)?;
        let mut pl: Playlist =
            serde_json::from_str(&text).map_err(|e| format!("System playlist parse error: {e}"))?;
        self.hydrate_tracks(&mut pl.tracks);
        Ok(pl)
    }

    pub fn search_tracks(&mut self, query: &str, limit: usize) -> Result<Vec<Track>, String> {
        let encoded = urlencoding::encode(query.trim());
        let url = format!(
            "https://api-v2.soundcloud.com/search/tracks?q={encoded}&limit={limit}&offset=0"
        );
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<Track> =
            serde_json::from_str(&text).map_err(|e| format!("Search parse error: {e}"))?;
        Ok(parsed.collection)
    }

    pub fn search_users(&mut self, query: &str, limit: usize) -> Result<Vec<UserProfile>, String> {
        let encoded = urlencoding::encode(query.trim());
        let url = format!(
            "https://api-v2.soundcloud.com/search/users?q={encoded}&limit={limit}&offset=0"
        );
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<UserProfile> =
            serde_json::from_str(&text).map_err(|e| format!("Search users parse error: {e}"))?;
        Ok(parsed.collection)
    }

    fn parse_playlist_search_collection(text: &str, label: &str) -> Result<Vec<Playlist>, String> {
        #[derive(Deserialize)]
        struct PlaylistWireLite {
            #[serde(default, deserialize_with = "de_opt_u64_id")]
            id: u64,
            #[serde(default)]
            urn: Option<String>,
            #[serde(default)]
            kind: Option<String>,
            #[serde(default)]
            title: String,
            #[serde(default)]
            short_title: Option<String>,
            #[serde(default)]
            artwork_url: Option<String>,
            #[serde(default)]
            calculated_artwork_url: Option<String>,
            #[serde(default)]
            track_count: Option<usize>,
            #[serde(default)]
            is_album: Option<bool>,
            #[serde(default)]
            user: Option<TrackUser>,
        }
        let parsed: CollectionResponse<PlaylistWireLite> = serde_json::from_str(text)
            .map_err(|e| format!("Search {label} parse error: {e}"))?;
        Ok(parsed
            .collection
            .into_iter()
            .map(|p| Playlist {
                id: p.id,
                urn: p.urn,
                kind: p.kind,
                title: p.title,
                short_title: p.short_title,
                description: None,
                artwork_url: p.artwork_url,
                calculated_artwork_url: p.calculated_artwork_url,
                track_count: p.track_count,
                is_album: p.is_album,
                user: p.user,
                tracks: Vec::new(),
            })
            .collect())
    }

    fn search_playlist_kind(
        &mut self,
        endpoint: &str,
        query: &str,
        limit: usize,
        label: &str,
    ) -> Result<Vec<Playlist>, String> {
        let encoded = urlencoding::encode(query.trim());
        let url = format!(
            "https://api-v2.soundcloud.com/search/{endpoint}?q={encoded}&limit={limit}&offset=0"
        );
        let text = self.get_json_str(&url, true)?;
        Self::parse_playlist_search_collection(&text, label)
    }

    pub fn search_playlists(&mut self, query: &str, limit: usize) -> Result<Vec<Playlist>, String> {
        self.search_playlist_kind("playlists_without_albums", query, limit, "playlists")
    }

    pub fn search_albums(&mut self, query: &str, limit: usize) -> Result<Vec<Playlist>, String> {
        self.search_playlist_kind("albums", query, limit, "albums")
    }

    pub fn get_user_profile(&mut self, user_id: u64) -> Result<UserProfile, String> {
        let url = format!("https://api-v2.soundcloud.com/users/{user_id}");
        let text = self.get_json_str(&url, true)?;
        serde_json::from_str(&text).map_err(|e| format!("User parse error: {e}"))
    }

    pub fn get_user_tracks(&mut self, user_id: u64, limit: usize) -> Result<Vec<Track>, String> {
        let url = format!("https://api-v2.soundcloud.com/users/{user_id}/tracks?limit={limit}&offset=0");
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<Track> =
            serde_json::from_str(&text).map_err(|e| format!("User tracks parse error: {e}"))?;
        Ok(parsed.collection)
    }

    pub fn get_user_toptracks(&mut self, user_id: u64, limit: usize) -> Result<Vec<Track>, String> {
        let url = format!("https://api-v2.soundcloud.com/users/{user_id}/toptracks?limit={limit}&offset=0");
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<Track> =
            serde_json::from_str(&text).map_err(|e| format!("User toptracks parse error: {e}"))?;
        Ok(parsed.collection)
    }

    pub fn get_user_playlists_only(&mut self, user_id: u64, limit: usize) -> Result<Vec<Playlist>, String> {
        let url = format!(
            "https://api-v2.soundcloud.com/users/{user_id}/playlists_without_albums?limit={limit}&offset=0"
        );
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<Playlist> =
            serde_json::from_str(&text).map_err(|e| format!("User playlists parse error: {e}"))?;
        Ok(parsed.collection)
    }

    pub fn get_user_albums(&mut self, user_id: u64, limit: usize) -> Result<Vec<Playlist>, String> {
        let url = format!("https://api-v2.soundcloud.com/users/{user_id}/albums?limit={limit}&offset=0");
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<Playlist> =
            serde_json::from_str(&text).map_err(|e| format!("User albums parse error: {e}"))?;
        Ok(parsed.collection)
    }

    pub fn get_user_reposts(&mut self, user_id: u64, limit: usize) -> Result<Vec<Track>, String> {
        let url = format!("https://api-v2.soundcloud.com/stream/users/{user_id}/reposts?limit={limit}");
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<StreamItem> =
            serde_json::from_str(&text).map_err(|e| format!("User reposts parse error: {e}"))?;
        let mut out = Vec::new();
        for item in parsed.collection {
            if let Some(t) = item.track {
                out.push(t);
            } else if let Some(p) = item.playlist {
                out.extend(p.tracks);
            }
        }
        Ok(out)
    }

    pub fn get_user_followings_ids(&mut self, user_id: u64) -> Result<Vec<u64>, String> {
        let url = format!("https://api-v2.soundcloud.com/users/{user_id}/followings/ids?limit=5000");
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<u64> =
            serde_json::from_str(&text).map_err(|e| format!("Following IDs parse error: {e}"))?;
        Ok(parsed.collection)
    }

    pub fn get_user_followings(&mut self, user_id: u64, limit: usize) -> Result<Vec<UserProfile>, String> {
        let url = format!("https://api-v2.soundcloud.com/users/{user_id}/followings?limit={limit}&offset=0");
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<UserProfile> =
            serde_json::from_str(&text).map_err(|e| format!("Followings parse error: {e}"))?;
        Ok(parsed.collection)
    }

    pub fn get_track_related(&mut self, track_id: u64, limit: usize) -> Result<Vec<Track>, String> {
        let url = format!("https://api-v2.soundcloud.com/tracks/{track_id}/related?limit={limit}&offset=0");
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<Track> =
            serde_json::from_str(&text).map_err(|e| format!("Related tracks parse error: {e}"))?;
        Ok(parsed.collection)
    }

    pub fn get_track_comments(&mut self, track_id: u64, limit: usize) -> Result<Vec<TrackComment>, String> {
        let url = format!(
            "https://api-v2.soundcloud.com/tracks/{track_id}/comments?limit={limit}&offset=0&threaded=1"
        );
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<TrackComment> =
            serde_json::from_str(&text).map_err(|e| format!("Comments parse error: {e}"))?;
        Ok(parsed.collection)
    }

    pub fn post_track_comment(
        &mut self,
        track_id: u64,
        body: &str,
        timestamp_ms: Option<u64>,
    ) -> Result<TrackComment, String> {
        let tok = self
            .oauth_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Sign in to post comments on SoundCloud.".to_string())?
            .to_string();
        let clean_body = body.trim();
        if clean_body.is_empty() {
            return Err("Comment cannot be empty.".into());
        }
        let cid = self.ensure_client_id()?;
        let url = format!(
            "https://api-v2.soundcloud.com/tracks/{track_id}/comments?client_id={cid}"
        );
        let payload = match timestamp_ms {
            Some(ts) => serde_json::json!({ "comment": { "body": clean_body, "timestamp": ts } }),
            None => serde_json::json!({ "comment": { "body": clean_body } }),
        };
        let resp = self
            .http
            .post(&url)
            .header(USER_AGENT, UA)
            .header(AUTHORIZATION, format!("OAuth {tok}"))
            .json(&payload)
            .send()
            .map_err(|e| format!("Comment post failed: {e}"))?;
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            if is_datadome_challenge(status, &text) {
                return Err(
                    "SoundCloud требует проверку DataDome CAPTCHA. Откройте трек в веб-окне SoundCloud.".into(),
                );
            }
            return Err(format!(
                "SoundCloud rejected comment ({status}): API token or track settings do not allow posting comments here."
            ));
        }
        serde_json::from_str(&text).map_err(|e| format!("Comment response parse error: {e}"))
    }

    pub fn set_follow(&mut self, target_user_id: u64, follow: bool) -> Result<(), String> {
        let tok = self
            .oauth_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Sign in to follow artists on SoundCloud.".to_string())?
            .to_string();
        let cid = self.ensure_client_id()?;
        let url = format!(
            "https://api-v2.soundcloud.com/me/followings/{target_user_id}?client_id={cid}"
        );
        let req = if follow {
            self.http.put(&url)
        } else {
            self.http.delete(&url)
        };
        let resp = req
            .header(USER_AGENT, UA)
            .header(AUTHORIZATION, format!("OAuth {tok}"))
            .send()
            .map_err(|e| format!("Follow request failed: {e}"))?;
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            if is_datadome_challenge(status, &text) {
                return Err(
                    "SoundCloud требует проверку DataDome. Нажмите «Open on SoundCloud», чтобы подписаться в веб-окне."
                        .into(),
                );
            }
            return Err(format!(
                "SoundCloud блокирует подписку через API ({status}), так как веб-клиент требует подпись. Откройте профиль в веб-окне SoundCloud."
            ));
        }
        Ok(())
    }

    pub fn update_my_profile(
        &mut self,
        user_urn: &str,
        full_name: &str,
        city: &str,
        description: &str,
    ) -> Result<UserProfile, String> {
        let tok = self
            .oauth_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Sign in to edit your profile.".to_string())?
            .to_string();
        let cid = self.ensure_client_id()?;
        let trimmed_name = full_name.trim();
        let (first_name, last_name) = match trimmed_name.split_once(' ') {
            Some((f, l)) => (f.trim(), l.trim()),
            None => (trimmed_name, ""),
        };
        let payload = serde_json::json!({
            "first_name": first_name,
            "last_name": last_name,
            "city": city.trim(),
            "description": description.trim(),
        });
        let url = format!("https://api-v2.soundcloud.com/users/{user_urn}?client_id={cid}");
        let resp = self
            .http
            .put(&url)
            .header(USER_AGENT, UA)
            .header(AUTHORIZATION, format!("OAuth {tok}"))
            .json(&payload)
            .send()
            .map_err(|e| format!("Profile update failed: {e}"))?;
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            return Err(format!(
                "SoundCloud rejected profile update ({status}): current OAuth session may lack write permission."
            ));
        }
        serde_json::from_str::<UserProfile>(&text).or_else(|_| self.get_me())
    }

    pub fn get_home_feed(
        &mut self,
        user_id: Option<u64>,
        fallback_seed_track_id: Option<u64>,
    ) -> HomeFeed {
        let mut feed = HomeFeed::default();
        let use_auth = user_id.is_some();

        // 1. Play history tracks & contexts (authenticated)
        if use_auth {
            #[derive(Deserialize)]
            struct HistoryTrackRow {
                #[serde(default)]
                played_at: u64,
                #[serde(default)]
                track: Option<Track>,
            }
            #[derive(Deserialize)]
            struct HistoryCtxRow {
                #[serde(default)]
                context_urn: Option<String>,
                #[serde(default)]
                playlist: Option<Playlist>,
                #[serde(default)]
                system_playlist: Option<Playlist>,
            }

            let mut ctx_map: std::collections::HashMap<u64, (String, Option<u64>, Option<String>)> =
                std::collections::HashMap::new();
            if let Ok(ctx_txt) =
                self.get_json_str("https://api-v2.soundcloud.com/me/play-history/contexts?limit=15", true)
            {
                if let Ok(parsed) = serde_json::from_str::<CollectionResponse<HistoryCtxRow>>(&ctx_txt) {
                    for row in parsed.collection {
                        let pl = row.playlist.or(row.system_playlist);
                        if let Some(p) = pl {
                            let label = p.title.clone();
                            let pid = (p.id > 0).then_some(p.id);
                            let purn = p.urn.clone().or(row.context_urn);
                            for t in &p.tracks {
                                ctx_map.insert(t.id, (label.clone(), pid, purn.clone()));
                            }
                        }
                    }
                }
            }

            if let Ok(ph_txt) =
                self.get_json_str("https://api-v2.soundcloud.com/me/play-history/tracks?limit=24", true)
            {
                if let Ok(parsed) = serde_json::from_str::<CollectionResponse<HistoryTrackRow>>(&ph_txt) {
                    let mut seen_ids = std::collections::HashSet::new();
                    for row in parsed.collection {
                        if let Some(t) = row.track {
                            if !t.title.is_empty() && seen_ids.insert(t.id) {
                                let (c_title, c_id, c_urn) = ctx_map
                                    .get(&t.id)
                                    .map(|(ct, cid, cu)| (Some(ct.clone()), *cid, cu.clone()))
                                    .unwrap_or((None, None, None));
                                feed.recently_played.push(PlayHistoryEntry {
                                    track: t,
                                    played_at: row.played_at,
                                    context_title: c_title,
                                    context_id: c_id,
                                    context_urn: c_urn,
                                });
                            }
                        }
                    }
                }
            }
        }

        // 2. Mixed selections (personalized tracks, suggested playlists, friends-of-friends)
        #[derive(Deserialize)]
        struct SelectionRaw {
            #[serde(default)]
            urn: String,
            #[serde(default)]
            title: String,
            #[serde(default)]
            items: Option<CollectionResponse<serde_json::Value>>,
        }

        let mut personalized_stations: Vec<Playlist> = Vec::new();
        let mut seen_pl_keys = std::collections::HashSet::new();
        let mut seen_user_ids = std::collections::HashSet::new();

        if let Ok(ms_txt) = self.get_json_str(
            "https://api-v2.soundcloud.com/mixed-selections?variant_version=1&limit=14",
            use_auth,
        ) {
            if let Ok(parsed) = serde_json::from_str::<CollectionResponse<SelectionRaw>>(&ms_txt) {
                for sel in parsed.collection {
                    let Some(items) = sel.items else { continue };
                    let urn_lc = sel.urn.to_lowercase();
                    let title_lc = sel.title.to_lowercase();

                    if urn_lc.contains("friends-of-friends") || title_lc.contains("crew") {
                        for v in items.collection {
                            if let Ok(u) = serde_json::from_value::<UserProfile>(v) {
                                if u.id > 0 && Some(u.id) != user_id && seen_user_ids.insert(u.id) {
                                    feed.artists_to_follow.push(u);
                                }
                            }
                        }
                        continue;
                    }

                    let is_personalized = urn_lc.contains("personalized-tracks") || title_lc.contains("more of what you like");
                    for v in items.collection {
                        let kind = v.get("kind").and_then(|k| k.as_str()).unwrap_or("");
                        if kind == "user" {
                            if let Ok(u) = serde_json::from_value::<UserProfile>(v) {
                                if u.id > 0 && Some(u.id) != user_id && seen_user_ids.insert(u.id) {
                                    feed.artists_to_follow.push(u);
                                }
                            }
                            continue;
                        }
                        if let Ok(pl) = serde_json::from_value::<Playlist>(v) {
                            if pl.title.trim().is_empty() {
                                continue;
                            }
                            let key = pl
                                .urn
                                .clone()
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| format!("id:{}", pl.id));
                            if is_personalized {
                                personalized_stations.push(pl.clone());
                            }
                            if seen_pl_keys.insert(key) {
                                feed.suggested_playlists.push(pl);
                            }
                        }
                    }
                }
            }
        }

        // 3. "More of what you like": real tracks similar to recently played / liked OR hydrated from personalized station
        let seed_tid = feed
            .recently_played
            .first()
            .map(|e| e.track.id)
            .or(fallback_seed_track_id);
        let mut seen_more_ids = std::collections::HashSet::new();
        if let Some(tid) = seed_tid {
            if let Ok(rel) = self.get_track_related(tid, 16) {
                for t in rel {
                    if !t.title.is_empty() && seen_more_ids.insert(t.id) {
                        feed.more_like_tracks.push(t);
                    }
                }
            }
        }
        if feed.more_like_tracks.len() < 8 {
            if let Some(st_pl) = personalized_stations.first() {
                if let Some(ref urn) = st_pl.urn {
                    if let Ok(full_st) = self.get_system_playlist(urn) {
                        for t in full_st.tracks {
                            if !t.title.is_empty() && seen_more_ids.insert(t.id) {
                                feed.more_like_tracks.push(t);
                                if feed.more_like_tracks.len() >= 18 {
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
        feed.more_like_playlists = personalized_stations.into_iter().take(12).collect();

        // 4. "New Tracks": real stream from followed artists (or trending charts for guests)
        if use_auth {
            if let Ok(stream) = self.get_stream(32) {
                let mut seen_new = std::collections::HashSet::new();
                for t in stream {
                    if !t.title.is_empty() && seen_new.insert(t.id) {
                        feed.new_tracks.push(t);
                    }
                }
            }
        }
        if feed.new_tracks.is_empty() {
            if let Ok(charts) = self.get_trending_charts(20) {
                feed.new_tracks = charts;
            }
        }
        if feed.more_like_tracks.is_empty() && !feed.new_tracks.is_empty() {
            feed.more_like_tracks = feed.new_tracks.iter().take(14).cloned().collect();
        }

        // 5. Fallback for Artists You Should Follow via relatedartists on user or followed artist
        if feed.artists_to_follow.is_empty() {
            if let Some(uid) = user_id {
                if let Ok(txt) = self.get_json_str(
                    &format!("https://api-v2.soundcloud.com/users/{uid}/relatedartists?limit=12"),
                    true,
                ) {
                    if let Ok(parsed) = serde_json::from_str::<CollectionResponse<UserProfile>>(&txt) {
                        feed.artists_to_follow = parsed.collection;
                    }
                }
            }
        }

        feed.suggested_playlists.truncate(20);
        feed.artists_to_follow.truncate(14);
        feed
    }

    pub fn get_playlist_any(
        &mut self,
        playlist_id: Option<u64>,
        urn: Option<&str>,
    ) -> Result<Playlist, String> {
        if let Some(u) = urn.filter(|s| s.contains("system-playlists")) {
            return self.get_system_playlist(u);
        }
        if let Some(id) = playlist_id.filter(|&id| id > 0) {
            return self.get_playlist_tracks(id);
        }
        if let Some(u) = urn.filter(|s| !s.trim().is_empty()) {
            return self.get_system_playlist(u);
        }
        Err("Missing playlist identifier".into())
    }

    pub fn get_trending_charts(&mut self, limit: usize) -> Result<Vec<Track>, String> {
        #[derive(Deserialize)]
        struct SelectionPlaylist {
            #[serde(default, deserialize_with = "de_opt_u64_id")]
            id: u64,
            #[serde(default)]
            urn: Option<String>,
        }
        #[derive(Deserialize)]
        struct SelectionItems {
            #[serde(default = "Vec::new")]
            collection: Vec<SelectionPlaylist>,
        }
        #[derive(Deserialize)]
        struct MixedSelection {
            items: Option<SelectionItems>,
        }

        let url = "https://api-v2.soundcloud.com/mixed-selections?variant_version=1&limit=5";
        if let Ok(text) = self.get_json_str(url, false) {
            if let Ok(parsed) = serde_json::from_str::<CollectionResponse<MixedSelection>>(&text) {
                for sel in parsed.collection {
                    if let Some(items) = sel.items {
                        for pl_stub in items.collection {
                            if let Ok(mut pl) = self.get_playlist_any(
                                (pl_stub.id > 0).then_some(pl_stub.id),
                                pl_stub.urn.as_deref(),
                            ) {
                                if !pl.tracks.is_empty() {
                                    pl.tracks.truncate(limit);
                                    return Ok(pl.tracks);
                                }
                            }
                        }
                    }
                }
            }
        }

        self.search_tracks("trending", limit)
    }

    fn require_oauth_token(&self, msg: &str) -> Result<String, String> {
        self.oauth_token
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| msg.to_string())
    }

    pub fn set_like(&mut self, user_id: u64, track_id: u64, like: bool) -> Result<(), String> {
        let tok = self.require_oauth_token("Войдите в аккаунт, чтобы ставить лайки")?;
        let cid = self.ensure_client_id()?;
        let url = format!(
            "https://api-v2.soundcloud.com/users/{user_id}/track_likes/{track_id}?client_id={cid}"
        );
        let req = if like {
            self.http.put(&url)
        } else {
            self.http.delete(&url)
        };
        let resp = req
            .header(USER_AGENT, UA)
            .header(AUTHORIZATION, format!("OAuth {tok}"))
            .send()
            .map_err(|e| format!("Like request failed: {e}"))?;
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            if is_datadome_challenge(status, &text) {
                return Err(
                    "SoundCloud заблокировал лайк через API антибот-капчей DataDome (403). Откройте трек в веб-окне SoundCloud."
                        .into(),
                );
            }
            if status.as_u16() == 403 {
                return Err(
                    "SoundCloud отклонил лайк через API (403 Forbidden). Откройте трек в веб-окне SoundCloud."
                        .into(),
                );
            }
            return Err(format!("Failed to update like: {status}"));
        }
        Ok(())
    }

    pub fn get_activities(
        &mut self,
        filter: Option<&str>,
        next_href: Option<&str>,
        limit: usize,
    ) -> Result<NotificationPage, String> {
        self.require_oauth_token("Sign in to view SoundCloud notifications.")?;
        let url = if let Some(next) = next_href.filter(|u| u.starts_with("https://api-v2.soundcloud.com/")) {
            next.to_string()
        } else {
            match filter.map(str::trim).filter(|f| !f.is_empty() && *f != "all") {
                Some(f) if matches!(f, "likes" | "reposts" | "follows" | "comments") => {
                    format!("https://api-v2.soundcloud.com/activities/{f}?limit={limit}")
                }
                _ => format!("https://api-v2.soundcloud.com/activities?limit={limit}"),
            }
        };
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<NotificationActivity> =
            serde_json::from_str(&text).map_err(|e| format!("Activities parse error: {e}"))?;
        Ok(NotificationPage {
            items: parsed.collection,
            next_href: parsed.next_href,
        })
    }

    pub fn get_conversations(
        &mut self,
        user_id: u64,
        next_href: Option<&str>,
        limit: usize,
    ) -> Result<ConversationPage, String> {
        self.require_oauth_token("Sign in to open SoundCloud messages.")?;
        let url = if let Some(next) = next_href.filter(|u| u.starts_with("https://api-v2.soundcloud.com/")) {
            next.to_string()
        } else {
            format!("https://api-v2.soundcloud.com/users/{user_id}/conversations?limit={limit}")
        };
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<ConversationSummary> =
            serde_json::from_str(&text).map_err(|e| format!("Conversations parse error: {e}"))?;
        Ok(ConversationPage {
            items: parsed.collection,
            next_href: parsed.next_href,
        })
    }

    pub fn get_unread_conversation_ids(&mut self, user_id: u64) -> Result<Vec<String>, String> {
        self.require_oauth_token("Sign in to check unread messages.")?;
        let url = format!(
            "https://api-v2.soundcloud.com/users/{user_id}/conversations/unread?force=1"
        );
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<ConversationSummary> =
            serde_json::from_str(&text).map_err(|e| format!("Unread conversations parse error: {e}"))?;
        Ok(parsed.collection.into_iter().map(|c| c.id).collect())
    }

    pub fn get_conversation_messages(
        &mut self,
        user_id: u64,
        other_user_id: u64,
        next_href: Option<&str>,
        limit: usize,
    ) -> Result<ConversationMessagesPage, String> {
        self.require_oauth_token("Sign in to view conversation messages.")?;
        let url = if let Some(next) = next_href.filter(|u| u.starts_with("https://api-v2.soundcloud.com/")) {
            next.to_string()
        } else {
            format!(
                "https://api-v2.soundcloud.com/users/{user_id}/conversations/{other_user_id}/messages?limit={limit}&linked_partitioning=1"
            )
        };
        let text = self.get_json_str(&url, true)?;
        let parsed: CollectionResponse<ConversationMessage> =
            serde_json::from_str(&text).map_err(|e| format!("Messages parse error: {e}"))?;
        Ok(ConversationMessagesPage {
            items: parsed.collection,
            next_href: parsed.next_href,
        })
    }

    pub fn send_conversation_message(
        &mut self,
        user_id: u64,
        other_user_id: u64,
        contents: &str,
    ) -> Result<Option<ConversationMessage>, String> {
        let tok = self.require_oauth_token("Sign in to send messages on SoundCloud.")?;
        let clean = contents.trim();
        if clean.is_empty() {
            return Err("Message cannot be empty.".into());
        }
        let cid = self.ensure_client_id()?;
        let url = format!(
            "https://api-v2.soundcloud.com/users/{user_id}/conversations/{other_user_id}?client_id={cid}"
        );
        let resp = self
            .http
            .post(&url)
            .header(USER_AGENT, UA)
            .header(AUTHORIZATION, format!("OAuth {tok}"))
            .json(&serde_json::json!({ "contents": clean }))
            .send()
            .map_err(|e| format!("Message send failed: {e}"))?;
        let status = resp.status();
        let text = resp.text().unwrap_or_default();
        if !status.is_success() {
            if is_datadome_challenge(status, &text) {
                return Err(
                    "SoundCloud заблокировал отправку через API антибот-капчей DataDome (403). Откройте чат в веб-окне SoundCloud для отправки."
                        .into(),
                );
            }
            return Err(format!(
                "SoundCloud отклонил отправку сообщения ({status}). Попробуйте открыть чат в веб-окне SoundCloud."
            ));
        }
        Ok(serde_json::from_str::<ConversationMessage>(&text).ok())
    }

    pub fn set_conversation_read(
        &mut self,
        user_id: u64,
        other_user_id: u64,
        read: bool,
    ) -> Result<(), String> {
        let tok = self.require_oauth_token("Sign in to update conversation state.")?;
        let cid = self.ensure_client_id()?;
        let url = format!(
            "https://api-v2.soundcloud.com/users/{user_id}/conversations/{other_user_id}?client_id={cid}"
        );
        let resp = self
            .http
            .put(&url)
            .header(USER_AGENT, UA)
            .header(AUTHORIZATION, format!("OAuth {tok}"))
            .json(&serde_json::json!({ "read": read }))
            .send()
            .map_err(|e| format!("Conversation state update failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Failed to update conversation read state: {}", resp.status()));
        }
        Ok(())
    }

    pub fn resolve_soundcloud_url(&mut self, raw_url: &str) -> Result<ResolvedEntity, String> {
        let mut clean = raw_url.trim().trim_end_matches(&[')', ']', ',', '.', ';', '"', '\''][..]).to_string();
        if !clean.starts_with("https://") && !clean.starts_with("http://") {
            clean = format!("https://{clean}");
        } else if clean.starts_with("http://") {
            clean = clean.replacen("http://", "https://", 1);
        }
        if !is_allowed_soundcloud_page_url(&clean) {
            return Err("Unsupported SoundCloud URL host".into());
        }

        // Expand on.soundcloud.com shortlinks when needed
        if let Ok(parsed) = reqwest::Url::parse(&clean) {
            if parsed.host_str() == Some("on.soundcloud.com") {
                if let Ok(resp) = self.http.get(&clean).header(USER_AGENT, UA).send() {
                    let final_url = resp.url().as_str().to_string();
                    if is_allowed_soundcloud_page_url(&final_url)
                        && !final_url.contains("on.soundcloud.com/")
                    {
                        clean = final_url;
                    } else if let Ok(html) = resp.text() {
                        if let Ok(re) = Regex::new(r#"https://soundcloud\.com/[a-zA-Z0-9_./-]+"#) {
                            if let Some(m) = re.find(&html) {
                                clean = m.as_str().to_string();
                            }
                        }
                    }
                }
            }
        }

        if let Some((base, _)) = clean.split_once('?') {
            clean = base.to_string();
        }
        if !is_allowed_soundcloud_page_url(&clean) {
            return Err("Resolved URL is not a SoundCloud page".into());
        }

        let encoded = urlencoding::encode(&clean);
        let url = format!("https://api-v2.soundcloud.com/resolve?url={encoded}");
        let text = self.get_json_str(&url, true)?;
        let val: serde_json::Value =
            serde_json::from_str(&text).map_err(|e| format!("Resolve parse error: {e}"))?;
        let kind = val.get("kind").and_then(|k| k.as_str()).unwrap_or("");
        match kind {
            "track" => {
                let t: Track =
                    serde_json::from_value(val).map_err(|e| format!("Track resolve error: {e}"))?;
                Ok(ResolvedEntity::Track(t))
            }
            "playlist" | "system-playlist" => {
                let mut pl: Playlist = serde_json::from_value(val)
                    .map_err(|e| format!("Playlist resolve error: {e}"))?;
                self.hydrate_tracks(&mut pl.tracks);
                Ok(ResolvedEntity::Playlist(pl))
            }
            _ => Err(format!("Unsupported resolved kind: {kind}")),
        }
    }

    pub fn get_track(&mut self, track_id: u64) -> Result<Track, String> {
        let url = format!("https://api-v2.soundcloud.com/tracks/{track_id}");
        let text = self.get_json_str(&url, true)?;
        serde_json::from_str(&text).map_err(|e| format!("Track parse error: {e}"))
    }

    pub fn resolve_track_audio(&mut self, track: &Track) -> Result<ResolvedAudio, String> {
        let mut track_auth = track.track_authorization.clone();
        // Hydrate track transcodings if missing
        let transcodings = if track.media.transcodings.is_empty() {
            let url = format!("https://api-v2.soundcloud.com/tracks/{}", track.id);
            let text = self.get_json_str(&url, true)?;
            let full: Track =
                serde_json::from_str(&text).map_err(|e| format!("Track parse error: {e}"))?;
            if track_auth.is_none() {
                track_auth = full.track_authorization;
            }
            full.media.transcodings
        } else {
            track.media.transcodings.clone()
        };

        // Rank transcodings: progressive MP3 -> unencrypted HLS AAC/MP4 -> unencrypted HLS MP3 -> other unencrypted HLS
        let mut ordered: Vec<&Transcoding> = transcodings
            .iter()
            .filter(|t| !t.format.protocol.contains("encrypted"))
            .collect();

        ordered.sort_by_key(|t| {
            let proto = t.format.protocol.as_str();
            let mime = t.format.mime_type.as_str();
            if proto == "progressive" && mime.contains("mpeg") {
                0
            } else if proto == "hls" && mime.contains("mp4") {
                1
            } else if proto == "hls" && mime.contains("mpeg") {
                2
            } else if proto == "progressive" {
                3
            } else {
                4
            }
        });

        let mut last_err = String::new();
        for t in ordered {
            let mut tc_url = t.url.clone();
            if let Some(auth) = &track_auth {
                if !auth.is_empty() && !tc_url.contains("track_authorization=") {
                    let sep = if tc_url.contains('?') { '&' } else { '?' };
                    tc_url = format!("{tc_url}{sep}track_authorization={auth}");
                }
            }

            match self.get_json_str(&tc_url, true) {
                Ok(raw) => {
                    if let Ok(parsed) = serde_json::from_str::<StreamUrlResponse>(&raw) {
                        if t.format.protocol == "progressive" {
                            return Ok(ResolvedAudio::ProgressiveMp3(parsed.url));
                        } else {
                            return Ok(ResolvedAudio::HlsPlaylist {
                                url: parsed.url,
                                mime_type: t.format.mime_type.clone(),
                            });
                        }
                    }
                }
                Err(e) => {
                    last_err = e;
                }
            }
        }

        if !last_err.is_empty() {
            Err(last_err)
        } else {
            Err("У этого трека нет доступного аудиопотока (возможно, Go+ или ограничение региона).".into())
        }
    }

    #[allow(dead_code)]
    pub fn fetch_waveform(&self, url: &str) -> Option<Vec<f32>> {
        let resp = self.http.get(url).header(USER_AGENT, UA).send().ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let parsed: WaveformResponse = resp.json().ok()?;
        if parsed.samples.is_empty() {
            return None;
        }
        let max_v = if parsed.height > 0.0 {
            parsed.height
        } else {
            parsed.samples.iter().copied().fold(1.0_f32, f32::max)
        };
        Some(
            parsed
                .samples
                .into_iter()
                .map(|s| (s / max_v).clamp(0.05, 1.0))
                .collect(),
        )
    }

    #[allow(dead_code)]
    pub fn fetch_bytes(&self, url: &str) -> Result<Vec<u8>, String> {
        let resp = self
            .http
            .get(url)
            .header(USER_AGENT, UA)
            .send()
            .map_err(|e| format!("Download failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("HTTP error {}", resp.status()));
        }
        resp.bytes()
            .map(|b| b.to_vec())
            .map_err(|e| format!("Read bytes failed: {e}"))
    }

    pub fn fetch_waveform_peaks(&self, waveform_url: &str) -> Result<Vec<f32>, String> {
        let parsed = reqwest::Url::parse(waveform_url.trim())
            .map_err(|_| "Invalid waveform URL".to_string())?;
        if parsed.scheme() != "https" {
            return Err("Blocked non-HTTPS waveform URL".into());
        }
        let host = parsed
            .host_str()
            .map(|h| h.to_ascii_lowercase())
            .unwrap_or_default();
        if host != "wave.sndcdn.com" && !host.ends_with(".sndcdn.com") {
            return Err("Untrusted waveform host".into());
        }
        let resp = self
            .http
            .get(waveform_url.trim())
            .header(USER_AGENT, UA)
            .timeout(Duration::from_secs(6))
            .send()
            .map_err(|e| format!("Waveform fetch failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Waveform HTTP {}", resp.status()));
        }
        let body = resp
            .bytes()
            .map_err(|e| format!("Waveform read error: {e}"))?;
        if body.len() > 256 * 1024 {
            return Err("Waveform JSON too large".into());
        }
        let wf: WaveformResponse =
            serde_json::from_slice(&body).map_err(|e| format!("Waveform parse failed: {e}"))?;
        let norm = if wf.height > 1.0 { wf.height } else { 1.0 };
        Ok(wf
            .samples
            .into_iter()
            .map(|v| (v.max(0.0) / norm).clamp(0.0, 1.0))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_system_playlist_urn_id_and_comment_timestamp() {
        let sp_json = r#"{
            "id": "soundcloud:system-playlists:personalized-tracks:1456240975:544546455",
            "urn": "soundcloud:system-playlists:personalized-tracks:1456240975:544546455",
            "title": "Related tracks: test",
            "calculated_artwork_url": "https://i1.sndcdn.com/artworks-abc-large.jpg",
            "tracks": []
        }"#;
        let pl: Playlist = serde_json::from_str(sp_json).expect("system-playlist json");
        assert_eq!(pl.id, 544546455);
        assert_eq!(pl.best_artwork(), Some("https://i1.sndcdn.com/artworks-abc-large.jpg"));

        let cm_json = r#"{"id": 99, "body": "drop hits hard", "created_at": "2026-01-01T00:00:00Z", "timestamp": 75400}"#;
        let cm: TrackComment = serde_json::from_str(cm_json).expect("comment json");
        assert_eq!(cm.timestamp, Some(75400));
        assert_eq!(cm.body, "drop hits hard");

        let prof: UserProfile = serde_json::from_str(r#"{"id": 42, "username": "sedativ", "first_name": "Alex", "last_name": "K"}"#).unwrap();
        assert_eq!(prof.display_name(), "Alex K");

        let search_pl_json = r#"{
            "collection": [{
                "id": 1600816360,
                "title": "Aggressive Phonk",
                "tracks": [
                    {"id": 111, "title": "Full track", "duration": 180000},
                    {"id": 222, "kind": "track", "monetization_model": "NOT_APPLICABLE", "policy": "ALLOW"}
                ]
            }]
        }"#;
        let parsed: CollectionResponse<Playlist> = serde_json::from_str(search_pl_json).expect("stub tracks in playlist");
        assert_eq!(parsed.collection.len(), 1);
        assert_eq!(parsed.collection[0].tracks.len(), 2);

        let mut sc = SoundCloudClient::new(None, None);
        let pls = sc.search_playlists("phonk", 5).expect("live search_playlists");
        assert!(!pls.is_empty(), "expected live playlist search results");
        let albs = sc.search_albums("phonk", 5).expect("live search_albums");
        assert!(!albs.is_empty(), "expected live album search results");
    }

    #[test]
    fn parses_notifications_and_conversations_and_resolves_links() {
        let act_json = r#"{
            "collection": [
                {
                    "uuid": "u-1",
                    "type": "affiliation",
                    "created_at": "2026-12-13T22:34:07Z",
                    "user": {"id": 333896944, "username": "T.Rocco"}
                },
                {
                    "uuid": "u-2",
                    "type": "mention",
                    "created_at": "2026-11-15T11:48:24Z",
                    "user": {"id": 100, "username": "CLXUDA"},
                    "comment": {
                        "id": 2617345077,
                        "body": "@timofej: thank you",
                        "timestamp": 27185,
                        "track": {"id": 2273694479, "title": "Track A", "duration": 90000}
                    }
                }
            ]
        }"#;
        let acts: CollectionResponse<NotificationActivity> =
            serde_json::from_str(act_json).expect("activities parse");
        assert_eq!(acts.collection.len(), 2);
        assert_eq!(acts.collection[0].activity_type, "affiliation");
        assert_eq!(
            acts.collection[1]
                .comment
                .as_ref()
                .and_then(|c| c.track.as_ref())
                .map(|t| t.id),
            Some(2273694479)
        );

        let conv_json = r#"{
            "collection": [{
                "id": "1456240975:709760086",
                "read": false,
                "users": [
                    {"id": 1456240975, "username": "me"},
                    {"id": 709760086, "username": "@epilepsia"}
                ],
                "last_message": {
                    "content": "https://soundcloud.com/tempsssd/exodia-celestia-super-slowed",
                    "conversation_id": "1456240975:709760086",
                    "sender_urn": "soundcloud:users:709760086",
                    "sent_at": "2026-12-13T15:26:51.000Z"
                }
            }]
        }"#;
        let convs: CollectionResponse<ConversationSummary> =
            serde_json::from_str(conv_json).expect("conversations parse");
        assert_eq!(convs.collection[0].other_user_id(1456240975), 709760086);
        assert_eq!(
            convs.collection[0].other_user(1456240975).map(|u| u.username.as_str()),
            Some("@epilepsia")
        );
        assert_eq!(
            convs.collection[0]
                .last_message
                .as_ref()
                .map(|m| m.sender_id()),
            Some(709760086)
        );
        assert!(is_allowed_soundcloud_page_url("https://on.soundcloud.com/6KM2UFdO4l2DrRP6oM"));
        assert!(!is_allowed_soundcloud_page_url("https://evil.example.com/track"));

        let pl_search_json = r#"{
            "collection": [{
                "id": 987654321,
                "urn": "soundcloud:playlists:987654321",
                "title": "UTOPIA",
                "track_count": 19,
                "is_album": true,
                "description": "Long description skipped in lite parser",
                "user": { "id": 555, "username": "Travis Scott" },
                "tracks": [
                    { "id": 1001, "title": "HYAENA", "duration": 222000, "media": { "transcodings": [] } },
                    { "id": 1002, "title": "THANK GOD", "duration": 184000 }
                ]
            }]
        }"#;
        let pls = SoundCloudClient::parse_playlist_search_collection(pl_search_json, "albums")
            .expect("lite playlist search parse");
        assert_eq!(pls.len(), 1);
        assert_eq!(pls[0].id, 987654321);
        assert_eq!(pls[0].title, "UTOPIA");
        assert_eq!(pls[0].track_count, Some(19));
        assert_eq!(pls[0].is_album, Some(true));
        assert!(pls[0].description.is_none());
        assert!(pls[0].tracks.is_empty());

        assert!(is_datadome_challenge(
            reqwest::StatusCode::FORBIDDEN,
            r#"{"url":"https://geo.captcha-delivery.com/captcha/?initialCid=abc"}"#
        ));
        assert!(!is_datadome_challenge(reqwest::StatusCode::NOT_FOUND, ""));
    }
}
