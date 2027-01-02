//! Speech activity extraction.
//!
//! Kotlin: sherpa-onnx Silero VAD over sherpa-decoded PCM (16kHz mono).
//! Rust: **ort** (ONNX Runtime) running the same `silero_vad.onnx` weights,
//! PCM produced by FFmpeg (`ffmpeg-next`, `ffmpeg` feature) or supplied by
//! the caller. The Silero VAD v5 graph takes 512-sample frames @16kHz with
//! (h, c) LSTM state tensors; threshold + hysteresis mirror Kotlin's
//! `sileroVad` config (threshold 0.5, min_speech 250ms, min_silence 100ms).

use anyhow::{anyhow, bail, Result};

use super::align::SpeechTimeline;

pub const VAD_SAMPLE_RATE: u32 = 16_000;
pub const VAD_FRAME_SAMPLES: usize = 512;
const SPEECH_THRESHOLD: f32 = 0.5;
const MIN_SPEECH_MS: i64 = 250;
const MIN_SILENCE_MS: i64 = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VadKind {
    Silero,
    /// Fallback energy-based detector used when no ONNX model is available.
    Energy,
}

pub struct SpeechSegment {
    pub start_ms: i64,
    pub end_ms: i64,
}

pub struct VadEngine {
    kind: VadKind,
    model_path: Option<std::path::PathBuf>,
}

impl Default for VadEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl VadEngine {
    pub fn new() -> Self {
        Self { kind: VadKind::Energy, model_path: None }
    }

    /// Enable the Silero ONNX model (requires the `vad` feature; the model
    /// file defaults to $SILERO_MODEL_PATH or `silero_vad.onnx`).
    pub fn with_model_path(mut self, path: std::path::PathBuf) -> Self {
        self.kind = VadKind::Silero;
        self.model_path = Some(path);
        self
    }

    pub fn kind(&self) -> VadKind {
        self.kind
    }

    /// Run VAD over mono 16kHz f32 PCM, returning (timestamp_ms, probability)
    /// samples and thresholded speech segments.
    pub async fn detect(&self, pcm: &[f32]) -> Result<(Vec<(i64, f32)>, Vec<SpeechSegment>)> {
        match self.kind {
            VadKind::Silero => self.detect_silero(pcm).await,
            VadKind::Energy => Ok(energy_vad(pcm)),
        }
    }

    pub async fn timeline(&self, pcm: &[f32], duration_ms: i64) -> Result<SpeechTimeline> {
        let (samples, segments) = self.detect(pcm).await?;
        let mut timeline = SpeechTimeline::from_probabilities(&samples, duration_ms, SPEECH_THRESHOLD);
        for seg in segments {
            timeline.mark_range(seg.start_ms, seg.end_ms, true);
        }
        Ok(timeline)
    }

    async fn detect_silero(&self, _pcm: &[f32]) -> Result<(Vec<(i64, f32)>, Vec<SpeechSegment>)> {
        #[cfg(not(feature = "vad"))]
        {
            bail!("Silero VAD requires the `vad` Cargo feature (ort). Falling back is the caller's choice — see VadKind::Energy.")
        }
        #[cfg(feature = "vad")]
        {
            self.detect_silero_ort(_pcm)
        }
    }

