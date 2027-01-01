package com.nuvio.app.features.library

// PARITY SHIM (not app code): verbatim copies of small declarations the
// staged rule files reference from unstaged library files:
// - LOCAL_LIBRARY_ALL_KEY (LibraryStatusTabs.kt:14)
// - LibrarySeriesTypes (LibraryStatusTabs.kt:17)
// - libraryItemKey (LibraryLocalState.kt:455-456)
// The rest of those files (Compose tabs / repository) is not staged.

internal const val LOCAL_LIBRARY_ALL_KEY = "local:all"

internal val LibrarySeriesTypes = setOf("series", "tv", "show", "tvshow", "anime")

internal fun libraryItemKey(id: String, type: String): String =
    "${type.trim().lowercase()}:${id.trim()}"

// PARITY SHIM: stand-in for the `internal expect object
// LibraryDisplaySettingsStorage` (LibraryDisplaySettingsStorage.kt),
// used only by the unstaged Flow repository in LibraryDisplaySettings.kt.
// In-memory payload; never exercised by fixtures.
internal object LibraryDisplaySettingsStorage {
    private var payload: String? = null

    fun loadPayload(): String? = payload

    fun savePayload(payload: String) {
        this.payload = payload
    }
}
