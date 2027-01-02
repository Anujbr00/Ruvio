//! Playback synchronization math (PartySync.kt port, verbatim constants).

use ruvio_models::*;
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq)]
pub enum PartyCorrection {
    InSync,
    Seek(i64),
    Nudge(f64),
}

#[derive(Debug, Clone, PartialEq)]
pub enum OwnSeek {
    Behind(i64),
    CatchUp,
    Blocked,
}

pub struct PartySync;

impl PartySync {
    pub const NUDGE_START_MS: i64 = 250;
    pub const NUDGE_STOP_MS: i64 = 80;
    pub const SEEK_THRESHOLD_MS: i64 = 1_500;
    pub const PAUSED_TOLERANCE_MS: i64 = 500;
    pub const NUDGE_FACTOR: f64 = 0.05;
    pub const SEEK_NOTICE_MS: i64 = 2_000;
    pub const REJOIN_GAP_MS: i64 = 2_000;
    pub const BEHIND_STEP_MS: i64 = 5_000;

    pub fn expected_position_ms(playback: &PartyPlayback, now_ms: i64, duration_ms: i64) -> i64 {
        let position = if playback.paused {
            playback.position_ms
        } else {
            let elapsed = (now_ms - playback.at).max(0);
            playback.position_ms + (elapsed as f64 * playback.rate) as i64
        };
        let clamped = position.max(0);
        if duration_ms > 0 {
            clamped.min(duration_ms)
        } else {
            clamped
        }
    }

    pub fn is_newer(candidate: &PartyPlayback, current: Option<&PartyPlayback>) -> bool {
        match current {
            None => true,
            Some(current) => {
                if candidate.seq != current.seq {
                    candidate.seq > current.seq
                } else {
                    candidate.member_id.as_deref().unwrap_or("") > current.member_id.as_deref().unwrap_or("")
                }
            }
        }
    }

    pub fn correction(local_position_ms: i64, expected_position_ms: i64, playback: &PartyPlayback, nudging: bool) -> PartyCorrection {
        let drift = local_position_ms - expected_position_ms;
        let distance = drift.abs();
        if playback.paused {
            return if distance > Self::PAUSED_TOLERANCE_MS {
                PartyCorrection::Seek(expected_position_ms)
            } else {
                PartyCorrection::InSync
            };
        }
        let threshold = if nudging { Self::NUDGE_STOP_MS } else { Self::NUDGE_START_MS };
        if distance > Self::SEEK_THRESHOLD_MS {
            PartyCorrection::Seek(expected_position_ms)
        } else if distance > threshold {
            let factor = if drift > 0 { 1.0 - Self::NUDGE_FACTOR } else { 1.0 + Self::NUDGE_FACTOR };
            PartyCorrection::Nudge(playback.rate * factor)
        } else {
            PartyCorrection::InSync
        }
    }

    /// Who drives sync: the host while online, else the first online member.
    pub fn coordinator_id(party: &ActiveParty) -> Option<String> {
        let mut online: BTreeSet<String> = party.presence.keys().cloned().collect();
        online.insert(party.member_id.clone());
        if let Some(host) = &party.host_member_id {
            if online.contains(host) {
                return Some(host.clone());
            }
            if party.host_only {
                return Some(host.clone());
            }
        }
        party
            .members
            .iter()
            .find(|m| online.contains(&m.id))
            .map(|m| m.id.clone())
            .or_else(|| Some(party.member_id.clone()))
    }

    pub fn action_of(previous: Option<&PartyPlayback>, next: &PartyPlayback) -> Option<PartyAction> {
        let previous = previous?;
        if previous.waiting || next.waiting {
            return None;
        }
        if previous.media_key != next.media_key {
            return None;
        }
        if previous.paused != next.paused {
            return Some(if next.paused { PartyAction::Paused } else { PartyAction::Resumed });
        }
        if (previous.rate - next.rate).abs() > 0.01 {
            return Some(PartyAction::Speed);
        }
        if (next.position_ms - Self::expected_position_ms(previous, next.at, 0)).abs() > Self::SEEK_NOTICE_MS {
            return Some(PartyAction::Seeked);
        }
        None
    }

    pub fn own_seek(target_ms: i64, party_position_ms: i64, behind: bool) -> OwnSeek {
        if target_ms < party_position_ms - Self::REJOIN_GAP_MS {
            OwnSeek::Behind(target_ms)
        } else if behind {
            OwnSeek::CatchUp
        } else {
            OwnSeek::Blocked
        }
    }

    pub fn should_rejoin(gap_ms: i64, playing: bool) -> bool {
        playing && gap_ms <= Self::REJOIN_GAP_MS
    }

    /// Reported "behind by" is rounded up to whole 5s steps (min 5s).
    pub fn reported_gap_ms(gap_ms: i64) -> i64 {
        let rounded = ((gap_ms.max(0) + Self::BEHIND_STEP_MS / 2) / Self::BEHIND_STEP_MS) * Self::BEHIND_STEP_MS;
        rounded.max(Self::BEHIND_STEP_MS)
    }

    pub fn waiting_member_ids(party: &ActiveParty, ignored: &BTreeSet<String>) -> Vec<String> {
        let key = party.media.key();
        party
            .presence
            .values()
            .filter(|p| p.media_key.as_deref() == Some(key.as_str()))
            .filter(|p| matches!(p.status, PartyMemberStatus::Loading | PartyMemberStatus::Buffering))
            .map(|p| p.member_id.clone())
            .filter(|id| !ignored.contains(id))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playback(seq: i64, paused: bool, position_ms: i64, rate: f64, at: i64) -> PartyPlayback {
        PartyPlayback { seq, member_id: Some("m1".into()), paused, position_ms, rate, at, media_key: None, waiting: false }
    }

    #[test]
    fn expected_position_advances_with_rate() {
        let p = playback(1, false, 10_000, 2.0, 1_000);
        assert_eq!(PartySync::expected_position_ms(&p, 2_000, 0), 12_000);
        let paused = playback(1, true, 10_000, 2.0, 1_000);
        assert_eq!(PartySync::expected_position_ms(&paused, 9_999, 0), 10_000);
    }

    #[test]
    fn correction_thresholds() {
        let p = playback(1, false, 0, 1.0, 0);
        assert_eq!(PartySync::correction(100, 0, &p, false), PartyCorrection::InSync);
        assert!(matches!(PartySync::correction(400, 0, &p, false), PartyCorrection::Nudge(_)));
        assert_eq!(PartySync::correction(2_000, 0, &p, false), PartyCorrection::Seek(0));
        let paused = playback(1, true, 0, 1.0, 0);
        assert_eq!(PartySync::correction(400, 0, &paused, false), PartyCorrection::InSync);
        assert_eq!(PartySync::correction(600, 0, &paused, false), PartyCorrection::Seek(0));
    }

    #[test]
    fn reported_gap_rounds_to_steps() {
        assert_eq!(PartySync::reported_gap_ms(0), 5_000);
        assert_eq!(PartySync::reported_gap_ms(7_400), 5_000);
        assert_eq!(PartySync::reported_gap_ms(7_600), 10_000);
    }
}
