package com.nuvio.app.features.tracking

import com.nuvio.app.features.trakt.MoreLikeThisSourcePreference
import kotlinx.coroutines.flow.MutableStateFlow

// PARITY SHIM (not app code): applyEnrichment reads
// TrackingSettingsRepository.uiState.value.moreLikeThisSource after
// ensureLoaded(). The harness installs the fixture's preference.

data class TrackingSettingsUiState(
    val moreLikeThisSource: MoreLikeThisSourcePreference = MoreLikeThisSourcePreference.TRAKT,
)

object TrackingSettingsRepository {
    val uiState = MutableStateFlow(TrackingSettingsUiState())

    fun ensureLoaded() {}
}