    #[cfg(feature = "vad")]
    fn detect_silero_ort(&self, pcm: &[f32]) -> Result<(Vec<(i64, f32)>, Vec<SpeechSegment>)> {
        use ort::value::TensorRef;

        let model_path = self
            .model_path
            .clone()
            .or_else(|| std::env::var("SILERO_MODEL_PATH").ok().map(std::path::PathBuf::from))
            .ok_or_else(|| anyhow!("no Silero model path configured (set SILERO_MODEL_PATH or VadEngine::with_model_path)"))?;
        let session = ort::session::Session::builder()?
            .commit_from_file(&model_path)
            .map_err(|e| anyhow!("ort session: {e}"))?;

        let frame_ms = (VAD_FRAME_SAMPLES as i64 * 1000) / VAD_SAMPLE_RATE as i64; // 32ms
        let mut state_h = vec![0f32; 2 * 64];
        let mut state_c = vec![0f32; 2 * 64];
        let mut samples: Vec<(i64, f32)> = Vec::new();

        let mut offset = 0usize;
        while offset + VAD_FRAME_SAMPLES <= pcm.len() {
            let frame = &pcm[offset..offset + VAD_FRAME_SAMPLES];
            let input = frame.to_vec();
            let inputs = ort::inputs![
                TensorRef::from_array((vec![1usize, VAD_FRAME_SAMPLES], input))?,
                TensorRef::from_array((vec![1usize, 2, 64], state_h.clone()))?,
                TensorRef::from_array((vec![1usize, 2, 64], state_c.clone()))?,
                TensorRef::from_array(([1usize, 1], vec![VAD_SAMPLE_RATE as i64]))?,
            ]
            .map_err(|e| anyhow!("ort inputs: {e}"))?;
            let outputs = session.run(inputs).map_err(|e| anyhow!("ort run: {e}"))?;
            let prob = outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| anyhow!("ort output: {e}"))?
                .1[0];
            // Silero returns [hn, cn] as outputs 1 and 2.
            if outputs.len() > 1 {
                if let Ok((_, data)) = outputs[1].try_extract_tensor::<f32>() {
                    state_h = data.to_vec();
                }
            }
            if outputs.len() > 2 {
                if let Ok((_, data)) = outputs[2].try_extract_tensor::<f32>() {
                    state_c = data.to_vec();
                }
            }
            let at_ms = offset as i64 * 1000 / VAD_SAMPLE_RATE as i64;
            samples.push((at_ms, prob));
            offset += VAD_FRAME_SAMPLES;
        }
        let _ = frame_ms;
        Ok((samples.clone(), threshold_segments(&samples)))
    }
}

/// Energy-based fallback VAD (RMS per 32ms frame with adaptive threshold).
/// Mirrors Kotlin's non-ML fallback path quality-wise: enough for autosync
/// correlation on clean dialogue tracks.
pub fn energy_vad(pcm: &[f32]) -> (Vec<(i64, f32)>, Vec<SpeechSegment>) {
    let mut frame_probs: Vec<(i64, f32)> = Vec::new();
    let mut energies: Vec<f32> = Vec::new();
    let mut offset = 0usize;
    while offset + VAD_FRAME_SAMPLES <= pcm.len() {
        let frame = &pcm[offset..offset + VAD_FRAME_SAMPLES];
        let rms = (frame.iter().map(|s| s * s).sum::<f32>() / frame.len() as f32).sqrt();
        energies.push(rms);
        offset += VAD_FRAME_SAMPLES;
    }
    if energies.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut sorted = energies.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = sorted[sorted.len() / 2];
    let p90 = sorted[((sorted.len() as f32 * 0.9) as usize).min(sorted.len() - 1)];
    let threshold = (median * 3.0).max(p90 * 0.25).max(0.01);
    for (i, rms) in energies.iter().enumerate() {
        let prob = if *rms >= threshold { 0.9 } else { (*rms / threshold.max(1e-6)).min(0.49) };
        let at_ms = (i * VAD_FRAME_SAMPLES) as i64 * 1000 / VAD_SAMPLE_RATE as i64;
        frame_probs.push((at_ms, prob));
    }
    let segments = threshold_segments(&frame_probs);
    (frame_probs, segments)
}

