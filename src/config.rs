use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

pub const EQ_BANDS_HZ: [f32; 10] = [
    32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EqPreset {
    pub name: String,
    pub preamp_db: f32,
    pub gains_db: [f32; 10],
}

#[allow(dead_code)]
impl EqPreset {
    pub fn built_in_presets() -> Vec<EqPreset> {
        vec![
            EqPreset {
                name: "Flat".into(),
                preamp_db: 0.0,
                gains_db: [0.0; 10],
            },
            EqPreset {
                name: "Bass Boost".into(),
                preamp_db: -2.0,
                gains_db: [6.5, 5.5, 4.0, 2.0, 0.5, 0.0, 0.0, 0.5, 1.0, 1.5],
            },
            EqPreset {
                name: "Vocal".into(),
                preamp_db: -1.0,
                gains_db: [-2.5, -2.0, -1.0, 1.0, 3.5, 4.5, 4.0, 2.5, 1.0, 0.0],
            },
            EqPreset {
                name: "Electronic".into(),
                preamp_db: -2.0,
                gains_db: [5.5, 4.5, 2.0, 0.0, -1.5, 1.0, 2.5, 4.0, 5.0, 5.5],
            },
            EqPreset {
                name: "Rock".into(),
                preamp_db: -2.0,
                gains_db: [4.5, 3.5, 1.5, -1.0, -1.5, 0.5, 2.5, 4.0, 4.5, 4.0],
            },
            EqPreset {
                name: "Pop".into(),
                preamp_db: -1.0,
                gains_db: [-1.0, 1.5, 3.0, 3.5, 1.5, -1.0, -0.5, 1.5, 2.5, 2.5],
            },
            EqPreset {
                name: "Acoustic".into(),
                preamp_db: 0.0,
                gains_db: [2.5, 2.0, 1.0, 0.5, 1.5, 1.0, 2.0, 3.0, 2.5, 1.5],
            },
            EqPreset {
                name: "Late Night".into(),
                preamp_db: -1.0,
                gains_db: [3.5, 3.0, 2.0, 1.0, 0.0, -0.5, -1.5, -2.5, -3.5, -4.5],
            },
        ]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EqSettings {
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub auto_headroom: bool,
    pub active_preset: String,
    pub preamp_db: f32,
    pub gains_db: [f32; 10],
    pub custom_presets: Vec<EqPreset>,
}

fn default_true() -> bool {
    true
}

impl Default for EqSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_headroom: true,
            active_preset: "Flat".into(),
            preamp_db: 0.0,
            gains_db: [0.0; 10],
            custom_presets: Vec::new(),
        }
    }
}

fn default_font_preset() -> String {
    "studio".into()
}

fn default_font_family() -> String {
    "Instrument Sans".into()
}

fn default_font_weight() -> u16 {
    400
}

fn default_one_f32() -> f32 {
    1.0
}

fn default_transition_ms() -> u32 {
    1000
}

fn default_startup_tab() -> String {
    "home".into()
}

fn default_discord_client_id() -> String {
    "802958833214423081".into()
}

pub const DEFAULT_UPDATE_REPO: &str = "nnsedative/RustCloud";

fn default_update_repo() -> String {
    option_env!("RUSTCLOUD_UPDATE_REPO")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(DEFAULT_UPDATE_REPO)
        .to_string()
}

fn default_auto_update_mode() -> String {
    "auto".into()
}

fn default_crossfade_secs() -> f32 {
    4.0
}

fn default_crossfade_curve() -> String {
    "equal_power".into()
}

fn default_crossfade_mode() -> String {
    "normal".into()
}

fn default_presence_endpoint() -> String {
    option_env!("RUSTCLOUD_PRESENCE_URL")
        .unwrap_or("")
        .trim()
        .to_string()
}

