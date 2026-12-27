//! Deterministic, zero-latency streaming PCM16 cute-robot voice processor.
//!
//! Replaces unstable multi-adjective TTS prompt instructions with a clean,
//! 100% consistent acoustic pipeline applied directly to 24 kHz mono PCM16 / WAV:
//! 1. Smooth 4-point Catmull-Rom fractional lift (+0.76~1.25 semitones) for a compact,
//!    lively companion-robot vocal tract without vocoder warble or chipmunk artifacts.
//! 2. Compact ceramic-body EQ (gentle sub-chest trim, crisp presence lift, silky top end).
//! 3. Subtle Schroeder allpass + LP-damped micro-comb ceramic-speaker halo (Astro Bot / EVE
//!    companion sheen) with damped feedback so Mandarin sibilants never ring harshly.
//! 4. Soft-knee warmth limiter and continuous chunk-boundary state (odd-byte carry +
//!    resampler/filter continuity) for bit-exact streaming playback.

use std::f64::consts::PI;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CuteRobotVoicePreset {
    /// "小柠" — Girl cat-ear companion: brighter chibi lift + sparkling ceramic halo.
    Girl,
    /// "小墨" — Boy ice-blue companion: youthful nimble lift + warm clean robotic halo.
    Boy,
}

impl CuteRobotVoicePreset {
    pub(crate) fn for_persona(persona: &str) -> Self {
        if persona.eq_ignore_ascii_case("girl") {
            Self::Girl
        } else {
            Self::Boy
        }
    }

    fn params(self) -> PresetParams {
        match self {
            Self::Girl => PresetParams {
                speed_ratio: 1.075,
                low_shelf_hz: 180.0,
                low_shelf_db: -3.5,
                presence_hz: 3250.0,
                presence_q: 1.05,
                presence_db: 2.3,
                high_shelf_hz: 7600.0,
                high_shelf_db: -2.2,
                ap_ms: 1.85,
                ap_g: 0.28,
                comb_ms: 3.20,
                comb_fb: 0.32,
                comb_lp_hz: 2800.0,
                dry_gain: 0.86,
                wet_gain: 0.21,
                makeup_gain: 1.38,
            },
            Self::Boy => PresetParams {
                speed_ratio: 1.045,
                low_shelf_hz: 155.0,
                low_shelf_db: -3.0,
                presence_hz: 2850.0,
                presence_q: 1.05,
                presence_db: 2.1,
                high_shelf_hz: 7400.0,
                high_shelf_db: -2.0,
                ap_ms: 2.25,
                ap_g: 0.26,
                comb_ms: 4.10,
                comb_fb: 0.31,
                comb_lp_hz: 2500.0,
                dry_gain: 0.87,
                wet_gain: 0.20,
                makeup_gain: 1.32,
            },
        }
    }
}

#[derive(Clone, Copy)]
struct PresetParams {
    speed_ratio: f64,
    low_shelf_hz: f64,
    low_shelf_db: f64,
    presence_hz: f64,
    presence_q: f64,
    presence_db: f64,
    high_shelf_hz: f64,
    high_shelf_db: f64,
    ap_ms: f64,
    ap_g: f32,
    comb_ms: f64,
    comb_fb: f32,
    comb_lp_hz: f64,
    dry_gain: f32,
    wet_gain: f32,
    makeup_gain: f32,
}

