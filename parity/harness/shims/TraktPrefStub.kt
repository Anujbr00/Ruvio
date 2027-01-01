package com.nuvio.app.features.trakt

// PARITY SHIM (not app code): verbatim enum shape from
// TraktSettingsRepository.kt (the real file pulls storage/auth
// dependencies the harness does not stage). Only the TMDB
// comparison in applyEnrichment consumes this.

enum class MoreLikeThisSourcePreference {
    TRAKT,
    TMDB,
    SIMKL,
}