pub fn generate_install_id() -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    hasher.update(now.to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    let local_addr: usize = &hasher as *const _ as usize;
    hasher.update(local_addr.to_le_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(32);
    for b in &digest[..16] {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn default_progress_style() -> String {
    "pill".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    pub theme_id: String,
    pub accent_hex: String,
    pub bg_hex: String,
    pub panel_hex: String,
    pub text_hex: String,
    pub glass_opacity: f32,  // 0.25 .. 1.0
    pub glass_blur_px: f32,  // 0 .. 40
    pub border_glow: f32,    // 0.0 .. 1.0
    pub corner_radius: f32,  // 4 .. 24
    pub liquid_glass: bool,
    pub backdrop_mode: String, // "acrylic" | "mica" | "blur" | "solid"
    pub compact_rows: bool,
    pub ui_scale: f32,
    pub always_on_top: bool,
    #[serde(default = "default_font_preset")]
    pub font_preset: String, // legacy preset id
    #[serde(default = "default_font_family")]
    pub font_family: String,
    #[serde(default = "default_font_weight")]
    pub font_weight: u16,
    #[serde(default)]
    pub font_italic: bool,
    #[serde(default = "default_progress_style")]
    pub progress_style: String, // "waveform" | "pill" | "segmented" | "glow"
    #[serde(default = "default_true")]
    pub dynamic_ambient: bool,
    #[serde(default = "default_one_f32")]
    pub ambient_bg_intensity: f32,
    #[serde(default = "default_one_f32")]
    pub ambient_glow_intensity: f32,
    #[serde(default = "default_transition_ms")]
    pub ambient_transition_ms: u32,
    #[serde(default = "default_true")]
    pub show_quality_badges: bool,
    #[serde(default = "default_startup_tab")]
    pub startup_tab: String,
    #[serde(default = "default_true")]
    pub show_notif_badge: bool,
    #[serde(default = "default_true")]
    pub show_chat_badge: bool,
    #[serde(default = "default_true")]
    pub discord_rpc: bool,
    #[serde(default)]
    pub discord_hide_paused: bool,
    #[serde(default = "default_true")]
    pub discord_show_button: bool,
    #[serde(default = "default_discord_client_id")]
    pub discord_client_id: String,
    #[serde(default = "default_update_repo")]
    pub update_repo: String,
    #[serde(default = "default_auto_update_mode")]
    pub auto_update_mode: String, // "auto" | "notify" | "off"
    #[serde(default = "default_true")]
    pub crossfade_enabled: bool,
    #[serde(default = "default_crossfade_mode")]
    pub crossfade_mode: String, // "off" | "normal" | "smart"
    #[serde(default = "default_crossfade_secs")]
    pub crossfade_secs: f32, // 1.0 ..= 12.0
    #[serde(default = "default_true")]
    pub crossfade_on_skip: bool,
    #[serde(default = "default_crossfade_curve")]
    pub crossfade_curve: String, // "equal_power" | "linear"
    #[serde(default = "default_true")]
    pub smart_crossfade_bpm: bool,
    #[serde(default = "default_true")]
    pub smart_crossfade_key: bool,
    #[serde(default = "default_true")]
    pub smart_crossfade_vocal_eq: bool,
    #[serde(default)]
    pub winter_theme: bool,
    #[serde(default)]
    pub low_resource_mode: bool,
    #[serde(default = "default_true")]
    pub presence_enabled: bool,
    #[serde(default)]
    pub presence_invisible: bool,
    #[serde(default = "default_true")]
    pub presence_share_activity: bool,
    #[serde(default = "default_presence_endpoint")]
    pub presence_endpoint: String,
}

impl UiSettings {
    pub fn normalize(&mut self) {
        let mode = self.crossfade_mode.trim().to_ascii_lowercase();
        self.crossfade_mode = match mode.as_str() {
            "off" | "normal" | "smart" => mode,
            _ => {
                if self.crossfade_enabled {
                    "normal".into()
                } else {
                    "off".into()
                }
            }
        };
        if !self.crossfade_enabled && self.crossfade_mode == "normal" {
            self.crossfade_mode = "off".into();
        }
        self.crossfade_enabled = self.crossfade_mode != "off";
        self.crossfade_secs = self.crossfade_secs.clamp(1.0, 12.0);
        if self.crossfade_curve != "linear" {
            self.crossfade_curve = "equal_power".into();
        }
    }
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme_id: "espresso".into(),
            accent_hex: "#ff5c1a".into(),
            bg_hex: "#161513".into(),
            panel_hex: "#1c1a18".into(),
            text_hex: "#efe9de".into(),
            glass_opacity: 0.88,
            glass_blur_px: 18.0,
            border_glow: 0.15,
            corner_radius: 14.0,
            liquid_glass: true,
            backdrop_mode: "acrylic".into(),
            compact_rows: false,
            ui_scale: 1.0,
            always_on_top: false,
            font_preset: default_font_preset(),
            font_family: default_font_family(),
            font_weight: default_font_weight(),
            font_italic: false,
            progress_style: default_progress_style(),
            dynamic_ambient: true,
            ambient_bg_intensity: 1.0,
            ambient_glow_intensity: 1.0,
            ambient_transition_ms: 1000,
            show_quality_badges: true,
            startup_tab: default_startup_tab(),
            show_notif_badge: true,
            show_chat_badge: true,
            discord_rpc: true,
            discord_hide_paused: false,
            discord_show_button: true,
            discord_client_id: default_discord_client_id(),
            update_repo: default_update_repo(),
            auto_update_mode: default_auto_update_mode(),
            crossfade_enabled: true,
            crossfade_mode: default_crossfade_mode(),
            crossfade_secs: default_crossfade_secs(),
            crossfade_on_skip: true,
            crossfade_curve: default_crossfade_curve(),
            smart_crossfade_bpm: true,
            smart_crossfade_key: true,
            smart_crossfade_vocal_eq: true,
            winter_theme: false,
            low_resource_mode: false,
            presence_enabled: true,
            presence_invisible: false,
            presence_share_activity: true,
            presence_endpoint: default_presence_endpoint(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub oauth_token: Option<String>,
    pub client_id: Option<String>,
    pub volume: f32,
    #[serde(default)]
    pub output_device: Option<String>,
    #[serde(default)]
    pub last_seen_activity_at: Option<String>,
    #[serde(default = "generate_install_id")]
    pub install_id: String,
    pub eq: EqSettings,
    #[serde(default)]
    pub ui: UiSettings,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            oauth_token: None,
            client_id: None,
            volume: 0.85,
            output_device: None,
            last_seen_activity_at: None,
            install_id: generate_install_id(),
            eq: EqSettings::default(),
            ui: UiSettings::default(),
        }
    }
}

impl AppConfig {
    pub fn config_path() -> Option<PathBuf> {
        ProjectDirs::from("com", "rustcloud", "RustCloud")
            .map(|dirs| dirs.config_dir().join("config_v2.json"))
    }

    pub fn webview_data_dir() -> Option<PathBuf> {
        let leaf = if cfg!(windows) { "WebView2" } else { "WebKit" };
        let dir = ProjectDirs::from("com", "rustcloud", "RustCloud")
            .map(|dirs| dirs.data_local_dir().join(leaf))?;
        let _ = fs::create_dir_all(&dir);
        Some(dir)
    }

    pub fn load() -> Self {
        // First try v2 config, else migrate token/eq from v1 config.json
        if let Some(path) = Self::config_path() {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(mut parsed) = serde_json::from_str::<Self>(&raw) {
                    if parsed.install_id.trim().is_empty() {
                        parsed.install_id = generate_install_id();
                    }
                    parsed.ui.normalize();
                    return parsed;
                }
            }
            if let Some(v1_path) = path.parent().map(|p| p.join("config.json")) {
                if let Ok(raw_v1) = fs::read_to_string(v1_path) {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_v1) {
                        let mut cfg = Self::default();
                        cfg.oauth_token = val
                            .get("oauth_token")
                            .and_then(|v| v.as_str())
                            .map(str::to_string);
                        cfg.client_id = val
                            .get("client_id")
                            .and_then(|v| v.as_str())
                            .map(str::to_string);
                        if let Some(vol) = val.get("volume").and_then(|v| v.as_f64()) {
                            cfg.volume = vol as f32;
                        }
                        cfg.ui.normalize();
                        return cfg;
                    }
                }
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, &json).is_ok() {
                if fs::rename(&tmp, &path).is_err() {
                    let _ = fs::write(&path, &json);
                    let _ = fs::remove_file(&tmp);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_settings_defaults_new_style_fields_from_legacy_json() {
        let legacy = r##"{
            "theme_id": "espresso",
            "accent_hex": "#ff5c1a",
            "bg_hex": "#140d0a",
            "panel_hex": "#211611",
            "text_hex": "#f6efe9",
            "glass_opacity": 0.78,
            "glass_blur_px": 26.0,
            "border_glow": 0.55,
            "corner_radius": 16.0,
            "liquid_glass": true,
            "backdrop_mode": "acrylic",
            "compact_rows": false,
            "ui_scale": 1.0,
            "always_on_top": false
        }"##;
        let parsed: UiSettings = serde_json::from_str(legacy).expect("legacy UiSettings parse");
        assert_eq!(parsed.font_preset, "studio");
        assert_eq!(parsed.font_family, "Instrument Sans");
        assert_eq!(parsed.font_weight, 400);
        assert!(!parsed.font_italic);
        assert_eq!(parsed.progress_style, "pill");
        assert!(parsed.dynamic_ambient);
        assert_eq!(parsed.ambient_transition_ms, 1000);
        assert!(parsed.show_quality_badges);
        assert!(parsed.discord_rpc);
        assert!(!parsed.discord_hide_paused);
        assert!(parsed.discord_show_button);
        assert_eq!(parsed.discord_client_id, "802958833214423081");
        assert_eq!(parsed.auto_update_mode, "auto");
        assert!(parsed.crossfade_enabled);
        assert_eq!(parsed.crossfade_mode, "normal");
        assert_eq!(parsed.crossfade_secs, 4.0);
        assert!(parsed.crossfade_on_skip);
        assert_eq!(parsed.crossfade_curve, "equal_power");
        assert!(!parsed.winter_theme);
        assert!(!parsed.low_resource_mode);
        assert!(parsed.presence_enabled);
        assert!(!parsed.presence_invisible);
        assert!(parsed.presence_share_activity);

        let mut disabled_legacy: UiSettings =
            serde_json::from_str(r#"{"crossfade_enabled":false}"#).unwrap();
        disabled_legacy.normalize();
        assert_eq!(disabled_legacy.crossfade_mode, "off");
        assert!(!disabled_legacy.crossfade_enabled);

        assert_eq!(generate_install_id().len(), 32);
    }
}
