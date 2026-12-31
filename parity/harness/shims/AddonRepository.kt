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
