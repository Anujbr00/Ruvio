package com.nuvio.app.features.addons

import kotlinx.coroutines.flow.MutableStateFlow

// PARITY SHIM (not app code): stand-in for features/addons/
// AddonRepository.kt (the real file owns persistence, refresh jobs and
// Compose state holders). AddonSubtitleLoader.kt touches exactly one
// thing: `AddonRepository.uiState.value.addons`. The harness swaps in
// fixture addon lists through this flow.
object AddonRepository {
    val uiState = MutableStateFlow(AddonsUiState())
}

// Verbatim copy of ensureManifestSuffix from the real
// features/addons/AddonRepository.kt:425-430 (AddonRow.
// manifestUrl and applyEdits depend on it; the real file
// cannot be staged in the harness). Keep in sync by eye if
// the original changes.
internal fun ensureManifestSuffix(url: String): String {
    val path = url.substringBefore("?").trimEnd('/')
    val query = url.substringAfter("?", "")
    val withSuffix = if (path.endsWith("/manifest.json")) path else "$path/manifest.json"
    return if (query.isEmpty()) withSuffix else "$withSuffix?$query"
}
