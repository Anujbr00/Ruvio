package com.nuvio.app.core.i18n

// PARITY SHIM (not app code): label functions used by the staged
// SeriesContinuity.kt / WatchProgressModels.kt. Real implementations
// resolve localized strings (LocalizedUiText.kt); labels are
// explicitly out of parity scope (Phase 3 Q5-A: Ruvio returns an
// action kind, never a label). These stubs return the same English
// fallback prefixes the real `resourceString` fallbacks produce
// ("Play", "Resume", "Next Up", "Watch again"), which lets the
// harness derive the action *kind* from the executed Kotlin result
// without comparing label text. Episode code/title helpers return
// null (only used by unstaged display code paths).

fun localizedEpisodeTitle(episodeTitle: String?, episodeNumber: Int? = null): String? = null

fun localizedSeasonEpisodeCode(seasonNumber: Int?, episodeNumber: Int?): String? =
    when {
        seasonNumber != null && episodeNumber != null -> "S$seasonNumber E$episodeNumber"
        episodeNumber != null -> "E$episodeNumber"
        else -> null
    }

fun localizedPlayLabel(seasonNumber: Int?, episodeNumber: Int?): String {
    val episodeCode = localizedSeasonEpisodeCode(seasonNumber, episodeNumber)
    return if (episodeCode != null) "Play $episodeCode" else "Play"
}

fun localizedResumeLabel(seasonNumber: Int?, episodeNumber: Int?): String {
    val episodeCode = localizedSeasonEpisodeCode(seasonNumber, episodeNumber)
    return if (episodeCode != null) "Resume $episodeCode" else "Resume"
}

fun localizedUpNextLabel(seasonNumber: Int?, episodeNumber: Int?): String =
    if (seasonNumber != null && episodeNumber != null) {
        "Next Up • S$seasonNumber E$episodeNumber"
    } else {
        "Next Up"
    }

fun localizedWatchAgainLabel(seasonNumber: Int?, episodeNumber: Int?): String {
    val episodeCode = localizedSeasonEpisodeCode(seasonNumber, episodeNumber)
    return if (episodeCode != null) "Watch again $episodeCode" else "Watch again"
}
