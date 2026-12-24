use crate::audio::CrossfadeMixStyle;
use crate::soundcloud::Track;
use regex::Regex;
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::f32::consts::PI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatibilityTier {
    PerfectMatch,
    PartialMatch,
    NoMatch,
}

#[derive(Debug, Clone, Serialize)]
pub struct SmartTransitionPlan {
    pub tier: CompatibilityTier,
    pub score: u8,
    pub mix_style: CrossfadeMixStyle,
    pub recommended_fade_secs: f32,
    pub summary: String,
    pub reasons: Vec<String>,
    pub outgoing_bpm: Option<u16>,
    pub incoming_bpm: Option<u16>,
    pub outgoing_key: Option<String>,
    pub incoming_key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TrackAudioFeatures {
    pub track_id: u64,
    pub bpm: Option<f32>,
    pub bpm_confidence: f32,
    pub key_pc: Option<u8>,
    pub key_minor: bool,
    pub camelot: Option<String>,
    pub key_confidence: f32,
    pub energy_overall: f32,
    pub energy_intro: f32,
    pub energy_outro: f32,
    pub rhythm_regularity: f32,
    pub outro_vocal_ratio: Option<f32>,
    pub intro_vocal_ratio: Option<f32>,
    pub genre_tokens: Vec<String>,
    pub analyzed_pcm: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct SmartCrossfadeOptions {
    pub check_bpm: bool,
    pub check_key: bool,
    pub vocal_aware_eq: bool,
    pub low_resource_mode: bool,
}

impl Default for SmartCrossfadeOptions {
    fn default() -> Self {
        Self {
            check_bpm: true,
            check_key: true,
            vocal_aware_eq: true,
            low_resource_mode: false,
        }
    }
}

pub struct SmartCrossfadeCache {
    map: HashMap<u64, TrackAudioFeatures>,
    order: VecDeque<u64>,
    max_entries: usize,
}

impl SmartCrossfadeCache {
    pub fn new(max_entries: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            max_entries: max_entries.max(8),
        }
    }

    pub fn set_capacity(&mut self, max_entries: usize) {
        self.max_entries = max_entries.max(8);
        self.evict_excess();
    }

    pub fn get(&self, track_id: u64) -> Option<&TrackAudioFeatures> {
        self.map.get(&track_id)
    }

    pub fn insert(&mut self, feat: TrackAudioFeatures) {
        let id = feat.track_id;
        if self.map.contains_key(&id) {
            self.order.retain(|&x| x != id);
        }
        self.order.push_back(id);
        self.map.insert(id, feat);
        self.evict_excess();
    }

    fn evict_excess(&mut self) {
        while self.map.len() > self.max_entries {
            if let Some(old_id) = self.order.pop_front() {
                self.map.remove(&old_id);
            } else {
                break;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct WaveformStats {
    pub energy_overall: f32,
    pub energy_intro: f32,
    pub energy_outro: f32,
    pub rhythm_regularity: f32,
}

pub fn analyze_waveform_peaks(peaks: &[f32]) -> WaveformStats {
    if peaks.is_empty() {
        return WaveformStats {
            energy_overall: 0.5,
            energy_intro: 0.4,
            energy_outro: 0.4,
            rhythm_regularity: 0.35,
        };
    }
    let n = peaks.len();
    let mut sum_sq = 0.0_f32;
    let mut sum = 0.0_f32;
    for &p in peaks {
        let v = p.clamp(0.0, 1.0);
        sum += v;
        sum_sq += v * v;
    }
    let energy_overall = (sum_sq / n as f32).sqrt().clamp(0.0, 1.0);
    let mean = sum / n as f32;

    let slice_len = ((n as f32) * 0.12).ceil() as usize;
    let intro_n = slice_len.clamp(1, n);
    let outro_start = n.saturating_sub(intro_n);

    let intro_avg = peaks[..intro_n].iter().copied().sum::<f32>() / intro_n as f32;
    let outro_avg = peaks[outro_start..].iter().copied().sum::<f32>() / (n - outro_start).max(1) as f32;

    // Envelope difference variance + short-lag pulse consistency gives rhythmic structure estimate
    let mut diff_sum = 0.0_f32;
    for w in peaks.windows(2) {
        diff_sum += (w[1] - w[0]).abs();
    }
    let avg_diff = diff_sum / (n.saturating_sub(1).max(1) as f32);

    let mut best_pulse = 0.0_f32;
    if n >= 64 && mean > 0.02 {
        let mut norm_var = 0.0_f32;
        for &p in peaks {
            let d = p - mean;
            norm_var += d * d;
        }
        if norm_var > 1e-4 {
            for lag in 3..=16.min(n / 4) {
                let mut num = 0.0_f32;
                for i in 0..(n - lag) {
                    num += (peaks[i] - mean) * (peaks[i + lag] - mean);
                }
                let corr = (num / norm_var).clamp(0.0, 1.0);
                if corr > best_pulse {
                    best_pulse = corr;
                }
            }
        }
    }
    let transient_density = (avg_diff * 4.2).clamp(0.0, 1.0);
    let rhythm_regularity = (0.55 * best_pulse + 0.45 * transient_density).clamp(0.0, 1.0);

    WaveformStats {
        energy_overall,
        energy_intro: intro_avg.clamp(0.0, 1.0),
        energy_outro: outro_avg.clamp(0.0, 1.0),
        rhythm_regularity,
    }
}

pub fn extract_genre_tokens(track: &Track) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut push_tok = |raw: &str| {
        let clean = raw
            .trim()
            .trim_matches(|c: char| !c.is_ascii_alphanumeric())
            .to_ascii_lowercase();
        if clean.len() >= 3 && !tokens.contains(&clean) {
            tokens.push(clean);
        }
    };
    if let Some(ref g) = track.genre {
        for part in g.split(|c: char| !c.is_ascii_alphanumeric()) {
            push_tok(part);
        }
    }
    if let Some(ref tags) = track.tag_list {
        for part in tags.split(|c: char| c.is_whitespace() || c == ',' || c == '"') {
            push_tok(part);
        }
    }
    for part in track.title.split(|c: char| !c.is_ascii_alphanumeric()) {
        let lower = part.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "phonk"
                | "house"
                | "techno"
                | "trap"
                | "drill"
                | "dnb"
                | "lofi"
                | "ambient"
                | "electronic"
                | "dance"
                | "dubstep"
                | "trance"
                | "hiphop"
                | "rap"
                | "pop"
                | "rock"
                | "indie"
                | "remix"
                | "instrumental"
                | "slowed"
                | "reverb"
        ) {
            push_tok(&lower);
        }
    }
    tokens.truncate(16);
    tokens
}

pub fn parse_bpm_hint(track: &Track) -> Option<f32> {
    if let Some(b) = track.bpm {
        if (45.0..=220.0).contains(&b) {
            return Some(b);
        }
    }
    let combined = format!(
        "{} {}",
        track.title,
        track.tag_list.as_deref().unwrap_or("")
    );
    let re = Regex::new(r"(?i)\b(\d{2,3}(?:\.\d)?)\s*bpm\b").ok()?;
    let caps = re.captures(&combined)?;
    let v = caps.get(1)?.as_str().parse::<f32>().ok()?;
    if (45.0..=220.0).contains(&v) {
        Some(v)
    } else {
        None
    }
}

pub fn camelot_label(pc: u8, minor: bool) -> String {
    // Camelot numbers: A = minor, B = major; 0=C .. 11=B
    const CAMELOT_MINOR: [u8; 12] = [5, 12, 7, 2, 9, 4, 11, 6, 1, 8, 3, 10];
    const CAMELOT_MAJOR: [u8; 12] = [8, 3, 10, 5, 12, 7, 2, 9, 4, 11, 6, 1];
    let idx = (pc % 12) as usize;
    if minor {
        format!("{}A", CAMELOT_MINOR[idx])
    } else {
        format!("{}B", CAMELOT_MAJOR[idx])
    }
}

pub fn parse_camelot_coords(label: &str) -> Option<(u8, bool)> {
    let s = label.trim().to_ascii_uppercase();
    if s.len() < 2 || s.len() > 3 {
        return None;
    }
    let last = s.chars().last()?;
    let is_minor = match last {
        'A' => true,
        'B' => false,
        _ => return None,
    };
    let num: u8 = s[..s.len() - 1].parse().ok()?;
    if (1..=12).contains(&num) {
        Some((num, is_minor))
    } else {
        None
    }
}

pub fn parse_key_hint(track: &Track) -> Option<(u8, bool, String)> {
    let candidates = [
        track.key_signature.as_deref().unwrap_or(""),
        track.tag_list.as_deref().unwrap_or(""),
        track.title.as_str(),
    ];
    let key_re = Regex::new(
        r"(?i)\b(C#|Db|D#|Eb|F#|Gb|G#|Ab|A#|Bb|[A-G])\s*(maj|major|min|minor|m)?\b",
    )
    .ok()?;
    for (idx, raw) in candidates.iter().enumerate() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Only trust bare text in title if explicitly inside brackets/key metadata unless in key_signature
        let scope = if idx == 0 {
            trimmed.to_string()
        } else {
            let mut extracted = String::new();
            let br_re = Regex::new(r"[\[(]([^\]\)]{2,18})[\])]").ok();
            if let Some(re) = br_re {
                for cap in re.captures_iter(trimmed) {
                    if let Some(inner) = cap.get(1) {
                        extracted.push(' ');
                        extracted.push_str(inner.as_str());
                    }
                }
            }
            extracted
        };
        if let Some(caps) = key_re.captures(&scope) {
            let note = caps.get(1)?.as_str().to_ascii_lowercase();
            let qual = caps.get(2).map(|m| m.as_str().to_ascii_lowercase()).unwrap_or_default();
            if idx > 0 && qual.is_empty() && !trimmed.to_ascii_lowercase().contains("key") {
                continue;
            }
            let pc = match note.as_str() {
                "c" => 0,
                "c#" | "db" => 1,
                "d" => 2,
                "d#" | "eb" => 3,
                "e" => 4,
                "f" => 5,
                "f#" | "gb" => 6,
                "g" => 7,
                "g#" | "ab" => 8,
                "a" => 9,
                "a#" | "bb" => 10,
                "b" => 11,
                _ => continue,
            };
            let minor = qual == "m" || qual == "min" || qual == "minor";
            let cam = camelot_label(pc, minor);
            return Some((pc, minor, cam));
        }
    }
    None
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PcmWindowEstimate {
    pub bpm: Option<f32>,
    pub bpm_confidence: f32,
    pub key_pc: Option<u8>,
    pub key_minor: bool,
    pub key_confidence: f32,
    pub rms_energy: f32,
    pub vocal_band_ratio: f32,
}

/// Lightweight DSP over a slice of stereo i16 PCM (typically <= 16 seconds):
/// estimates spectral vocal-band concentration, onset-envelope BPM, and Krumhansl-Schmuckler key.
pub fn analyze_pcm_window(stereo_i16: &[i16], sample_rate: u32) -> PcmWindowEstimate {
    if stereo_i16.len() < 4096 || sample_rate < 8000 {
        return PcmWindowEstimate::default();
    }

    // Decimate to ~4000 Hz mono for fast onset/key/band work with zero heap bloat
    let step_frames = ((sample_rate / 4000).max(1)) as usize;
    let max_mono = 4000 * 18; // cap 18s window
    let total_frames = stereo_i16.len() / 2;
    let use_frames = total_frames.min(max_mono * step_frames);
    let mut mono = Vec::with_capacity((use_frames / step_frames) + 1);
    for f in (0..use_frames).step_by(step_frames) {
        let i = f * 2;
        let m = ((stereo_i16[i] as f32) + (stereo_i16[i + 1] as f32)) * (0.5 / 32768.0);
        mono.push(m);
    }
    let eff_sr = (sample_rate as f32) / (step_frames as f32);
    if mono.len() < 1024 {
        return PcmWindowEstimate::default();
    }

    // 1. RMS energy + 3-band vocal/midrange spectral activity (2-pole 320 Hz HPF + 2800 Hz LPF)
    let dt = 1.0 / eff_sr;
    let rc_hp = 1.0 / (2.0 * PI * 320.0);
    let alpha_hp = rc_hp / (rc_hp + dt);
    let rc_mid_hi = 1.0 / (2.0 * PI * 2800.0);
    let a_mid_hi = dt / (rc_mid_hi + dt);

    let mut lp_2800 = 0.0_f32;
    let mut prev_lp = 0.0_f32;
    let mut hp1 = 0.0_f32;
    let mut prev_hp1 = 0.0_f32;
    let mut hp2 = 0.0_f32;
    let mut total_sq = 0.0_f32;
    let mut mid_sq = 0.0_f32;
    for &x in &mono {
        lp_2800 += a_mid_hi * (x - lp_2800);
        hp1 = alpha_hp * (hp1 + lp_2800 - prev_lp);
        prev_lp = lp_2800;
        hp2 = alpha_hp * (hp2 + hp1 - prev_hp1);
        prev_hp1 = hp1;
        total_sq += x * x;
        mid_sq += hp2 * hp2;
    }
    let rms_energy = (total_sq / mono.len() as f32).sqrt().clamp(0.0, 1.0);
    let vocal_band_ratio = if total_sq > 1e-6 {
        (mid_sq / total_sq).sqrt().clamp(0.0, 1.0)
    } else {
        0.0
    };

    // 2. Fast BPM estimation from 25 ms energy-flux frames (40 fps onset envelope)
    let hop = ((eff_sr * 0.025).round() as usize).max(16);
    let mut flux = Vec::with_capacity(mono.len() / hop);
    let mut prev_e = 0.0_f32;
    for chunk in mono.chunks_exact(hop) {
        let e = chunk.iter().map(|&x| x * x).sum::<f32>() / (hop as f32);
        flux.push((e - prev_e).max(0.0));
        prev_e = e;
    }
    let fps = eff_sr / (hop as f32);
    let mut best_bpm = None;
    let mut best_score = 0.0_f32;
    if flux.len() >= 120 {
        let flux_mean = flux.iter().sum::<f32>() / (flux.len() as f32);
        let mut norm = 0.0_f32;
        for &v in &flux {
            let d = v - flux_mean;
            norm += d * d;
        }
        if norm > 1e-8 {
            let min_lag = ((60.0 * fps) / 185.0).round() as usize;
            let max_lag = (((60.0 * fps) / 68.0).round() as usize).min(flux.len() / 2);
            for lag in min_lag.max(4)..=max_lag {
                let mut num = 0.0_f32;
                for i in 0..(flux.len() - lag) {
                    num += (flux[i] - flux_mean) * (flux[i + lag] - flux_mean);
                }
                let r = (num / norm).clamp(0.0, 1.0);
                if r > best_score {
                    best_score = r;
                    best_bpm = Some((60.0 * fps) / (lag as f32));
                }
            }
        }
    }

    // 3. Lightweight Goertzel 12-semitone chromagram matched against Krumhansl-Schmuckler key profiles
    const MAJOR_PROF: [f32; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
    const MINOR_PROF: [f32; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
    let key_win = mono.len().min(4000 * 8);
    let mut chroma = [0.0_f32; 12];
    let n_k = key_win as f32;
    for pc in 0..12usize {
        let mut energy_pc = 0.0_f32;
        for oct in 0..3 {
            let midi = 48 + pc as i32 + (oct * 12); // C3..B5 (within Nyquist of ~2000Hz)
            let freq = 440.0 * 2.0_f32.powf((midi - 69) as f32 / 12.0);
            if freq >= eff_sr * 0.45 {
                continue;
            }
            let omega = 2.0 * PI * freq / eff_sr;
            let coeff = 2.0 * omega.cos();
            let mut q1 = 0.0_f32;
            let mut q2 = 0.0_f32;
            for &s in &mono[..key_win] {
                let q0 = coeff * q1 - q2 + s;
                q2 = q1;
                q1 = q0;
            }
            let power = (q1 * q1 + q2 * q2 - q1 * q2 * coeff).max(0.0) / (n_k * n_k);
            energy_pc += power;
        }
        chroma[pc] = energy_pc.sqrt();
    }
    let chroma_sum: f32 = chroma.iter().sum();
    let (mut best_pc, mut best_minor, mut best_corr) = (None, false, 0.0_f32);
    if chroma_sum > 1e-6 {
        let mut best_second = 0.0_f32;
        for root in 0..12usize {
            let corr_maj = pearson_rot(&chroma, &MAJOR_PROF, root);
            if corr_maj > best_corr {
                best_second = best_corr;
                best_corr = corr_maj;
                best_pc = Some(root as u8);
                best_minor = false;
            } else if corr_maj > best_second {
                best_second = corr_maj;
            }
            let corr_min = pearson_rot(&chroma, &MINOR_PROF, root);
            if corr_min > best_corr {
                best_second = best_corr;
                best_corr = corr_min;
                best_pc = Some(root as u8);
                best_minor = true;
            } else if corr_min > best_second {
                best_second = corr_min;
            }
        }
        let margin = (best_corr - best_second).max(0.0);
        best_corr = (best_corr * 0.65 + margin * 2.5).clamp(0.0, 1.0);
    }

    PcmWindowEstimate {
        bpm: if best_score >= 0.16 { best_bpm } else { None },
        bpm_confidence: best_score,
        key_pc: if best_corr >= 0.28 { best_pc } else { None },
        key_minor: best_minor,
        key_confidence: best_corr,
        rms_energy,
        vocal_band_ratio,
    }
}

fn pearson_rot(chroma: &[f32; 12], tmpl: &[f32; 12], root: usize) -> f32 {
    let mean_c = chroma.iter().sum::<f32>() / 12.0;
    let mean_t = tmpl.iter().sum::<f32>() / 12.0;
    let mut num = 0.0_f32;
    let mut dc = 0.0_f32;
    let mut dt = 0.0_f32;
    for i in 0..12 {
        let cv = chroma[(root + i) % 12] - mean_c;
        let tv = tmpl[i] - mean_t;
        num += cv * tv;
        dc += cv * cv;
        dt += tv * tv;
    }
    let den = (dc * dt).sqrt();
    if den > 1e-8 {
        num / den
    } else {
        0.0
    }
}

pub fn build_features_from_metadata(
    track: &Track,
    waveform_peaks: Option<&[f32]>,
    pcm_window: Option<(PcmWindowEstimate, bool)>, // (est, is_outro)
) -> TrackAudioFeatures {
    let wf = waveform_peaks.map(analyze_waveform_peaks).unwrap_or_default();
    let meta_bpm = parse_bpm_hint(track);
    let meta_key = parse_key_hint(track);
    let genre_tokens = extract_genre_tokens(track);

    let (mut bpm, mut bpm_conf) = match meta_bpm {
        Some(b) => (Some(b), 0.95),
        None => (None, 0.0),
    };
    let (mut key_pc, mut key_minor, mut camelot, mut key_conf) = match meta_key {
        Some((pc, m, c)) => (Some(pc), m, Some(c), 0.95),
        None => (None, false, None, 0.0),
    };

    let mut outro_vocal = None;
    let mut intro_vocal = None;
    let mut energy_overall = wf.energy_overall;
    let mut analyzed_pcm = false;

    if let Some((est, is_outro)) = pcm_window {
        analyzed_pcm = true;
        if bpm.is_none() {
            bpm = est.bpm;
            bpm_conf = est.bpm_confidence;
        }
        if key_pc.is_none() {
            if let Some(pc) = est.key_pc {
                key_pc = Some(pc);
                key_minor = est.key_minor;
                camelot = Some(camelot_label(pc, est.key_minor));
                key_conf = est.key_confidence;
            }
        }
        if waveform_peaks.is_none() && est.rms_energy > 0.01 {
            energy_overall = (est.rms_energy * 2.2).clamp(0.15, 0.95);
        }
        if is_outro {
            outro_vocal = Some(est.vocal_band_ratio);
        } else {
            intro_vocal = Some(est.vocal_band_ratio);
        }
    }

    TrackAudioFeatures {
        track_id: track.id,
        bpm,
        bpm_confidence: bpm_conf,
        key_pc,
        key_minor,
        camelot,
        key_confidence: key_conf,
        energy_overall,
        energy_intro: wf.energy_intro,
        energy_outro: wf.energy_outro,
        rhythm_regularity: wf.rhythm_regularity,
        outro_vocal_ratio: outro_vocal,
        intro_vocal_ratio: intro_vocal,
        genre_tokens,
        analyzed_pcm,
    }
}

fn bpm_compatibility(a: f32, b: f32) -> (f32, &'static str) {
    let candidates = [
        (b, "exact"),
        (b * 2.0, "half/double"),
        (b * 0.5, "double/half"),
    ];
    let mut best_diff_pct = f32::MAX;
    let mut best_rel = "exact";
    for (cand, rel) in candidates {
        if cand <= 1.0 {
            continue;
        }
        let pct = ((a - cand).abs() / a.max(cand)) * 100.0;
        if pct < best_diff_pct {
            best_diff_pct = pct;
            best_rel = rel;
        }
    }
    let score = if best_diff_pct <= 2.5 {
        1.0
    } else if best_diff_pct <= 6.0 {
        0.86
    } else if best_diff_pct <= 11.0 {
        0.55
    } else if best_diff_pct <= 18.0 {
        0.25
    } else {
        0.05
    };
    (score, best_rel)
}

fn camelot_compatibility(cam_a: &str, cam_b: &str) -> f32 {
    let Some((na, ma)) = parse_camelot_coords(cam_a) else {
        return 0.5;
    };
    let Some((nb, mb)) = parse_camelot_coords(cam_b) else {
        return 0.5;
    };
    let raw_d = (na as i32 - nb as i32).abs();
    let wheel_dist = raw_d.min(12 - raw_d);
    match (wheel_dist, ma == mb) {
        (0, true) => 1.0,
        (0, false) => 0.92,
        (1, true) => 0.88,
        (1, false) => 0.72,
        (2, true) => 0.62,
        (3, _) => 0.42,
        _ => 0.14,
    }
}

fn genre_family(tok: &str) -> Option<&'static str> {
    match tok {
        "house" | "techno" | "edm" | "trance" | "electro" | "club" | "dance" | "techhouse" | "deephouse" => Some("electronic"),
        "phonk" | "drift" | "memphis" | "brazilianphonk" | "auraphonk" | "krushfunk" => Some("phonk"),
        "hiphop" | "rap" | "trap" | "drill" | "rnb" | "beats" => Some("hiphop"),
        "lofi" | "ambient" | "chill" | "chillout" | "downtempo" | "instrumental" | "study" => Some("chill"),
        "dnb" | "drum" | "bass" | "jungle" | "breakbeat" | "dubstep" => Some("bass"),
        "rock" | "indie" | "metal" | "punk" | "alternative" | "acoustic" => Some("rock"),
        "pop" | "synthpop" | "indiepop" => Some("pop"),
        _ => None,
    }
}

fn genre_similarity(a: &[String], b: &[String]) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.5;
    }
    let exact_hits = a.iter().filter(|t| b.contains(t)).count();
    if exact_hits > 0 {
        return (0.75 + 0.1 * (exact_hits.min(3) as f32)).min(1.0);
    }
    let fam_a: Vec<&str> = a.iter().filter_map(|t| genre_family(t)).collect();
    let fam_b: Vec<&str> = b.iter().filter_map(|t| genre_family(t)).collect();
    if fam_a.iter().any(|f| fam_b.contains(f)) {
        return 0.78;
    }
    0.25
}

pub fn evaluate_compatibility(
    outgoing: &TrackAudioFeatures,
    incoming: &TrackAudioFeatures,
    base_fade_secs: f32,
    opts: SmartCrossfadeOptions,
) -> SmartTransitionPlan {
    let base_fade = base_fade_secs.clamp(1.0, 12.0);
    let mut weighted_sum = 0.0_f32;
    let mut total_w = 0.0_f32;
    let mut reasons = Vec::new();
    let mut hard_clash = false;

    // 1. BPM (including half/double time), weighted by confidence
    if opts.check_bpm {
        if let (Some(ba), Some(bb)) = (outgoing.bpm, incoming.bpm) {
            let (sc, rel) = bpm_compatibility(ba, bb);
            let conf = outgoing.bpm_confidence.min(incoming.bpm_confidence).clamp(0.25, 1.0);
            let w = 0.34 * (0.55 + 0.45 * conf);
            weighted_sum += sc * w;
            total_w += w;
            if sc < 0.28 && conf >= 0.35 {
                hard_clash = true;
            }
            if rel == "exact" {
                reasons.push(format!("Tempo {:.0}->{:.0} BPM", ba, bb));
            } else {
                reasons.push(format!("Tempo {:.0}->{:.0} BPM ({})", ba, bb, rel));
            }
        }
    }

    // 2. Musical Key (Camelot Wheel + relative mode check), weighted by confidence
    if opts.check_key {
        if let (Some(ca), Some(cb)) = (outgoing.camelot.as_deref(), incoming.camelot.as_deref()) {
            let mut sc = camelot_compatibility(ca, cb);
            if let (Some(pa), Some(pb)) = (outgoing.key_pc, incoming.key_pc) {
                if outgoing.key_minor != incoming.key_minor {
                    let rel_major = if outgoing.key_minor { (pa + 3) % 12 } else { (pa + 9) % 12 };
                    if pb == rel_major {
                        sc = sc.max(0.92);
                    }
                }
            }
            let conf = outgoing.key_confidence.min(incoming.key_confidence).clamp(0.25, 1.0);
            let w = 0.24 * (0.55 + 0.45 * conf);
            weighted_sum += sc * w;
            total_w += w;
            if sc < 0.20 && conf >= 0.45 {
                hard_clash = true;
            }
            reasons.push(format!("Key {ca}->{cb}"));
        }
    }

    // 3. Energy & intensity contour (outro -> intro + overall balance)
    let energy_diff = (outgoing.energy_overall - incoming.energy_overall).abs();
    let tail_diff = (outgoing.energy_outro - incoming.energy_intro).abs();
    let energy_score = (1.0 - (energy_diff * 1.15 + tail_diff * 0.65)).clamp(0.15, 1.0);
    weighted_sum += energy_score * 0.16;
    total_w += 0.16;

    // 4. Genre & stylistic similarity
    let style_score = genre_similarity(&outgoing.genre_tokens, &incoming.genre_tokens);
    weighted_sum += style_score * 0.14;
    total_w += 0.14;
    if style_score >= 0.75 {
        reasons.push("Style match".into());
    }

    // 5. Rhythmic pulse compatibility
    let rhythm_diff = (outgoing.rhythm_regularity - incoming.rhythm_regularity).abs();
    let rhythm_score = (1.0 - rhythm_diff * 1.4).clamp(0.2, 1.0);
    weighted_sum += rhythm_score * 0.12;
    total_w += 0.12;

    // 6. Midrange/vocal activity balance (avoid colliding dense vocal sections)
    let mut has_vocal_analysis = false;
    let mut low_vocal_clash = true;
    if let (Some(ov), Some(iv)) = (outgoing.outro_vocal_ratio, incoming.intro_vocal_ratio) {
        has_vocal_analysis = true;
        if ov > 0.56 && iv > 0.56 {
            low_vocal_clash = false;
            weighted_sum *= 0.84;
            reasons.push("Vocal density high in overlap".into());
        } else {
            reasons.push("Clean vocal headroom".into());
        }
    } else if outgoing.outro_vocal_ratio.map(|v| v < 0.45).unwrap_or(false) {
        has_vocal_analysis = true;
        reasons.push("Instrumental outro tail".into());
    }

    let raw_norm = if total_w > 0.05 {
        (weighted_sum / total_w).clamp(0.0, 1.0)
    } else {
        0.42
    };
    let score = (raw_norm * 100.0).round().clamp(0.0, 100.0) as u8;

    let enough_signal = !opts.low_resource_mode
        && ((outgoing.bpm.is_some() && incoming.bpm.is_some())
            || (outgoing.camelot.is_some() && incoming.camelot.is_some())
            || (outgoing.analyzed_pcm && incoming.analyzed_pcm));

    let (tier, mix_style, fade_scale, label) = if !hard_clash
        && score >= 76
        && opts.vocal_aware_eq
        && low_vocal_clash
        && (has_vocal_analysis || enough_signal)
    {
        (
            CompatibilityTier::PerfectMatch,
            CrossfadeMixStyle::VocalAwareEq,
            1.15,
            "Perfect Match · Vocal-aware EQ blend",
        )
    } else if !hard_clash && score >= 50 {
        (
            CompatibilityTier::PartialMatch,
            CrossfadeMixStyle::EqBassSwap,
            0.95,
            "Partial Match · Bass-swap EQ crossfade",
        )
    } else {
        (
            CompatibilityTier::NoMatch,
            CrossfadeMixStyle::Standard,
            1.0,
            if hard_clash {
                "No Match · Tempo/key clash (Normal Crossfade)"
            } else {
                "No Match · Using Normal Crossfade"
            },
        )
    };

    let rec_fade = (base_fade * fade_scale).clamp(1.0, 12.0);
    SmartTransitionPlan {
        tier,
        score,
        mix_style,
        recommended_fade_secs: rec_fade,
        summary: label.into(),
        reasons,
        outgoing_bpm: outgoing.bpm.map(|b| b.round() as u16),
        incoming_bpm: incoming.bpm.map(|b| b.round() as u16),
        outgoing_key: outgoing.camelot.clone(),
        incoming_key: incoming.camelot.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::soundcloud::{Media, TrackUser};

    fn make_track(id: u64, title: &str, genre: &str, bpm: Option<f32>, key: Option<&str>) -> Track {
        Track {
            id,
            title: title.into(),
            duration: 180_000,
            full_duration: None,
            artwork_url: None,
            waveform_url: None,
            permalink_url: None,
            genre: Some(genre.into()),
            tag_list: None,
            bpm,
            key_signature: key.map(str::to_string),
            playback_count: None,
            likes_count: None,
            user: Some(TrackUser {
                id: 1,
                username: "Artist".into(),
                avatar_url: None,
                verified: None,
            }),
            media: Media::default(),
            streamable: None,
            track_authorization: None,
        }
    }

    #[test]
    fn matches_perfect_halftime_and_camelot_pair() {
        let t1 = make_track(1, "Drift Night", "Phonk", Some(140.0), Some("Am"));
        let t2 = make_track(2, "Slowed Drift", "Memphis Phonk", Some(70.0), Some("C"));
        let wf = vec![0.4, 0.7, 0.3, 0.8, 0.4, 0.7, 0.3, 0.8];
        let mut f1 = build_features_from_metadata(&t1, Some(&wf), None);
        let f2 = build_features_from_metadata(&t2, Some(&wf), None);
        f1.outro_vocal_ratio = Some(0.32);

        let plan = evaluate_compatibility(&f1, &f2, 4.0, SmartCrossfadeOptions::default());
        assert_eq!(plan.tier, CompatibilityTier::PerfectMatch);
        assert_eq!(plan.mix_style, CrossfadeMixStyle::VocalAwareEq);
        assert!(plan.score >= 76);
    }

    #[test]
    fn falls_back_to_normal_when_bpm_clashes() {
        let t1 = make_track(10, "Fast DnB", "Drum & Bass", Some(174.0), Some("Am"));
        let t2 = make_track(11, "Deep House", "House", Some(118.0), Some("F#"));
        let f1 = build_features_from_metadata(&t1, None, None);
        let f2 = build_features_from_metadata(&t2, None, None);

        let plan = evaluate_compatibility(&f1, &f2, 4.0, SmartCrossfadeOptions::default());
        assert_eq!(plan.tier, CompatibilityTier::NoMatch);
        assert_eq!(plan.mix_style, CrossfadeMixStyle::Standard);
    }

    #[test]
    fn estimates_pcm_window_bpm_and_vocal_band() {
        let sr = 8000u32;
        let len_frames = sr as usize * 8;
        let mut stereo = vec![0i16; len_frames * 2];
        // Generate 120 BPM percussive pulse (every 0.5s = 4000 frames) at 110 Hz bass
        for i in 0..len_frames {
            let phase_in_beat = i % 4000;
            let env = if phase_in_beat < 600 {
                1.0 - (phase_in_beat as f32 / 600.0)
            } else {
                0.05
            };
            let val = ((2.0 * PI * 110.0 * (i as f32) / (sr as f32)).sin() * env * 18000.0) as i16;
            stereo[i * 2] = val;
            stereo[i * 2 + 1] = val;
        }
        let est = analyze_pcm_window(&stereo, sr);
        assert!(est.rms_energy > 0.05);
        assert!(est.vocal_band_ratio < 0.35, "110Hz pulse should have low vocal band ratio: {}", est.vocal_band_ratio);
        let bpm = est.bpm.expect("detected bpm");
        assert!((bpm - 120.0).abs() <= 8.0, "expected ~120 BPM, got {bpm}");
    }
}
