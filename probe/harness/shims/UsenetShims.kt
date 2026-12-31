package com.nuvio.app.features.usenet

// PROBE SHIMS (not app code):
// - BUILT_IN_USENET_GROUP_ID: value copied verbatim from UsenetStreams.kt:10.
//   Used only by List<AddonStreamGroup>.chipGroups(); never by the parsers.
// - UsenetRepository.isSupported: read only by
//   StreamItem.isSelectableForPlayback(), which neither parser calls.
// Neither can affect any parsed value.
// Returns: "builtin:usenet"; isSupported = false.
const val BUILT_IN_USENET_GROUP_ID = "builtin:usenet"

object UsenetRepository {
    val isSupported: Boolean = false
}
