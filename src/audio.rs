use crate::config::{EqSettings, EQ_BANDS_HZ};
use crate::soundcloud::ResolvedAudio;
use biquad::{Biquad, Coefficients, DirectForm2Transposed, ToHertz, Type, Q_BUTTERWORTH_F32};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use crossbeam_channel::{unbounded, Receiver, Sender};
use parking_lot::Mutex;
use reqwest::blocking::Client;
use serde::Serialize;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

pub const SPECTRUM_BARS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrossfadeCurve {
    EqualPower,
    Linear,
}

impl CrossfadeCurve {
    pub fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("linear") {
            Self::Linear
        } else {
            Self::EqualPower
        }
    }

    #[inline]
    pub fn gains(self, t: f32) -> (f32, f32) {
        let p = t.clamp(0.0, 1.0);
        match self {
            Self::EqualPower => {
                let ang = p * std::f32::consts::FRAC_PI_2;
                (ang.cos(), ang.sin())
            }
            Self::Linear => (1.0 - p, p),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CrossfadeMixStyle {
    Standard,
    EqBassSwap,
    VocalAwareEq,
}

#[derive(Debug, Clone)]
pub enum AudioCommand {
    LoadAndPlay {
        track_id: u64,
        resolved: ResolvedAudio,
        expected_duration_secs: f32,
        fade_secs: f32,
        mix_style: CrossfadeMixStyle,
    },
    Pause,
    Resume,
    #[allow(dead_code)]
    Stop,
    SeekSecs(f32),
    SetVolume(f32),
    UpdateEq(EqSettings),
    ConfigureCrossfade {
        enabled: bool,
        secs: f32,
        curve: String,
    },
    SetOutputDevice(Option<String>),
}

#[derive(Debug, Clone)]
pub struct AudioState {
    pub is_playing: bool,
    pub is_loading: bool,
    pub track_id: Option<u64>,
    pub position_secs: f32,
    pub duration_secs: f32,
    pub finished_track_id: Option<u64>,
    pub crossfade_next_track_id: Option<u64>,
    pub error: Option<String>,
    pub spectrum: [f32; SPECTRUM_BARS],
    pub active_device: String,
}

impl Default for AudioState {
    fn default() -> Self {
        Self {
            is_playing: false,
            is_loading: false,
            track_id: None,
            position_secs: 0.0,
            duration_secs: 0.0,
            finished_track_id: None,
            crossfade_next_track_id: None,
            error: None,
            spectrum: [0.0; SPECTRUM_BARS],
            active_device: String::new(),
        }
    }
}

pub fn list_output_devices() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.output_devices() else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for dev in devices {
        if let Ok(name) = dev.name() {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// Maps UI volume slider value (`0.0..=1.2`) to a perceptual logarithmic gain curve
/// (~56 dB dynamic range over `0.0..=1.0`, gentle boost above `1.0`) so small increments
/// near minimum remain quiet instead of jumping sharply in loudness.
pub fn perceptual_volume_gain(slider: f32) -> f32 {
    let v = slider.clamp(0.0, 1.2);
    if v <= 0.0005 {
        return 0.0;
    }
    const EXP_K: f32 = 5.2;
    let denom = EXP_K.exp() - 1.0;
    if v <= 1.0 {
        ((EXP_K * v).exp() - 1.0) / denom
    } else {
        1.0 + (v - 1.0) * 1.5
    }
}

struct DeckTransitionFilters {
    hp_l: DirectForm2Transposed<f32>,
    hp_r: DirectForm2Transposed<f32>,
    mid_dip_l: DirectForm2Transposed<f32>,
    mid_dip_r: DirectForm2Transposed<f32>,
}

impl DeckTransitionFilters {
    fn new(sample_rate: u32) -> Option<Self> {
        let fs = (sample_rate.max(8000) as f32).hz();
        let hp_c = Coefficients::<f32>::from_params(
            Type::HighPass,
            fs,
            210.0_f32.min(sample_rate as f32 * 0.35).hz(),
            Q_BUTTERWORTH_F32,
        )
        .ok()?;
        let mid_c = Coefficients::<f32>::from_params(
            Type::PeakingEQ(-4.5),
            fs,
            1150.0_f32.min(sample_rate as f32 * 0.38).hz(),
            1.1,
        )
        .ok()?;
        Some(Self {
            hp_l: DirectForm2Transposed::<f32>::new(hp_c),
            hp_r: DirectForm2Transposed::<f32>::new(hp_c),
            mid_dip_l: DirectForm2Transposed::<f32>::new(mid_c),
            mid_dip_r: DirectForm2Transposed::<f32>::new(mid_c),
        })
    }
}

struct FadeOutDeck {
    samples: Vec<i16>,
    cursor: usize,
    fade_pos_frames: usize,
    fade_total_frames: usize,
    curve: CrossfadeCurve,
    mix_style: CrossfadeMixStyle,
    eq_filters: Option<DeckTransitionFilters>,
}

struct SharedBuffer {
    /// Interleaved stereo i16 PCM samples at output device sample rate (-50% RAM vs f32)
    samples: Vec<i16>,
    sample_rate: u32,
    cursor: usize,
    playing: bool,
    track_id: Option<u64>,
    ended: bool,
    expected_duration_secs: f32,
    fully_decoded: bool,
    volume: f32,
    current_eq: EqSettings,
    eq_enabled: bool,
    preamp_linear: f32,
    filters_l: Vec<DirectForm2Transposed<f32>>,
    filters_r: Vec<DirectForm2Transposed<f32>>,
    spectrum: [f32; SPECTRUM_BARS],
    active_gen: u64,
    crossfade_enabled: bool,
    crossfade_secs: f32,
    crossfade_curve: CrossfadeCurve,
    crossfade_triggered: bool,
    outgoing: Option<FadeOutDeck>,
    fade_in_pos_frames: usize,
    fade_in_total_frames: usize,
    fade_in_style: CrossfadeMixStyle,
    fade_in_filters: Option<DeckTransitionFilters>,
}

impl SharedBuffer {
    fn new(sample_rate: u32, eq: &EqSettings, volume: f32) -> Self {
        let mut s = Self {
            samples: Vec::new(),
            sample_rate,
            cursor: 0,
            playing: false,
            track_id: None,
            ended: false,
            expected_duration_secs: 0.0,
            fully_decoded: false,
            volume: perceptual_volume_gain(volume),
            current_eq: eq.clone(),
            eq_enabled: eq.enabled,
            preamp_linear: db_to_linear(eq.preamp_db),
            filters_l: Vec::with_capacity(10),
            filters_r: Vec::with_capacity(10),
            spectrum: [0.0; SPECTRUM_BARS],
            active_gen: 0,
            crossfade_enabled: true,
            crossfade_secs: 4.0,
            crossfade_curve: CrossfadeCurve::EqualPower,
            crossfade_triggered: false,
            outgoing: None,
            fade_in_pos_frames: 0,
            fade_in_total_frames: 0,
            fade_in_style: CrossfadeMixStyle::Standard,
            fade_in_filters: None,
        };
        s.rebuild_eq(eq);
        s
    }

    fn install_new_track_pcm(
        &mut self,
        track_id: u64,
        my_gen: u64,
        expected_duration_secs: f32,
        samples: Vec<i16>,
        fully_decoded: bool,
        fade_secs: f32,
        mix_style: CrossfadeMixStyle,
    ) {
        let sr = self.sample_rate.max(8000) as f32;
        if fade_secs > 0.02
            && self.playing
            && !self.samples.is_empty()
            && self.track_id != Some(track_id)
            && self.cursor + 1 < self.samples.len()
        {
            let avail_frames = (self.samples.len() - self.cursor) / 2;
            let requested_frames = ((fade_secs * sr).round() as usize).max(1);
            let fade_total = requested_frames.min(avail_frames).max(1);
            let old_samples = std::mem::take(&mut self.samples);
            let need_filters = mix_style != CrossfadeMixStyle::Standard;
            self.outgoing = Some(FadeOutDeck {
                samples: old_samples,
                cursor: self.cursor,
                fade_pos_frames: 0,
                fade_total_frames: fade_total,
                curve: self.crossfade_curve,
                mix_style,
                eq_filters: if need_filters {
                    DeckTransitionFilters::new(self.sample_rate)
                } else {
                    None
                },
            });
            self.fade_in_pos_frames = 0;
            self.fade_in_total_frames = fade_total;
            self.fade_in_style = mix_style;
            self.fade_in_filters = if need_filters {
                DeckTransitionFilters::new(self.sample_rate)
            } else {
                None
            };
        } else {
            self.outgoing = None;
            self.fade_in_pos_frames = 0;
            self.fade_in_total_frames = 0;
            self.fade_in_style = CrossfadeMixStyle::Standard;
            self.fade_in_filters = None;
        }

        self.samples = samples;
        self.cursor = 0;
        self.track_id = Some(track_id);
        self.active_gen = my_gen;
        self.expected_duration_secs = expected_duration_secs.max(0.0);
        self.fully_decoded = fully_decoded;
        self.ended = false;
        self.playing = true;
        self.crossfade_triggered = false;
    }

    fn rebuild_eq(&mut self, eq: &EqSettings) {
        self.current_eq = eq.clone();
        self.eq_enabled = eq.enabled;
        let max_boost = eq
            .gains_db
            .iter()
            .copied()
            .fold(0.0_f32, f32::max)
            .max(0.0);
        let auto_trim = if eq.auto_headroom { -max_boost * 0.65 } else { 0.0 };
        self.preamp_linear = db_to_linear(eq.preamp_db + auto_trim);
        self.filters_l.clear();
        self.filters_r.clear();
        let fs = (self.sample_rate.max(8000) as f32).hz();
        for (idx, &freq) in EQ_BANDS_HZ.iter().enumerate() {
            // Clamp frequency safely below Nyquist
            let safe_freq = freq.min((self.sample_rate as f32) * 0.45);
            let gain = eq.gains_db[idx].clamp(-12.0, 12.0);
            if let Ok(coeffs) = Coefficients::<f32>::from_params(
                Type::PeakingEQ(gain),
                fs,
                safe_freq.hz(),
                Q_BUTTERWORTH_F32 * 1.4,
            ) {
                self.filters_l.push(DirectForm2Transposed::<f32>::new(coeffs));
                self.filters_r.push(DirectForm2Transposed::<f32>::new(coeffs));
            }
        }
    }
}

#[inline]
fn db_to_linear(db: f32) -> f32 {
    10.0_f32.powf(db / 20.0)
}

#[inline]
fn soft_limit(x: f32) -> f32 {
    if x.abs() <= 0.92 {
        x
    } else {
        x.signum() * (0.92 + 0.08 * ((x.abs() - 0.92) / 0.08).tanh())
    }
}

#[derive(Clone)]
pub struct AudioEngine {
    cmd_tx: Sender<AudioCommand>,
    state: Arc<Mutex<AudioState>>,
    shared: Arc<Mutex<SharedBuffer>>,
}

impl AudioEngine {
    pub fn new(
        initial_eq: EqSettings,
        initial_volume: f32,
        initial_device: Option<String>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = unbounded::<AudioCommand>();
        let state = Arc::new(Mutex::new(AudioState::default()));
        let shared = Arc::new(Mutex::new(SharedBuffer::new(48000, &initial_eq, initial_volume)));

        let state_clone = Arc::clone(&state);
        let shared_clone = Arc::clone(&shared);

        thread::spawn(move || {
            run_audio_worker(
                cmd_rx,
                state_clone,
                shared_clone,
                initial_device,
            );
        });

        Self {
            cmd_tx,
            state,
            shared,
        }
    }

    pub fn send(&self, cmd: AudioCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn snapshot(&self) -> AudioState {
        self.state.lock().clone()
    }

    pub fn extract_pcm_window(&self, track_id: u64, from_tail: bool, max_secs: f32) -> Option<(u32, Vec<i16>)> {
        let s = self.shared.lock();
        if s.track_id != Some(track_id) || s.samples.len() < 8192 {
            return None;
        }
        let sr = s.sample_rate.max(8000);
        let max_samples = ((max_secs.clamp(4.0, 20.0) * sr as f32) as usize) * 2;
        if from_tail {
            if !s.fully_decoded && s.samples.len() < max_samples {
                return None;
            }
            let start = s.samples.len().saturating_sub(max_samples) & !1;
            Some((sr, s.samples[start..].to_vec()))
        } else {
            let end = s.samples.len().min(max_samples) & !1;
            Some((sr, s.samples[..end].to_vec()))
        }
    }

    pub fn clear_finished(&self) {
        self.state.lock().finished_track_id = None;
    }

    pub fn clear_crossfade(&self) {
        self.state.lock().crossfade_next_track_id = None;
    }
}

fn setup_cpal_output(
    shared: Arc<Mutex<SharedBuffer>>,
    preferred_name: Option<&str>,
) -> Result<(Stream, u32, String), String> {
    let host = cpal::default_host();
    let device = if let Some(target) = preferred_name.filter(|s| !s.trim().is_empty()) {
        host.output_devices()
            .ok()
            .and_then(|mut devs| devs.find(|d| d.name().ok().as_deref() == Some(target)))
            .or_else(|| host.default_output_device())
    } else {
        host.default_output_device()
    }
    .ok_or_else(|| "Не найдено аудиоустройство вывода (WASAPI)".to_string())?;

    let dev_name = device.name().unwrap_or_else(|_| "Default Output".into());
    let default_cfg = device
        .default_output_config()
        .map_err(|e| format!("Audio config error: {e}"))?;

    let sample_rate = default_cfg.sample_rate().0;
    let channels = default_cfg.channels() as usize;
    let sample_format = default_cfg.sample_format();
    let stream_cfg: StreamConfig = default_cfg.into();

    {
        let mut s = shared.lock();
        let old_sr = s.sample_rate;
        if old_sr != sample_rate && old_sr > 0 && !s.samples.is_empty() {
            let old_frames = s.cursor / 2;
            let resampled = resample_stereo_linear(&s.samples, old_sr, sample_rate);
            let new_frames = ((old_frames as f64) * (sample_rate as f64 / old_sr as f64)) as usize;
            s.cursor = (new_frames * 2).min(resampled.len().saturating_sub(2)) & !1;
            s.samples = resampled;
        }
        s.sample_rate = sample_rate;
        let eq = s.current_eq.clone();
        s.rebuild_eq(&eq);
    }

    let shared_cb = Arc::clone(&shared);
    let err_fn = |err| {
        eprintln!("Audio stream error: {err}");
    };

    let stream = match sample_format {
        SampleFormat::F32 => device.build_output_stream(
            &stream_cfg,
            move |data: &mut [f32], _| fill_output_f32(data, channels, &shared_cb),
            err_fn,
            None,
        ),
        SampleFormat::I16 => device.build_output_stream(
            &stream_cfg,
            move |data: &mut [i16], _| {
                let mut tmp = vec![0.0_f32; data.len()];
                fill_output_f32(&mut tmp, channels, &shared_cb);
                for (dst, src) in data.iter_mut().zip(tmp.iter()) {
                    *dst = (src.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::U16 => device.build_output_stream(
            &stream_cfg,
            move |data: &mut [u16], _| {
                let mut tmp = vec![0.0_f32; data.len()];
                fill_output_f32(&mut tmp, channels, &shared_cb);
                for (dst, src) in data.iter_mut().zip(tmp.iter()) {
                    *dst = ((src.clamp(-1.0, 1.0) * 0.5 + 0.5) * u16::MAX as f32) as u16;
                }
            },
            err_fn,
            None,
        ),
        other => {
            return Err(format!("Unsupported audio sample format: {other:?}"));
        }
    }
    .map_err(|e| format!("Failed to open audio stream: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("Failed to start audio stream: {e}"))?;

    Ok((stream, sample_rate, dev_name))
}

fn seek_shared_buffer(s: &mut SharedBuffer, secs: f32) {
    let sr = s.sample_rate.max(1) as f32;
    let target_frame = (secs.max(0.0) * sr) as usize;
    let raw_idx = (target_frame.saturating_mul(2)) & !1;
    let target_idx = if s.fully_decoded {
        raw_idx.min(s.samples.len().saturating_sub(2)) & !1
    } else {
        let exp_limit = if s.expected_duration_secs > 0.0 {
            ((((s.expected_duration_secs * sr) as usize).saturating_mul(2)).max(s.samples.len())) & !1
        } else {
            raw_idx
        };
        raw_idx.min(exp_limit) & !1
    };
    s.cursor = target_idx;
    s.ended = false;
    s.crossfade_triggered = false;
    s.outgoing = None;
    s.fade_in_pos_frames = 0;
    s.fade_in_total_frames = 0;
    s.fade_in_filters = None;
}

fn fill_output_f32(out: &mut [f32], out_channels: usize, shared_arc: &Arc<Mutex<SharedBuffer>>) {
    let mut s = shared_arc.lock();
    if !s.playing || s.samples.is_empty() {
        out.fill(0.0);
        for bar in &mut s.spectrum {
            *bar *= 0.85;
        }
        return;
    }

    let frames = out.len() / out_channels.max(1);
    let mut energy = [0.0_f32; SPECTRUM_BARS];
    let mut prev_l = 0.0_f32;

    for f in 0..frames {
        if s.cursor + 1 >= s.samples.len() {
            for rem in &mut out[f * out_channels..] {
                *rem = 0.0;
            }
            s.outgoing = None;
            if s.fully_decoded {
                s.playing = false;
                s.ended = true;
            }
            break;
        }

        let mut l = (s.samples[s.cursor] as f32) * (1.0 / 32768.0);
        let mut r = (s.samples[s.cursor + 1] as f32) * (1.0 / 32768.0);
        s.cursor += 2;

        if s.fade_in_total_frames > 0 && s.fade_in_pos_frames < s.fade_in_total_frames {
            let t = (s.fade_in_pos_frames as f32) / (s.fade_in_total_frames as f32);
            let (_, in_gain) = s.crossfade_curve.gains(t);
            if let Some(ref mut flt) = s.fade_in_filters {
                let hp_l = flt.hp_l.run(l);
                let hp_r = flt.hp_r.run(r);
                // Smoothly swap in low end around midpoint instead of double-stacking bass
                let hp_mix = (1.0 - (t / 0.55)).clamp(0.0, 1.0);
                l = l * (1.0 - hp_mix) + hp_l * hp_mix;
                r = r * (1.0 - hp_mix) + hp_r * hp_mix;
            }
            l *= in_gain;
            r *= in_gain;
            s.fade_in_pos_frames += 1;
            if s.fade_in_pos_frames >= s.fade_in_total_frames {
                s.fade_in_total_frames = 0;
                s.fade_in_filters = None;
            }
        }

        if let Some(ref mut deck) = s.outgoing {
            if deck.cursor + 1 < deck.samples.len() && deck.fade_pos_frames < deck.fade_total_frames
            {
                let mut out_l = (deck.samples[deck.cursor] as f32) * (1.0 / 32768.0);
                let mut out_r = (deck.samples[deck.cursor + 1] as f32) * (1.0 / 32768.0);
                let t = (deck.fade_pos_frames as f32) / (deck.fade_total_frames.max(1) as f32);
                let (out_gain, _) = deck.curve.gains(t);
                if let Some(ref mut flt) = deck.eq_filters {
                    let hp_l = flt.hp_l.run(out_l);
                    let hp_r = flt.hp_r.run(out_r);
                    let hp_mix = ((t - 0.32) / 0.40).clamp(0.0, 1.0);
                    out_l = out_l * (1.0 - hp_mix) + hp_l * hp_mix;
                    out_r = out_r * (1.0 - hp_mix) + hp_r * hp_mix;
                    if deck.mix_style == CrossfadeMixStyle::VocalAwareEq {
                        let dipped_l = flt.mid_dip_l.run(out_l);
                        let dipped_r = flt.mid_dip_r.run(out_r);
                        let dip_mix = (t * 1.4).clamp(0.0, 1.0);
                        out_l = out_l * (1.0 - dip_mix) + dipped_l * dip_mix;
                        out_r = out_r * (1.0 - dip_mix) + dipped_r * dip_mix;
                    }
                }
                l += out_l * out_gain;
                r += out_r * out_gain;
                deck.cursor += 2;
                deck.fade_pos_frames += 1;
                if deck.cursor + 1 >= deck.samples.len()
                    || deck.fade_pos_frames >= deck.fade_total_frames
                {
                    s.outgoing = None;
                }
            } else {
                s.outgoing = None;
            }
        }

        if s.eq_enabled {
            l *= s.preamp_linear;
            r *= s.preamp_linear;
            for flt in &mut s.filters_l {
                l = flt.run(l);
            }
            for flt in &mut s.filters_r {
                r = flt.run(r);
            }
        }

        l = soft_limit(l * s.volume);
        r = soft_limit(r * s.volume);

        let mono = 0.5 * (l + r);
        let diff = (mono - prev_l).abs();
        prev_l = mono;
        let bar_idx = (f * SPECTRUM_BARS) / frames.max(1);
        energy[bar_idx] = energy[bar_idx].max((mono.abs() * 0.75 + diff * 0.5).clamp(0.0, 1.0));

        if out_channels == 1 {
            out[f] = mono;
        } else {
            out[f * out_channels] = l;
            out[f * out_channels + 1] = r;
            for ch in 2..out_channels {
                out[f * out_channels + ch] = mono;
            }
        }
    }

    for (dst, &val) in s.spectrum.iter_mut().zip(energy.iter()) {
        *dst = (*dst * 0.65 + val * 0.35).clamp(0.0, 1.0);
    }
}

fn should_trigger_auto_crossfade(
    crossfade_enabled: bool,
    crossfade_secs: f32,
    fully_decoded: bool,
    playing: bool,
    ended: bool,
    already_triggered: bool,
    pos_secs: f32,
    decoded_dur: f32,
) -> bool {
    if !crossfade_enabled || crossfade_secs <= 0.1 || !fully_decoded || !playing || ended || already_triggered {
        return false;
    }
    let min_track_len = (crossfade_secs * 1.6 + 3.0).max(8.0);
    if decoded_dur < min_track_len {
        return false;
    }
    let effective_fade = crossfade_secs.clamp(0.5, 12.0).min(decoded_dur * 0.35);
    let remaining = (decoded_dur - pos_secs).max(0.0);
    remaining <= effective_fade + 0.45 && remaining > 0.08
}

fn run_audio_worker(
    cmd_rx: Receiver<AudioCommand>,
    state: Arc<Mutex<AudioState>>,
    shared: Arc<Mutex<SharedBuffer>>,
    initial_device: Option<String>,
) {
    let mut selected_device = initial_device;
    let mut active_device_name = String::new();
    let mut stream_holder: Option<Stream> =
        match setup_cpal_output(Arc::clone(&shared), selected_device.as_deref()) {
            Ok((stream, _sr, name)) => {
                active_device_name = name.clone();
                state.lock().active_device = name;
                Some(stream)
            }
            Err(err) => {
                state.lock().error = Some(err);
                None
            }
        };

    let load_gen = Arc::new(AtomicU64::new(0));
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let http = Client::builder()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap_or_else(|_| Client::new());
    let mut default_poll_ticks = 0u32;
    let mut pending_track: Option<(u64, f32)> = None;

    loop {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                AudioCommand::LoadAndPlay {
                    track_id,
                    resolved,
                    expected_duration_secs,
                    fade_secs,
                    mix_style,
                } => {
                    let my_gen = load_gen.fetch_add(1, Ordering::SeqCst) + 1;
                    cancel_flag.store(true, Ordering::SeqCst);
                    let exp_dur = expected_duration_secs.max(0.0);
                    let keep_old_for_crossfade = {
                        let mut s = shared.lock();
                        let can_xf = fade_secs > 0.02
                            && s.playing
                            && !s.samples.is_empty()
                            && s.track_id != Some(track_id)
                            && s.cursor + 1 < s.samples.len();
                        if !can_xf {
                            s.playing = false;
                            s.outgoing = None;
                            s.fade_in_pos_frames = 0;
                            s.fade_in_total_frames = 0;
                            s.fade_in_filters = None;
                            s.samples.clear();
                            s.samples.shrink_to_fit();
                            s.cursor = 0;
                            s.ended = false;
                            s.track_id = Some(track_id);
                            s.active_gen = my_gen;
                            s.expected_duration_secs = exp_dur;
                            s.fully_decoded = false;
                            s.crossfade_triggered = false;
                        }
                        can_xf
                    };
                    if keep_old_for_crossfade {
                        pending_track = Some((track_id, exp_dur));
                    } else {
                        pending_track = None;
                    }
                    {
                        let mut st = state.lock();
                        st.is_loading = true;
                        if !keep_old_for_crossfade {
                            st.is_playing = false;
                        }
                        st.track_id = Some(track_id);
                        st.position_secs = 0.0;
                        st.duration_secs = exp_dur;
                        st.finished_track_id = None;
                        st.crossfade_next_track_id = None;
                        st.error = None;
                    }

                    let new_cancel = Arc::new(AtomicBool::new(false));
                    cancel_flag.store(false, Ordering::SeqCst);
                    let shared_loader = Arc::clone(&shared);
                    let state_loader = Arc::clone(&state);
                    let gen_loader = Arc::clone(&load_gen);
                    let http_loader = http.clone();
                    let actual_fade = if keep_old_for_crossfade { fade_secs } else { 0.0 };

                    thread::spawn(move || {
                        if let Err(err) = load_and_decode_track(
                            my_gen,
                            track_id,
                            resolved,
                            exp_dur,
                            actual_fade,
                            mix_style,
                            &http_loader,
                            &shared_loader,
                            &state_loader,
                            &gen_loader,
                            &new_cancel,
                        ) {
                            if gen_loader.load(Ordering::SeqCst) == my_gen {
                                let mut st = state_loader.lock();
                                st.is_loading = false;
                                st.is_playing = false;
                                st.error = Some(err);
                            }
                        }
                    });
                }
                AudioCommand::Pause => {
                    shared.lock().playing = false;
                    state.lock().is_playing = false;
                }
                AudioCommand::Resume => {
                    let mut s = shared.lock();
                    if !s.samples.is_empty() || (!s.fully_decoded && s.track_id.is_some()) {
                        if s.fully_decoded && s.cursor + 2 >= s.samples.len() && !s.samples.is_empty() {
                            s.cursor = 0;
                        }
                        s.playing = true;
                        s.ended = false;
                        state.lock().is_playing = true;
                    }
                }
                AudioCommand::Stop => {
                    load_gen.fetch_add(1, Ordering::SeqCst);
                    pending_track = None;
                    let mut s = shared.lock();
                    s.playing = false;
                    s.outgoing = None;
                    s.fade_in_pos_frames = 0;
                    s.fade_in_total_frames = 0;
                    s.fade_in_filters = None;
                    s.samples.clear();
                    s.samples.shrink_to_fit();
                    s.cursor = 0;
                    s.ended = false;
                    s.track_id = None;
                    s.active_gen = 0;
                    s.expected_duration_secs = 0.0;
                    s.fully_decoded = false;
                    s.crossfade_triggered = false;
                    let mut st = state.lock();
                    st.is_playing = false;
                    st.is_loading = false;
                    st.position_secs = 0.0;
                    st.duration_secs = 0.0;
                    st.crossfade_next_track_id = None;
                }
                AudioCommand::SeekSecs(secs) => {
                    let mut s = shared.lock();
                    seek_shared_buffer(&mut s, secs);
                    let sr = s.sample_rate.max(1) as f32;
                    let new_pos = (s.cursor / 2) as f32 / sr;
                    let awaiting_buf = s.track_id.is_some()
                        && !s.fully_decoded
                        && (s.samples.is_empty() || s.cursor + 1 >= s.samples.len());
                    drop(s);
                    let mut st = state.lock();
                    st.position_secs = new_pos;
                    st.finished_track_id = None;
                    st.crossfade_next_track_id = None;
                    if awaiting_buf {
                        st.is_loading = true;
                    }
                }
                AudioCommand::SetVolume(vol) => {
                    shared.lock().volume = perceptual_volume_gain(vol);
                }
                AudioCommand::UpdateEq(eq) => {
                    shared.lock().rebuild_eq(&eq);
                }
                AudioCommand::ConfigureCrossfade { enabled, secs, curve } => {
                    let mut s = shared.lock();
                    s.crossfade_enabled = enabled;
                    s.crossfade_secs = secs.clamp(0.5, 12.0);
                    s.crossfade_curve = CrossfadeCurve::from_str(&curve);
                    s.crossfade_triggered = false;
                }
                AudioCommand::SetOutputDevice(dev) => {
                    selected_device = dev;
                    stream_holder = None;
                    match setup_cpal_output(Arc::clone(&shared), selected_device.as_deref()) {
                        Ok((stream, _sr, name)) => {
                            active_device_name = name.clone();
                            let mut st = state.lock();
                            st.active_device = name;
                            st.error = None;
                            stream_holder = Some(stream);
                        }
                        Err(err) => {
                            state.lock().error = Some(err);
                        }
                    }
                }
            }
        }

        // Auto-follow Windows default output device when in "System Default" mode (every ~1s)
        default_poll_ticks = default_poll_ticks.wrapping_add(1);
        if selected_device.is_none() && default_poll_ticks % 40 == 0 {
            let sys_default = cpal::default_host()
                .default_output_device()
                .and_then(|d| d.name().ok());
            if let Some(ref def_name) = sys_default {
                if *def_name != active_device_name {
                    stream_holder = None;
                    if let Ok((stream, _sr, name)) =
                        setup_cpal_output(Arc::clone(&shared), None)
                    {
                        active_device_name = name.clone();
                        state.lock().active_device = name;
                        stream_holder = Some(stream);
                    }
                }
            }
        }
        let _keep_stream = &stream_holder;

        // Sync snapshot state for UI
        {
            let mut s = shared.lock();
            if let Some((pid, _)) = pending_track {
                if s.track_id == Some(pid) {
                    pending_track = None;
                }
            }
            let waiting_pending = pending_track
                .map(|(pid, _)| s.track_id != Some(pid))
                .unwrap_or(false);

            let sr = s.sample_rate.max(1) as f32;
            let pos = (s.cursor / 2) as f32 / sr;
            let decoded_dur = (s.samples.len() / 2) as f32 / sr;
            let exp_dur = s.expected_duration_secs;
            let fully_decoded = s.fully_decoded;
            let ended = s.ended;
            let finished_id = if ended && !waiting_pending {
                s.ended = false;
                s.track_id
            } else {
                if ended {
                    s.ended = false;
                }
                None
            };
            let xf_next_id = if !waiting_pending
                && should_trigger_auto_crossfade(
                    s.crossfade_enabled,
                    s.crossfade_secs,
                    s.fully_decoded,
                    s.playing,
                    ended,
                    s.crossfade_triggered,
                    pos,
                    decoded_dur,
                ) {
                s.crossfade_triggered = true;
                s.track_id
            } else {
                None
            };
            let buffering = s.track_id.is_some()
                && !s.fully_decoded
                && (s.samples.is_empty() || s.cursor + 1 >= s.samples.len());
            let playing = s.playing;
            let spectrum = s.spectrum;
            drop(s);

            let mut st = state.lock();
            if waiting_pending {
                st.position_secs = 0.0;
                st.is_loading = true;
                st.is_playing = false;
            } else {
                st.position_secs = pos;
                let next_dur = effective_duration_secs(exp_dur, decoded_dur, fully_decoded);
                if next_dur > 0.0 {
                    st.duration_secs = next_dur;
                }
                st.is_playing = playing;
                st.is_loading = buffering;
            }
            st.spectrum = spectrum;
            if let Some(fid) = finished_id {
                st.finished_track_id = Some(fid);
            }
            if let Some(xfid) = xf_next_id {
                st.crossfade_next_track_id = Some(xfid);
            }
        }

        thread::sleep(Duration::from_millis(25));
    }
}

fn effective_duration_secs(expected_dur: f32, decoded_dur: f32, fully_decoded: bool) -> f32 {
    if fully_decoded && decoded_dur > 0.0 {
        decoded_dur
    } else if expected_dur > 0.0 {
        expected_dur.max(decoded_dur)
    } else {
        decoded_dur.max(0.0)
    }
}

fn load_and_decode_track(
    my_gen: u64,
    track_id: u64,
    resolved: ResolvedAudio,
    expected_duration_secs: f32,
    fade_secs: f32,
    mix_style: CrossfadeMixStyle,
    http: &Client,
    shared: &Arc<Mutex<SharedBuffer>>,
    state: &Arc<Mutex<AudioState>>,
    gen_atomic: &Arc<AtomicU64>,
    _cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    let target_sr = shared.lock().sample_rate.max(8000);

    match resolved {
        ResolvedAudio::ProgressiveMp3(url) => {
            let bytes = http
                .get(&url)
                .send()
                .map_err(|e| format!("Audio download error: {e}"))?
                .bytes()
                .map_err(|e| format!("Audio read error: {e}"))?
                .to_vec();

            if gen_atomic.load(Ordering::SeqCst) != my_gen {
                return Ok(());
            }

            let decoded = decode_audio_bytes(bytes, Some("mp3"), target_sr)?;
            if gen_atomic.load(Ordering::SeqCst) != my_gen {
                return Ok(());
            }

            {
                let mut s = shared.lock();
                if gen_atomic.load(Ordering::SeqCst) != my_gen {
                    return Ok(());
                }
                s.install_new_track_pcm(
                    track_id,
                    my_gen,
                    expected_duration_secs,
                    decoded,
                    true,
                    fade_secs,
                    mix_style,
                );
            }
            let mut st = state.lock();
            st.is_loading = false;
            st.is_playing = true;
        }
        ResolvedAudio::HlsPlaylist { url, mime_type } => {
            let m3u8 = http
                .get(&url)
                .send()
                .map_err(|e| format!("HLS playlist fetch error: {e}"))?
                .text()
                .map_err(|e| format!("HLS playlist read error: {e}"))?;

            let seg_urls = parse_m3u8_segments(&m3u8, &url);
            if seg_urls.is_empty() {
                return Err("Пустой HLS плейлист аудио".into());
            }

            let ext_hint = if mime_type.contains("mp4") || mime_type.contains("aac") {
                "mp4"
            } else {
                "mp3"
            };

            // Download segments incrementally so playback starts almost immediately
            let mut started = false;
            let mut combined_bytes: Vec<u8> = Vec::new();
            let mut mp3_init_pcm: Vec<i16> = Vec::new();
            let mut pushed_samples = 0usize;
            let mut init_decoded_chunks = 0usize;

            for (idx, seg_url) in seg_urls.iter().enumerate() {
                if gen_atomic.load(Ordering::SeqCst) != my_gen {
                    return Ok(());
                }
                let seg_bytes = http
                    .get(seg_url)
                    .send()
                    .map_err(|e| format!("HLS segment error: {e}"))?
                    .bytes()
                    .map_err(|e| format!("HLS segment read error: {e}"))?;

                if ext_hint == "mp3" {
                    if let Ok(seg_pcm) = decode_audio_bytes(seg_bytes.to_vec(), Some("mp3"), target_sr) {
                        if gen_atomic.load(Ordering::SeqCst) != my_gen {
                            return Ok(());
                        }
                        if !started {
                            mp3_init_pcm.extend_from_slice(&seg_pcm);
                            if idx >= 1 || idx + 1 == seg_urls.len() {
                                let mut s = shared.lock();
                                if gen_atomic.load(Ordering::SeqCst) != my_gen {
                                    return Ok(());
                                }
                                s.install_new_track_pcm(
                                    track_id,
                                    my_gen,
                                    expected_duration_secs,
                                    std::mem::take(&mut mp3_init_pcm),
                                    false,
                                    fade_secs,
                                    mix_style,
                                );
                                started = true;
                                let buffering = s.cursor + 1 >= s.samples.len();
                                drop(s);
                                let mut st = state.lock();
                                st.is_loading = buffering;
                                st.is_playing = true;
                            }
                        } else {
                            let mut s = shared.lock();
                            if s.active_gen != my_gen || s.track_id != Some(track_id) {
                                return Ok(());
                            }
                            s.samples.extend_from_slice(&seg_pcm);
                        }
                        init_decoded_chunks += 1;
                    }
                } else {
                    combined_bytes.extend_from_slice(&seg_bytes);
                    let seeking_ahead = {
                        let s = shared.lock();
                        started && s.cursor + 1 >= s.samples.len()
                    };
                    let periodic_flush = started && idx > 1 && (idx % 12 == 0);
                    // Fast start at idx == 1, plus progressive flush on forward seek or every 12 segments
                    if (!started && idx >= 1) || (seeking_ahead && idx % 2 == 0) || periodic_flush {
                        if let Ok(pcm) = decode_audio_bytes(combined_bytes.clone(), Some("mp4"), target_sr) {
                            if gen_atomic.load(Ordering::SeqCst) != my_gen {
                                return Ok(());
                            }
                            let mut s = shared.lock();
                            if gen_atomic.load(Ordering::SeqCst) != my_gen {
                                return Ok(());
                            }
                            if !started {
                                pushed_samples = pcm.len();
                                s.install_new_track_pcm(
                                    track_id,
                                    my_gen,
                                    expected_duration_secs,
                                    pcm,
                                    false,
                                    fade_secs,
                                    mix_style,
                                );
                                started = true;
                                let buffering = s.cursor + 1 >= s.samples.len();
                                drop(s);
                                let mut st = state.lock();
                                st.is_loading = buffering;
                                st.is_playing = true;
                            } else if s.active_gen == my_gen
                                && s.track_id == Some(track_id)
                                && pcm.len() > pushed_samples
                            {
                                s.samples.extend_from_slice(&pcm[pushed_samples..]);
                                pushed_samples = pcm.len();
                            }
                        }
                    }
                }
            }

            if ext_hint != "mp3" && !combined_bytes.is_empty() {
                let pcm = decode_audio_bytes(combined_bytes, Some("mp4"), target_sr)?;
                if gen_atomic.load(Ordering::SeqCst) != my_gen {
                    return Ok(());
                }
                let mut s = shared.lock();
                if gen_atomic.load(Ordering::SeqCst) != my_gen {
                    return Ok(());
                }
                if !started {
                    s.install_new_track_pcm(
                        track_id,
                        my_gen,
                        expected_duration_secs,
                        pcm,
                        true,
                        fade_secs,
                        mix_style,
                    );
                    let mut st = state.lock();
                    st.is_loading = false;
                    st.is_playing = true;
                } else if s.active_gen == my_gen && s.track_id == Some(track_id) {
                    if pcm.len() > pushed_samples {
                        s.samples.extend_from_slice(&pcm[pushed_samples..]);
                    }
                    let limit = s.samples.len().saturating_sub(2) & !1;
                    if s.cursor > limit {
                        s.cursor = limit;
                    }
                    s.fully_decoded = true;
                }
            } else if ext_hint == "mp3" && init_decoded_chunks == 0 {
                return Err("Не удалось декодировать HLS MP3 сегменты".into());
            } else if ext_hint == "mp3" {
                let mut s = shared.lock();
                if !started && !mp3_init_pcm.is_empty() && gen_atomic.load(Ordering::SeqCst) == my_gen {
                    s.install_new_track_pcm(
                        track_id,
                        my_gen,
                        expected_duration_secs,
                        std::mem::take(&mut mp3_init_pcm),
                        true,
                        fade_secs,
                        mix_style,
                    );
                    let mut st = state.lock();
                    st.is_loading = false;
                    st.is_playing = true;
                } else if s.active_gen == my_gen && s.track_id == Some(track_id) {
                    let limit = s.samples.len().saturating_sub(2) & !1;
                    if s.cursor > limit {
                        s.cursor = limit;
                    }
                    s.fully_decoded = true;
                }
            }
        }
    }

    Ok(())
}

fn parse_m3u8_segments(m3u8: &str, base_url: &str) -> Vec<String> {
    let base_prefix = base_url
        .rsplit_once('/')
        .map(|(p, _)| p)
        .unwrap_or(base_url);
    let mut urls = Vec::new();
    for line in m3u8.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("#EXT-X-MAP:URI=\"") {
            if let Some(uri) = rest.split('"').next() {
                urls.push(resolve_rel_url(uri, base_prefix));
            }
            continue;
        }
        if trimmed.starts_with('#') {
            continue;
        }
        urls.push(resolve_rel_url(trimmed, base_prefix));
    }
    urls
}

fn resolve_rel_url(uri: &str, base_prefix: &str) -> String {
    if uri.starts_with("http://") || uri.starts_with("https://") {
        uri.to_string()
    } else {
        format!("{base_prefix}/{}", uri.trim_start_matches('/'))
    }
}

fn decode_audio_bytes(
    bytes: Vec<u8>,
    ext_hint: Option<&str>,
    target_sr: u32,
) -> Result<Vec<i16>, String> {
    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = ext_hint {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("Audio probe failed: {e}"))?;

    let mut format = probed.format;
    let track = format
        .default_track()
        .ok_or_else(|| "No audio track found in stream".to_string())?;
    let track_id = track.id;
    let src_sr = track.codec_params.sample_rate.unwrap_or(44100);
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| format!("Unsupported codec: {e}"))?;

    let mut stereo_pcm: Vec<i16> = Vec::new();
    let mut sample_buf: Option<SampleBuffer<i16>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(_)) => break,
            Err(SymphoniaError::ResetRequired) => break,
            Err(_) => break,
        };
        if packet.track_id() != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(decoded) => {
                let spec = *decoded.spec();
                let ch = spec.channels.count();
                let buf = sample_buf.get_or_insert_with(|| {
                    SampleBuffer::<i16>::new(decoded.capacity() as u64, spec)
                });
                buf.copy_interleaved_ref(decoded);
                let data = buf.samples();
                if ch == 1 {
                    for &s in data {
                        stereo_pcm.push(s);
                        stereo_pcm.push(s);
                    }
                } else if ch >= 2 {
                    for frame in data.chunks_exact(ch) {
                        stereo_pcm.push(frame[0]);
                        stereo_pcm.push(frame[1]);
                    }
                }
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(_) => break,
        }
    }

    if stereo_pcm.is_empty() {
        return Err("Decoded audio buffer is empty".into());
    }

    if src_sr == target_sr {
        stereo_pcm.shrink_to_fit();
        Ok(stereo_pcm)
    } else {
        Ok(resample_stereo_linear(&stereo_pcm, src_sr, target_sr))
    }
}

fn resample_stereo_linear(input: &[i16], src_sr: u32, dst_sr: u32) -> Vec<i16> {
    let in_frames = input.len() / 2;
    if in_frames < 2 || src_sr == 0 || dst_sr == 0 {
        return input.to_vec();
    }
    let ratio = src_sr as f64 / dst_sr as f64;
    let out_frames = ((in_frames as f64) / ratio).ceil() as usize;
    let mut out = Vec::with_capacity(out_frames * 2);

    for i in 0..out_frames {
        let pos = (i as f64) * ratio;
        let idx = (pos as usize).min(in_frames - 2);
        let frac = (pos - idx as f64) as f32;
        let i0 = idx * 2;
        let i1 = (idx + 1) * 2;
        let l0 = input[i0] as f32;
        let l1 = input[i1] as f32;
        let r0 = input[i0 + 1] as f32;
        let r1 = input[i1 + 1] as f32;
        out.push((l0 + (l1 - l0) * frac).round().clamp(-32768.0, 32767.0) as i16);
        out.push((r0 + (r1 - r0) * frac).round().clamp(-32768.0, 32767.0) as i16);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::soundcloud::{ResolvedAudio, SoundCloudClient};

    #[test]
    fn lists_output_devices_without_panic() {
        let _devs = list_output_devices();
    }

    #[test]
    fn perceptual_volume_stays_gentle_near_minimum() {
        assert_eq!(perceptual_volume_gain(0.0), 0.0);
        let g_low = perceptual_volume_gain(0.05);
        let g_mid = perceptual_volume_gain(0.50);
        let g_unity = perceptual_volume_gain(1.0);
        let g_max = perceptual_volume_gain(1.2);
        assert!(g_low > 0.0 && g_low < 0.003, "5% gain {g_low} too loud");
        assert!(g_mid > g_low && g_mid < 0.12, "50% gain {g_mid} out of perceptual range");
        assert!((g_unity - 1.0).abs() < 1e-5);
        assert!(g_max > 1.0 && g_max <= 1.35);
    }

    #[test]
    fn effective_duration_keeps_expected_until_fully_decoded() {
        assert_eq!(effective_duration_secs(211.0, 10.0, false), 211.0);
        assert_eq!(effective_duration_secs(211.0, 211.4, false), 211.4);
        assert_eq!(effective_duration_secs(211.0, 210.8, true), 210.8);
        assert_eq!(effective_duration_secs(0.0, 10.0, false), 10.0);
    }

    #[test]
    fn seeking_during_partial_buffer_does_not_end_track() {
        let shared = Arc::new(Mutex::new(SharedBuffer::new(
            48000,
            &EqSettings::default(),
            0.85,
        )));
        {
            let mut s = shared.lock();
            s.track_id = Some(999);
            s.expected_duration_secs = 180.0;
            s.fully_decoded = false;
            s.playing = true;
            // Only 10 seconds buffered so far (48000 * 10 * 2 stereo samples)
            s.samples = vec![1000; 48000 * 10 * 2];
            seek_shared_buffer(&mut s, 60.0);
            assert_eq!(s.cursor, 48000 * 60 * 2);
            assert!(!s.ended);
        }

        // Audio callback runs while cursor is ahead of decoded HLS buffer: must output silence and NOT set ended
        let mut out = [1.0_f32; 512];
        fill_output_f32(&mut out, 2, &shared);
        assert!(out.iter().all(|&x| x == 0.0));
        {
            let s = shared.lock();
            assert!(!s.ended, "must not mark ended while track is still decoding");
            assert!(s.playing);
            assert_eq!(s.cursor, 48000 * 60 * 2);
        }

        // Once fully decoded, hitting buffer end sets ended = true cleanly
        {
            let mut s = shared.lock();
            s.fully_decoded = true;
            seek_shared_buffer(&mut s, 60.0);
            assert!(s.cursor < s.samples.len());
            s.cursor = s.samples.len();
        }
        fill_output_f32(&mut out, 2, &shared);
        let s = shared.lock();
        assert!(s.ended);
        assert!(!s.playing);
    }

    #[test]
    fn parses_ext_x_map_and_segments() {
        let m3u8 = "#EXTM3U\n#EXT-X-MAP:URI=\"https://cdn.test/init.mp4\"\n#EXTINF:10.0,\nhttps://cdn.test/seg0.m4s\nseg1.m4s\n";
        let segs = parse_m3u8_segments(m3u8, "https://cdn.test/list/playlist.m3u8");
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0], "https://cdn.test/init.mp4");
        assert_eq!(segs[1], "https://cdn.test/seg0.m4s");
        assert_eq!(segs[2], "https://cdn.test/list/seg1.m4s");
    }

    #[test]
    fn resolves_and_decodes_real_soundcloud_stream() {
        let mut sc = SoundCloudClient::new(None, None);
        let tracks = sc.search_tracks("phonk", 3).expect("search failed");
        assert!(!tracks.is_empty(), "expected search results");

        let mut decoded_ok = false;
        for track in &tracks {
            if let Ok(resolved) = sc.resolve_track_audio(track) {
                match resolved {
                    ResolvedAudio::ProgressiveMp3(url) => {
                        let bytes = sc.fetch_bytes(&url).expect("mp3 fetch");
                        let pcm = decode_audio_bytes(bytes, Some("mp3"), 48000).expect("mp3 decode");
                        assert!(pcm.len() > 1000);
                        decoded_ok = true;
                        break;
                    }
                    ResolvedAudio::HlsPlaylist { url, mime_type } => {
                        let m3u8_bytes = sc.fetch_bytes(&url).expect("m3u8 fetch");
                        let m3u8 = String::from_utf8_lossy(&m3u8_bytes);
                        let segs = parse_m3u8_segments(&m3u8, &url);
                        assert!(segs.len() >= 2);
                        let mut buf = Vec::new();
                        for seg in segs.iter().take(2) {
                            buf.extend_from_slice(&sc.fetch_bytes(seg).expect("seg fetch"));
                        }
                        let ext = if mime_type.contains("mp4") { "mp4" } else { "mp3" };
                        let pcm = decode_audio_bytes(buf, Some(ext), 48000).expect("hls decode");
                        assert!(pcm.len() > 1000);
                        decoded_ok = true;
                        break;
                    }
                }
            }
        }
        assert!(decoded_ok, "should resolve and decode at least one SoundCloud track");
    }

    #[test]
    fn crossfade_curves_and_trigger_logic_behave_cleanly() {
        let (o0, i0) = CrossfadeCurve::EqualPower.gains(0.0);
        let (om, im) = CrossfadeCurve::EqualPower.gains(0.5);
        let (o1, i1) = CrossfadeCurve::EqualPower.gains(1.0);
        assert!((o0 - 1.0).abs() < 1e-5 && i0.abs() < 1e-5);
        assert!((om * om + im * im - 1.0).abs() < 1e-4);
        assert!(o1.abs() < 1e-5 && (i1 - 1.0).abs() < 1e-5);

        let (lo, li) = CrossfadeCurve::Linear.gains(0.25);
        assert!((lo - 0.75).abs() < 1e-5 && (li - 0.25).abs() < 1e-5);

        assert!(!should_trigger_auto_crossfade(false, 4.0, true, true, false, false, 96.0, 100.0));
        assert!(!should_trigger_auto_crossfade(true, 4.0, false, true, false, false, 96.0, 100.0));
        assert!(!should_trigger_auto_crossfade(true, 4.0, true, true, false, false, 5.0, 6.0));
        assert!(!should_trigger_auto_crossfade(true, 4.0, true, true, false, false, 90.0, 100.0));
        assert!(should_trigger_auto_crossfade(true, 4.0, true, true, false, false, 96.2, 100.0));
    }

    #[test]
    fn outgoing_deck_blends_and_clears_after_fade() {
        let eq = EqSettings {
            enabled: false,
            ..EqSettings::default()
        };
        let shared = Arc::new(Mutex::new(SharedBuffer::new(8000, &eq, 1.0)));
        {
            let mut s = shared.lock();
            s.crossfade_curve = CrossfadeCurve::Linear;
            // Old track: constant +16384 (~0.5) for 8000 frames (1.0s at 8kHz)
            s.install_new_track_pcm(1, 1, 1.0, vec![16384; 8000 * 2], true, 0.0, CrossfadeMixStyle::Standard);
            // Crossfade over 0.25s (= 2000 frames at 8kHz) into new track constant +8192 (~0.25)
            s.install_new_track_pcm(2, 2, 1.0, vec![8192; 8000 * 2], true, 0.25, CrossfadeMixStyle::Standard);
            assert!(s.outgoing.is_some());
            assert_eq!(s.fade_in_total_frames, 2000);
        }

        // First buffer (1000 frames = half of 0.25s fade) must blend outgoing & incoming smoothly
        let mut buf = vec![0.0_f32; 1000 * 2];
        fill_output_f32(&mut buf, 2, &shared);
        assert!(buf[0] > 0.45 && buf[0] < 0.55);
        assert!(shared.lock().outgoing.is_some());

        // Next 1000 frames finishes 0.25s fade and automatically clears outgoing deck
        fill_output_f32(&mut buf, 2, &shared);
        assert!(shared.lock().outgoing.is_none());
        assert_eq!(shared.lock().fade_in_total_frames, 0);
    }

    #[test]
    fn smart_eq_bass_swap_and_vocal_dip_blend_cleanly() {
        let eq = EqSettings {
            enabled: false,
            ..EqSettings::default()
        };
        let shared = Arc::new(Mutex::new(SharedBuffer::new(44100, &eq, 1.0)));
        {
            let mut s = shared.lock();
            s.crossfade_curve = CrossfadeCurve::EqualPower;
            s.install_new_track_pcm(1, 1, 1.0, vec![12000; 44100 * 2], true, 0.0, CrossfadeMixStyle::Standard);
            s.install_new_track_pcm(2, 2, 1.0, vec![10000; 44100 * 2], true, 0.5, CrossfadeMixStyle::VocalAwareEq);
            assert!(s.outgoing.is_some());
            assert!(s.fade_in_filters.is_some());
        }

        let mut buf = vec![0.0_f32; 12000 * 2];
        fill_output_f32(&mut buf, 2, &shared);
        assert!(buf.iter().all(|v| v.is_finite()));
        fill_output_f32(&mut buf, 2, &shared);
        assert!(shared.lock().outgoing.is_none());
        assert!(shared.lock().fade_in_filters.is_none());
    }
}
