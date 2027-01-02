//! Speech-timeline correlation (AudioActivityTimeline / autosync math).
//!
//! Kotlin downsamples speech activity into fixed buckets (200ms) and scans
//! candidate offsets in ±30s (configurable) at bucket resolution, scoring by
//! overlap (true-positive speech alignment). This port follows the same
//! approach with an f32 bucket grid.

use ruvio_subtitles::format::SubtitleCue;

pub const DEFAULT_BUCKET_MS: i64 = 200;
pub const DEFAULT_MAX_SHIFT_MS: i64 = 30_000;

#[derive(Debug, Clone, PartialEq)]
pub struct SpeechTimeline {
    pub bucket_ms: i64,
    pub buckets: Vec<bool>,
}

impl SpeechTimeline {
    pub fn empty(duration_ms: i64) -> Self {
        Self::with_bucket(duration_ms, DEFAULT_BUCKET_MS)
    }

    pub fn with_bucket(duration_ms: i64, bucket_ms: i64) -> Self {
        let count = ((duration_ms.max(0) + bucket_ms - 1) / bucket_ms).max(0) as usize;
        Self { bucket_ms, buckets: vec![false; count] }
    }

    pub fn duration_ms(&self) -> i64 {
        self.buckets.len() as i64 * self.bucket_ms
    }

    pub fn mark_range(&mut self, start_ms: i64, end_ms: i64, active: bool) {
        let start = (start_ms.div_euclid(self.bucket_ms)).max(0) as usize;
        let end = (end_ms.div_euclid(self.bucket_ms)).max(0) as usize;
        for bucket in self.buckets.iter_mut().skip(start).take(end.saturating_sub(start) + 1) {
            *bucket = active;
        }
    }

    pub fn from_probabilities(probs: &[(i64, f32)], duration_ms: i64, threshold: f32) -> Self {
        let mut timeline = Self::empty(duration_ms);
        for &(at_ms, prob) in probs {
            if prob >= threshold {
                let idx = (at_ms.div_euclid(timeline.bucket_ms)).max(0) as usize;
                if idx < timeline.buckets.len() {
                    timeline.buckets[idx] = true;
                }
            }
        }
        timeline
    }

    pub fn from_cues(cues: &[SubtitleCue], duration_ms: i64) -> Self {
        let mut timeline = Self::empty(duration_ms);
        for cue in cues {
            timeline.mark_range(cue.start_ms, cue.end_ms, true);
        }
        timeline
    }

    pub fn active_ratio(&self) -> f64 {
        if self.buckets.is_empty() {
            return 0.0;
        }
        self.buckets.iter().filter(|b| **b).count() as f64 / self.buckets.len() as f64
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AutoSyncResult {
    /// Shift to apply to subtitle cues (positive = delay subtitles).
    pub offset_ms: i64,
    /// 0..1 confidence (best score relative to perfect overlap).
    pub confidence: f64,
    pub score: f64,
}

/// Find the offset minimizing misalignment between the subtitle timeline and
/// the audio speech timeline. Scoring: for shift s, aligned = cues shifted
/// by s; score = overlap(cues, audio) − penalty for cue buckets over silence.
///
// TODO(verify): Kotlin's exact scoring (features/audiosync/AudioSyncScorer)
// weights speech-overlap vs silence-overlap; this implementation mirrors
// the described trade-off.
pub fn compute_best_offset(cues: &SpeechTimeline, audio: &SpeechTimeline, duration_ms: i64) -> AutoSyncResult {
    let bucket_ms = cues.bucket_ms.max(1);
    let max_shift_buckets = (DEFAULT_MAX_SHIFT_MS / bucket_ms) as i64;
    let audio_offset = |i: i64| -> bool {
        if i < 0 || i as usize >= audio.buckets.len() {
            false
        } else {
            audio.buckets[i as usize]
        }
    };

    // Number of active cue buckets (normalizer for confidence).
    let cue_active: i64 = cues.buckets.iter().filter(|b| **b).count() as i64;
    if cue_active == 0 || duration_ms <= 0 {
        return AutoSyncResult { offset_ms: 0, confidence: 0.0, score: 0.0 };
    }

    let mut best_shift: i64 = 0;
    let mut best_score = f64::NEG_INFINITY;
    for shift in -max_shift_buckets..=max_shift_buckets {
        let mut overlap: i64 = 0;
        let mut false_positive: i64 = 0;
        for (i, active) in cues.buckets.iter().enumerate() {
            if !*active {
                continue;
            }
            if audio_offset(i as i64 + shift) {
                overlap += 1;
            } else {
                false_positive += 1;
            }
        }
        // F1-style: precision on cue buckets.
        let score = overlap as f64 - 0.5 * false_positive as f64;
        if score > best_score {
            best_score = score;
            best_shift = shift;
        }
    }
    let precision = if cue_active > 0 {
        // Recompute overlap at best shift.
        let mut overlap = 0i64;
        for (i, active) in cues.buckets.iter().enumerate() {
            if *active && audio_offset(i as i64 + best_shift) {
                overlap += 1;
            }
        }
        overlap as f64 / cue_active as f64
    } else {
        0.0
    };
    AutoSyncResult {
        offset_ms: best_shift * bucket_ms,
        confidence: precision.clamp(0.0, 1.0),
        score: best_score,
    }
}

/// Per-offset score curve (for UI scrub previews / debugging).
pub fn score_curve(cues: &SpeechTimeline, audio: &SpeechTimeline) -> Vec<(i64, f64)> {
    let bucket_ms = cues.bucket_ms.max(1);
    let max_shift = (DEFAULT_MAX_SHIFT_MS / bucket_ms) as i64;
    let mut out = Vec::new();
    for shift in -max_shift..=max_shift {
        let mut overlap = 0i64;
        let mut fp = 0i64;
        for (i, active) in cues.buckets.iter().enumerate() {
            if !*active {
                continue;
            }
            let j = i as i64 + shift;
            let hit = j >= 0 && (j as usize) < audio.buckets.len() && audio.buckets[j as usize];
            if hit {
                overlap += 1;
            } else {
                fp += 1;
            }
        }
        out.push((shift * bucket_ms, overlap as f64 - 0.5 * fp as f64));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruvio_subtitles::format::SubtitleCue;

    #[test]
    fn timeline_from_cues() {
        let cues = vec![SubtitleCue { start_ms: 1000, end_ms: 3000, text: "x".into(), style: None }];
        let tl = SpeechTimeline::from_cues(&cues, 10_000);
        assert!(tl.buckets[5]); // 1000ms bucket idx 5 (200ms each)
        assert!(!tl.buckets[0]);
    }

    #[test]
    fn zero_offset_when_aligned() {
        let cues = vec![SubtitleCue { start_ms: 2000, end_ms: 4000, text: "x".into(), style: None }];
        let cue_tl = SpeechTimeline::from_cues(&cues, 20_000);
        let audio_tl = SpeechTimeline::from_cues(&cues, 20_000);
        let result = compute_best_offset(&cue_tl, &audio_tl, 20_000);
        assert_eq!(result.offset_ms, 0);
        assert_eq!(result.confidence, 1.0);
    }
}
