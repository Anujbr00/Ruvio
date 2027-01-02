//! Audio-based subtitle synchronization.
//!
//! Ports `features/audiosync/*` (6.9k lines): extract a speech-activity
//! timeline from the soundtrack with a **Silero VAD** model, extract the
//! same from subtitle cues, then find the offset maximizing correlation.
//!
//! ## Tool replacement
//! Kotlin uses **sherpa-onnx** (C++ ONNX runtime + its own wav/resample
//! utilities) via JNI AARs for Silero VAD and media decoding. The Rust port
//! uses:
//! - **`ort`** (official ONNX Runtime Rust bindings) for the Silero model —
//!   same pre-trained weights (`silero_vad.onnx`), no JNI, statically
//!   linkable; model file is supplied by the app bundle at packaging time.
//! - **`symphonia`**-style pure-Rust decoding is *not* sufficient for the
//!   AAC/AC3/E-AC3/DTS soundtracks Nuvio plays, so container/codec decoding
//!   for the audio path uses **FFmpeg (`ffmpeg-next`)** behind the `ffmpeg`
//!   feature — strictly broader than sherpa-onnx's decoder set.
//! Without either feature this crate still provides the full correlation/
//! alignment math over caller-supplied activity timelines.

pub mod align;
pub mod vad;

pub use align::{compute_best_offset, AutoSyncResult, SpeechTimeline};
pub use vad::{VadEngine, VadKind};

use anyhow::Result;
use ruvio_subtitles::format::{parse_any, SubtitleCue};

/// Full pipeline: subtitle cues → speech timeline, audio activity →
/// correlate → offset (ms) to shift subtitles by.
pub fn autosync_offset(cues: &[SubtitleCue], audio_activity: &SpeechTimeline, duration_ms: i64) -> AutoSyncResult {
    let cue_timeline = SpeechTimeline::from_cues(cues, duration_ms);
    compute_best_offset(&cue_timeline, audio_activity, duration_ms)
}

/// Parse cues from subtitle content and autosync against audio activity.
pub fn autosync_offset_from_content(
    content: &str,
    file_name: Option<&str>,
    audio_activity: &SpeechTimeline,
    duration_ms: i64,
) -> Result<AutoSyncResult> {
    let cues = parse_any(content, file_name)?;
    Ok(autosync_offset(&cues, audio_activity, duration_ms))
}

/// Shift every cue by `offset_ms` (positive = subtitles later).
pub fn shift_cues(cues: &mut [SubtitleCue], offset_ms: i64) {
    for cue in cues.iter_mut() {
        cue.start_ms = (cue.start_ms + offset_ms).max(0);
        cue.end_ms = (cue.end_ms + offset_ms).max(cue.start_ms + 1);
    }
}

/// Binary-search-free helper: apply offset and re-render in the same format.
pub fn resync_content(content: &str, file_name: Option<&str>, offset_ms: i64) -> Result<String> {
    let mut cues = parse_any(content, file_name)?;
    shift_cues(&mut cues, offset_ms);
    use ruvio_subtitles::format::{cues_to_ass, cues_to_srt, cues_to_vtt, detect_format, SubtitleFormat};
    Ok(match detect_format(content, file_name) {
        SubtitleFormat::Vtt => cues_to_vtt(&cues),
        SubtitleFormat::Ass | SubtitleFormat::Ssa => cues_to_ass(&cues, "Resynced"),
        _ => cues_to_srt(&cues),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_subtitles::format::SubtitleCue;

    #[test]
    fn finds_shifted_offset() {
        // Audio speech at 10-12s; cues at 12-14s (2s late) -> offset -2000 corrects.
        let cues = vec![SubtitleCue { start_ms: 12_000, end_ms: 14_000, text: "hi".into(), style: None }];
        let mut activity = SpeechTimeline::empty(60_000);
        activity.mark_range(10_000, 12_000, true);
        let result = autosync_offset(&cues, &activity, 60_000);
        assert_eq!(result.offset_ms, -2_000);
        assert!(result.confidence > 0.5);
    }
}
