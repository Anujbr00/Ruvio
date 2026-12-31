package com.nuvio.app.features.player

import com.nuvio.app.features.streams.StreamItem

// PARITY SHIM (not app code): body copied VERBATIM from
// features/player/PlayerScreenRuntimeSourceActions.kt lines 211-213.
// The real file (750 lines) is the Compose player runtime and cannot
// enter the harness closure; AddonSubtitleLoader.kt's
// SubtitleRequestExtras.from(hints, sourceUrl) calls this function.
// Drift guard: the real file's SHA-256 is recorded in
// parity/SOURCES.sha256, so any change to it fails parity verify until
// this copy is re-checked.
internal fun streamPlaybackFilename(stream: StreamItem, url: String): String? =
    stream.behaviorHints.filename?.takeIf { it.isNotBlank() }
        ?: sourceFilenameFromUrl(url)

internal fun sourceFilenameFromUrl(url: String?): String? =
    url?.substringBefore('?')?.substringAfterLast('/')
        ?.takeIf { it.isNotBlank() && it.contains('.') }
