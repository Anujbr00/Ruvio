package com.nuvio.app.features.watchprogress

import com.nuvio.app.core.time.ParityFakeClock
import com.nuvio.app.core.time.parseEpisodeReleaseEpochMs

// PARITY SHIM (not app code): verbatim copies from
// features/watchprogress/AirDateUtils.kt:78-117 (parseReleaseDateToEpochMs,
// ReleaseAlertState, calculateReleaseAlertState) — the parts of that file
// WatchProgressModels.kt references. The rest of AirDateUtils.kt needs
// Compose/resources and is not staged. WatchProgressClock is an expect
// object in the app (WatchProgressClock.kt); here it reads the harness
// fake clock so generated output stays deterministic.

internal object WatchProgressClock {
    fun nowEpochMs(): Long = ParityFakeClock.nowEpochMs
}

fun parseReleaseDateToEpochMs(raw: String?): Long? {
    return parseEpisodeReleaseEpochMs(raw)
}

class ReleaseAlertState(
    val isReleaseAlert: Boolean,
    val isNewSeasonRelease: Boolean,
)

fun calculateReleaseAlertState(
    seedLastUpdatedEpochMs: Long,
    seedSeasonNumber: Int?,
    nextSeasonNumber: Int?,
    releasedIso: String?,
    releaseEpochMs: Long? = parseReleaseDateToEpochMs(releasedIso),
    nowEpochMs: Long = WatchProgressClock.nowEpochMs(),
): ReleaseAlertState {
    val releaseEpoch = releaseEpochMs
    val nowMs = nowEpochMs

    if (releaseEpoch == null) {
        return ReleaseAlertState(false, false)
    }

    val hasAired = nowMs >= releaseEpoch
    val sixtyDaysMs = 60L * 24 * 60 * 60 * 1000
    val isReleaseAlert = hasAired &&
        releaseEpoch > seedLastUpdatedEpochMs &&
        (nowMs - releaseEpoch) < sixtyDaysMs

    val isNewSeasonRelease = isReleaseAlert &&
        seedSeasonNumber != null &&
        nextSeasonNumber != null &&
        nextSeasonNumber != seedSeasonNumber

    return ReleaseAlertState(
        isReleaseAlert = isReleaseAlert,
        isNewSeasonRelease = isNewSeasonRelease
    )
}