/// Threshold + hysteresis → speech segments (min speech/silence durations).
pub fn threshold_segments(samples: &[(i64, f32)]) -> Vec<SpeechSegment> {
    let mut segments = Vec::new();
    let mut current: Option<SpeechSegment> = None;
    let mut silence_ms = 0i64;
    let mut prev_end = 0i64;
    for &(at_ms, prob) in samples {
        prev_end = at_ms;
        if prob >= SPEECH_THRESHOLD {
            silence_ms = 0;
            match &mut current {
                Some(seg) => seg.end_ms = at_ms + 32,
                None => {
                    current = Some(SpeechSegment { start_ms: at_ms, end_ms: at_ms + 32 });
                }
            }
        } else if let Some(seg) = &mut current {
            silence_ms += 32;
            if silence_ms >= MIN_SILENCE_MS {
                if seg.end_ms - seg.start_ms >= MIN_SPEECH_MS {
                    segments.push(SpeechSegment { start_ms: seg.start_ms, end_ms: seg.end_ms });
                }
                current = None;
                silence_ms = 0;
            }
        }
    }
    if let Some(mut seg) = current {
        seg.end_ms = prev_end + 32;
        if seg.end_ms - seg.start_ms >= MIN_SPEECH_MS {
            segments.push(seg);
        }
    }
    segments
}

/// Decode any media file/URL to mono 16kHz PCM via FFmpeg (`ffmpeg` feature).
/// Without the feature this returns a clear error pointing at the gap.
pub async fn decode_pcm16k_mono(source: &str) -> Result<Vec<f32>> {
    #[cfg(not(feature = "ffmpeg"))]
    {
        let _ = source;
        bail!("Audio decoding requires the `ffmpeg` Cargo feature (ffmpeg-next). Supply PCM samples directly otherwise.")
    }
    #[cfg(feature = "ffmpeg")]
    {
        decode_pcm16k_mono_ffmpeg(source)
    }
}

#[cfg(feature = "ffmpeg")]
fn decode_pcm16k_mono_ffmpeg(source: &str) -> Result<Vec<f32>> {
    use ffmpeg_next as ff;
    ff::init().map_err(|e| anyhow!("ffmpeg init: {e}"))?;
    let mut ictx = ff::format::input(source).map_err(|e| anyhow!("open {source}: {e}"))?;
    let stream = ictx
        .streams()
        .best(ff::media::Type::Audio)
        .ok_or_else(|| anyhow!("no audio stream in {source}"))?;
    let stream_index = stream.index();
    let mut decoder = ff::decoder::new(stream.codec()).map_err(|e| anyhow!("decoder: {e}"))?;
    decoder.set_parameters(stream.parameters()).map_err(|e| anyhow!("params: {e}"))?;
    decoder.open().map_err(|e| anyhow!("open decoder: {e}"))?;

    let mut resampler = ff::software::resampling::context::Context::get(
        decoder.channel_layout(),
        decoder.format(),
        decoder.rate(),
        ff::channel_layout::ChannelLayout::MONO,
        ff::format::sample::format::Sample::F32(ff::format::sample::format::SampleFormat::default()),
        VAD_SAMPLE_RATE as i32,
    )
    .map_err(|e| anyhow!("resampler: {e}"))?;

    let mut out: Vec<f32> = Vec::new();
    let mut decoded = ff::frame::Audio::empty();
    let mut packet = ff::Packet::empty();
    while ictx.receive_packet(&mut packet).is_ok() {
        if packet.stream() != stream_index {
            continue;
        }
        decoder.send_packet(&packet).map_err(|e| anyhow!("send: {e}"))?;
        while decoder.receive_frame(&mut decoded).is_ok() {
            let mut resampled = ff::frame::Audio::empty();
            resampler
                .run(&decoded, &mut resampled)
                .map_err(|e| anyhow!("resample: {e}"))?;
            let plane = resampled.data(0);
            let n = resampled.samples();
            let floats = unsafe { std::slice::from_raw_parts(plane.as_ptr() as *const f32, n) };
            out.extend_from_slice(floats);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn energy_vad_detects_tone_bursts() {
        let mut pcm = vec![0f32; VAD_SAMPLE_RATE as usize * 2];
        for i in (VAD_SAMPLE_RATE as usize / 2)..(VAD_SAMPLE_RATE as usize) {
            pcm[i] = 0.5 * (i as f32 * 0.05).sin();
        }
        let (samples, segments) = energy_vad(&pcm);
        assert!(!samples.is_empty());
        assert!(!segments.is_empty(), "tone burst should register as speech");
    }
}
