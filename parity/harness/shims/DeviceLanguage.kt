package com.nuvio.app.features.player

// PARITY SHIM (not app code): actual for the `internal expect object
// DeviceLanguagePreferences` in PlayerLanguagePreferences.kt (line 595).
// Real actuals read platform locale lists (androidMain/iosMain); the
// copied resolvePreferred*LanguageTargets functions default to it but
// are not exercised by any fixture (no Rust port yet), so an empty
// list is a faithful stand-in for "no device languages".
internal actual object DeviceLanguagePreferences {
    actual fun preferredLanguageCodes(): List<String> = emptyList()
}
