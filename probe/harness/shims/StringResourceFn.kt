package org.jetbrains.compose.resources

import nuvio.composeapp.generated.resources.StringResource

// PROBE/PARITY SHIM (not app code): stand-in for the @Composable
// stringResource(). Copied sources (PlayerLanguagePreferences.kt) call
// it only from the @Composable languageLabelForCode, which the parity
// harness never executes (it uses the suspend getLanguageLabelForCode);
// the function merely needs to exist with real-resource texts so the
// copied file compiles. Resolution mirrors GetString.kt exactly
// (ids 3/4 special, then LANG_TEXTS, then the synthetic fallback).
fun stringResource(resource: StringResource, vararg args: Any): String = when (resource.id) {
    3 -> "Trailer"
    4 -> "Embedded"
    else -> LANG_TEXTS[resource.id]?.let { formatProbeArgs(it, args) }
        ?: "probe-shim-string#" + resource.id +
            args.joinToString(prefix = "(", postfix = ")") { it.toString() }
}