#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Biquad {
    fn low_shelf(sr: f64, fc: f64, gain_db: f64, slope: f64) -> Self {
        let f = fc.clamp(20.0, sr * 0.45);
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * f / sr;
        let cos_w = w0.cos();
        let sin_w = w0.sin();
        let alpha = (sin_w / 2.0) * (((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).max(0.0)).sqrt();
        let beta = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) - (a - 1.0) * cos_w + beta);
        let b1 = 2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w);
        let b2 = a * ((a + 1.0) - (a - 1.0) * cos_w - beta);
        let a0 = (a + 1.0) + (a - 1.0) * cos_w + beta;
        let a1 = -2.0 * ((a - 1.0) + (a + 1.0) * cos_w);
        let a2 = (a + 1.0) + (a - 1.0) * cos_w - beta;
        Self::from_normalized(b0, b1, b2, a0, a1, a2)
    }

    fn peaking(sr: f64, fc: f64, q: f64, gain_db: f64) -> Self {
        let f = fc.clamp(20.0, sr * 0.45);
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * f / sr;
        let cos_w = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.2));

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w;
        let a2 = 1.0 - alpha / a;
        Self::from_normalized(b0, b1, b2, a0, a1, a2)
    }

    fn high_shelf(sr: f64, fc: f64, gain_db: f64, slope: f64) -> Self {
        let f = fc.clamp(20.0, sr * 0.45);
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * f / sr;
        let cos_w = w0.cos();
        let sin_w = w0.sin();
        let alpha = (sin_w / 2.0) * (((a + 1.0 / a) * (1.0 / slope - 1.0) + 2.0).max(0.0)).sqrt();
        let beta = 2.0 * a.sqrt() * alpha;

        let b0 = a * ((a + 1.0) + (a - 1.0) * cos_w + beta);
        let b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w);
        let b2 = a * ((a + 1.0) + (a - 1.0) * cos_w - beta);
        let a0 = (a + 1.0) - (a - 1.0) * cos_w + beta;
        let a1 = 2.0 * ((a - 1.0) - (a + 1.0) * cos_w);
        let a2 = (a + 1.0) - (a - 1.0) * cos_w - beta;
        Self::from_normalized(b0, b1, b2, a0, a1, a2)
    }

    fn from_normalized(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        let inv = if a0.abs() > 1e-12 { 1.0 / a0 } else { 1.0 };
        Self {
            b0: (b0 * inv) as f32,
            b1: (b1 * inv) as f32,
            b2: (b2 * inv) as f32,
            a1: (a1 * inv) as f32,
            a2: (a2 * inv) as f32,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

pub(crate) struct CuteRobotVoiceProcessor {
    params: PresetParams,
    sample_rate: u32,
    pending_odd: Option<u8>,
    /// Sliding input window for 4-point Catmull-Rom interpolation (seeded with 2 zeros).
    in_buf: Vec<f32>,
    read_pos: f64,
    low_shelf: Biquad,
    presence: Biquad,
    high_shelf: Biquad,
    ap_buf: Vec<f32>,
    ap_pos: usize,
    comb_buf: Vec<f32>,
    comb_pos: usize,
    comb_lp_state: f32,
    comb_lp_alpha: f32,
    emitted_samples: usize,
    fade_in_samples: usize,
}

impl CuteRobotVoiceProcessor {
    pub(crate) fn new(preset: CuteRobotVoicePreset, sample_rate: u32) -> Self {
        let sr = sample_rate.clamp(8_000, 96_000);
        let sr_f = sr as f64;
        let params = preset.params();

        let ap_len = ((params.ap_ms / 1000.0) * sr_f).round().max(4.0) as usize;
        let comb_len = ((params.comb_ms / 1000.0) * sr_f).round().max(8.0) as usize;
        let comb_lp_alpha = (1.0 - (-2.0 * PI * params.comb_lp_hz.clamp(200.0, sr_f * 0.45) / sr_f).exp()) as f32;
        let fade_in_samples = ((0.004 * sr_f).round() as usize).max(1);

        Self {
            params,
            sample_rate: sr,
            pending_odd: None,
            // Seed two leading zeros so index `read_pos = 1.0` always has valid `i - 1`.
            in_buf: vec![0.0, 0.0],
            read_pos: 1.0,
            low_shelf: Biquad::low_shelf(sr_f, params.low_shelf_hz, params.low_shelf_db, 0.85),
            presence: Biquad::peaking(sr_f, params.presence_hz, params.presence_q, params.presence_db),
            high_shelf: Biquad::high_shelf(sr_f, params.high_shelf_hz, params.high_shelf_db, 0.85),
            ap_buf: vec![0.0; ap_len],
            ap_pos: 0,
            comb_buf: vec![0.0; comb_len],
            comb_pos: 0,
            comb_lp_state: 0.0,
            comb_lp_alpha,
            emitted_samples: 0,
            fade_in_samples,
        }
    }

    /// Processes an arbitrary byte slice of mono s16le PCM16, safely carrying odd trailing bytes
    /// across streaming network chunks.
    pub(crate) fn process_pcm16_le(&mut self, bytes: &[u8]) -> Vec<u8> {
        if bytes.is_empty() {
            return Vec::new();
        }
        let mut cursor = 0usize;
        if let Some(prev_lo) = self.pending_odd.take() {
            let s = i16::from_le_bytes([prev_lo, bytes[0]]) as f32 / 32768.0;
            self.in_buf.push(s);
            cursor = 1;
        }
        let rem = &bytes[cursor..];
        let pairs = rem.len() / 2;
        self.in_buf.reserve(pairs);
        for chunk in rem[..pairs * 2].chunks_exact(2) {
            let s = i16::from_le_bytes([chunk[0], chunk[1]]) as f32 / 32768.0;
            self.in_buf.push(s);
        }
        if rem.len() % 2 == 1 {
            self.pending_odd = Some(rem[rem.len() - 1]);
        }

        self.drain_available_pcm()
    }

    /// Flushes cubic-interpolation lookahead and a brief smooth resonator decay tail at stream EOF.
    pub(crate) fn finish_pcm16_le(&mut self) -> Vec<u8> {
        self.pending_odd = None;
        // 2 lookahead samples + ~14ms gentle resonator decay tail
        let tail_samples = ((0.014 * self.sample_rate as f64).round() as usize).max(8) + 2;
        self.in_buf.extend(std::iter::repeat_n(0.0_f32, tail_samples));
        let mut out = self.drain_available_pcm();
        // Smooth 5ms cosine fade-out on the very end of the flushed tail to avoid any click.
        let total_samples = out.len() / 2;
        let fade_samples = ((0.005 * self.sample_rate as f64).round() as usize).min(total_samples);
        if fade_samples > 1 {
            let start = total_samples - fade_samples;
            for k in 0..fade_samples {
                let idx = (start + k) * 2;
                let s = i16::from_le_bytes([out[idx], out[idx + 1]]) as f32;
                let t = (k + 1) as f32 / fade_samples as f32;
                let gain = 0.5 * (1.0 + (std::f32::consts::PI * t).cos());
                let v = (s * gain).round().clamp(-32768.0, 32767.0) as i16;
                let le = v.to_le_bytes();
                out[idx] = le[0];
                out[idx + 1] = le[1];
            }
        }
        out
    }

    fn drain_available_pcm(&mut self) -> Vec<u8> {
        let approx_out = ((self.in_buf.len() as f64) / self.params.speed_ratio).ceil() as usize;
        let mut out = Vec::with_capacity(approx_out.saturating_mul(2));

        while (self.read_pos.floor() as usize) + 2 < self.in_buf.len() {
            let i = self.read_pos.floor() as usize;
            let t = (self.read_pos - i as f64) as f32;
            let y0 = self.in_buf[i - 1];
            let y1 = self.in_buf[i];
            let y2 = self.in_buf[i + 1];
            let y3 = self.in_buf[i + 2];

            let c0 = y1;
            let c1 = 0.5 * (y2 - y0);
            let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
            let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
            let resampled = ((c3 * t + c2) * t + c1) * t + c0;

            let processed = self.process_sample(resampled);
            let q = (processed * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
            out.extend_from_slice(&q.to_le_bytes());

            self.read_pos += self.params.speed_ratio;
        }

        let drop_count = (self.read_pos.floor() as usize).saturating_sub(1);
        if drop_count > 0 && drop_count < self.in_buf.len() {
            self.in_buf.drain(..drop_count);
            self.read_pos -= drop_count as f64;
        }
        out
    }

    #[inline]
    fn process_sample(&mut self, x: f32) -> f32 {
        // 1. Compact ceramic-body EQ
        let eq = self.high_shelf.process(self.presence.process(self.low_shelf.process(x)));

        // 2. Schroeder allpass micro-diffuser
        let ap_delayed = self.ap_buf[self.ap_pos];
        let ap_v = eq + self.params.ap_g * ap_delayed;
        let ap_out = ap_delayed - self.params.ap_g * ap_v;
        self.ap_buf[self.ap_pos] = ap_v;
        self.ap_pos += 1;
        if self.ap_pos >= self.ap_buf.len() {
            self.ap_pos = 0;
        }

        // 3. LP-damped short tuned comb (ceramic companion micro-resonator)
        let comb_delayed = self.comb_buf[self.comb_pos];
        self.comb_lp_state += self.comb_lp_alpha * (comb_delayed - self.comb_lp_state);
        self.comb_buf[self.comb_pos] = ap_out + self.params.comb_fb * self.comb_lp_state;
        self.comb_pos += 1;
        if self.comb_pos >= self.comb_buf.len() {
            self.comb_pos = 0;
        }

        let mut y = (self.params.dry_gain * eq + self.params.wet_gain * comb_delayed)
            * self.params.makeup_gain;

        // 4. Gentle 4ms fade-in at turn start
        if self.emitted_samples < self.fade_in_samples {
            let gain = (self.emitted_samples + 1) as f32 / self.fade_in_samples as f32;
            y *= gain;
        }
        self.emitted_samples = self.emitted_samples.saturating_add(1);

        // 5. Soft-knee warmth limiter (strictly clip-free)
        let abs_y = y.abs();
        if abs_y > 0.85 {
            let excess = (abs_y - 0.85) / 0.11;
            y = y.signum() * (0.85 + 0.11 * excess.tanh());
        }
        y.clamp(-0.97, 0.97)
    }
}

/// Processes a mono 16-bit PCM WAV buffer in-place style, returning a valid rewritten WAV.
/// Non-WAV or non-mono-PCM16 payloads (such as MP3/OGG or synthetic test fixtures) pass through untouched.
pub(crate) fn process_wav_pcm16_if_valid(
    wav_bytes: Vec<u8>,
    preset: CuteRobotVoicePreset,
) -> Vec<u8> {
    if wav_bytes.len() < 44 || &wav_bytes[0..4] != b"RIFF" || &wav_bytes[8..12] != b"WAVE" {
        return wav_bytes;
    }

    let mut pos = 12usize;
    let mut audio_format: Option<u16> = None;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_range: Option<(usize, usize)> = None;

    while pos + 8 <= wav_bytes.len() {
        let chunk_id = &wav_bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes([
            wav_bytes[pos + 4],
            wav_bytes[pos + 5],
            wav_bytes[pos + 6],
            wav_bytes[pos + 7],
        ]) as usize;
        let chunk_start = pos + 8;
        let chunk_end = chunk_start.saturating_add(chunk_size).min(wav_bytes.len());

        if chunk_id == b"fmt " && chunk_end >= chunk_start + 16 {
            audio_format = Some(u16::from_le_bytes([
                wav_bytes[chunk_start],
                wav_bytes[chunk_start + 1],
            ]));
            channels = Some(u16::from_le_bytes([
                wav_bytes[chunk_start + 2],
                wav_bytes[chunk_start + 3],
            ]));
            sample_rate = Some(u32::from_le_bytes([
                wav_bytes[chunk_start + 4],
                wav_bytes[chunk_start + 5],
                wav_bytes[chunk_start + 6],
                wav_bytes[chunk_start + 7],
            ]));
            bits_per_sample = Some(u16::from_le_bytes([
                wav_bytes[chunk_start + 14],
                wav_bytes[chunk_start + 15],
            ]));
        } else if chunk_id == b"data" {
            data_range = Some((chunk_start, chunk_end));
            break;
        }

        // RIFF chunks are 2-byte aligned
        let padded = chunk_size.saturating_add(chunk_size & 1);
        let next = chunk_start.saturating_add(padded);
        if next <= pos {
            break;
        }
        pos = next;
    }

    let (Some(1), Some(1), Some(sr), Some(16), Some((d_start, d_end))) =
        (audio_format, channels, sample_rate, bits_per_sample, data_range)
    else {
        return wav_bytes;
    };
    if d_end <= d_start || !(8_000..=96_000).contains(&sr) {
        return wav_bytes;
    }

    let mut dsp = CuteRobotVoiceProcessor::new(preset, sr);
    let mut processed = dsp.process_pcm16_le(&wav_bytes[d_start..d_end]);
    processed.extend_from_slice(&dsp.finish_pcm16_le());

    let data_len = processed.len().min(u32::MAX as usize) as u32;
    let riff_size = 36u32.saturating_add(data_len);
    let byte_rate = sr.saturating_mul(2);

    let mut out = Vec::with_capacity(44 + processed.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sr.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&processed);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_test_sine_pcm16(sr: u32, freq_hz: f64, dur_s: f64, amp: f64) -> Vec<u8> {
        let n = (sr as f64 * dur_s).round() as usize;
        let mut out = Vec::with_capacity(n * 2);
        for i in 0..n {
            let s = (2.0 * PI * freq_hz * (i as f64) / (sr as f64)).sin() * amp;
            let q = (s * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
            out.extend_from_slice(&q.to_le_bytes());
        }
        out
    }

    #[test]
    fn streaming_chunks_with_odd_boundaries_match_monolithic_output_bit_exact() {
        let pcm = synth_test_sine_pcm16(24_000, 320.0, 0.25, 0.55);

        let mut mono = CuteRobotVoiceProcessor::new(CuteRobotVoicePreset::Girl, 24_000);
        let mut expected = mono.process_pcm16_le(&pcm);
        expected.extend_from_slice(&mono.finish_pcm16_le());

        // Split into nasty irregular & odd-sized byte chunks
        let mut streamed = CuteRobotVoiceProcessor::new(CuteRobotVoicePreset::Girl, 24_000);
        let mut actual = Vec::new();
        let sizes = [1usize, 3, 7, 15, 31, 63, 127, 255, 513];
        let mut pos = 0usize;
        let mut si = 0usize;
        while pos < pcm.len() {
            let take = sizes[si % sizes.len()].min(pcm.len() - pos);
            actual.extend_from_slice(&streamed.process_pcm16_le(&pcm[pos..pos + take]));
            pos += take;
            si += 1;
        }
        actual.extend_from_slice(&streamed.finish_pcm16_le());

        assert_eq!(actual, expected, "chunked DSP output must be bit-exact with monolithic output");
        assert!(actual.len() > pcm.len() * 85 / 100 && actual.len() < pcm.len() * 105 / 100);
        let peak = actual
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(peak > 2000 && peak < 32_000, "unexpected peak={peak}");
    }

    #[test]
    fn wav_processor_rewrites_valid_pcm16_wav_and_passes_through_non_wav() {
        // Non-WAV mock payload passes through untouched
        let fake = b"RIFF:Vivian:hello".to_vec();
        assert_eq!(
            process_wav_pcm16_if_valid(fake.clone(), CuteRobotVoicePreset::Boy),
            fake
        );

        // Valid mono PCM16 WAV gets processed and header sizes stay consistent
        let pcm = synth_test_sine_pcm16(24_000, 260.0, 0.2, 0.6);
        let data_len = pcm.len() as u32;
        let mut wav = Vec::with_capacity(44 + pcm.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36u32 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&24_000u32.to_le_bytes());
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.extend_from_slice(&pcm);

        let out = process_wav_pcm16_if_valid(wav, CuteRobotVoicePreset::Boy);
        assert_eq!(&out[0..4], b"RIFF");
        assert_eq!(&out[8..12], b"WAVE");
        let out_riff = u32::from_le_bytes([out[4], out[5], out[6], out[7]]) as usize;
        let out_data = u32::from_le_bytes([out[40], out[41], out[42], out[43]]) as usize;
        assert_eq!(out_riff + 8, out.len());
        assert_eq!(out_data + 44, out.len());
        assert!(out_data > 0);
    }
}
