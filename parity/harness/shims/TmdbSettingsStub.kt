package com.nuvio.app.features.tmdb

// PARITY SHIM (not app code): TmdbSettingsRepository is storage-
// backed in the app; the harness installs the fixture's settings
// snapshot + effective API key before each tmdb case. The real
// repository's effectiveApiKey() is snapshot().apiKey falling back
// to the bundled TmdbConfig.API_KEY; fixtures control the stubbed
// value directly (sentinel "parity-test-key", or blank).

object TmdbSettingsRepository {
    @Volatile
    var stubSnapshot: TmdbSettings = TmdbSettings()

    @Volatile
    var stubApiKey: String = ""

    fun snapshot(): TmdbSettings = stubSnapshot

    fun effectiveApiKey(): String = stubApiKey
}
