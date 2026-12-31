package com.nuvio.app.features.player

// PARITY SHIM (not app code): field-identical stand-ins for the two
// data classes in features/player/SubtitleAudioModels.kt (AddonSubtitle
// lines 46-56, SubtitleSyncCue lines 142-146). The real file imports
// Compose Color/stringResource and isIos, which would drag the whole
// Compose runtime into the harness closure. These are pure data
// carriers: PlayerSubtitleCueParser and AddonSubtitleLoader construct
// them, and no copied source reads anything beyond the fields below
// (same justification as probe's CatalogTarget shim). Values flowing
// into the fields come only from the verbatim parser code.
data class AddonSubtitle(
    val id: String,
    val url: String,
    val language: String,
    val display: String,
    val addonName: String? = null,
    val isSelected: Boolean = false,
    val label: String? = null,
    val title: String? = null,
)

data class SubtitleSyncCue(
    val startTimeMs: Long,
    val endTimeMs: Long = startTimeMs + 5_000L,
    val text: String,
)
