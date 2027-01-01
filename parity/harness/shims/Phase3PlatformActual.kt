package com.nuvio.app.core.time

import java.time.Instant
import java.time.LocalDateTime
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter

// PARITY SHIM (not app code): actual for the `internal expect object
// EpisodeReleaseDatePlatform` in core/time/EpisodeReleaseDatePlatform.kt.
// The harness runs in UTC: local date/time conversions use ZoneOffset.UTC
// explicitly, and `nowEpochMs` returns the harness-controlled fake clock
// (set per-fixture from the fixture input), never the wall clock, so
// generated expected output is deterministic.
internal actual object EpisodeReleaseDatePlatform {
    actual fun nowEpochMs(): Long = ParityFakeClock.nowEpochMs

    actual fun localIsoDateAtEpochMs(epochMs: Long): String? =
        Instant.ofEpochMilli(epochMs).atOffset(ZoneOffset.UTC).toLocalDate().toString()

    actual fun localDateTimeToEpochMs(normalizedIsoDateTime: String): Long? =
        runCatching {
            LocalDateTime.parse(normalizedIsoDateTime, DATETIME_FORMATTER)
                .toInstant(ZoneOffset.UTC)
                .toEpochMilli()
        }.getOrNull()

    private val DATETIME_FORMATTER: DateTimeFormatter =
        DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm:ss.SSS")
}

internal object ParityFakeClock {
    var nowEpochMs: Long = 0L
}
