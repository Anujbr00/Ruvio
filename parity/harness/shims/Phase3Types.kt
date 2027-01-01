package com.nuvio.app.features.tracking

// PARITY SHIM (not app code): verbatim copies of the small type
// declarations the Phase 3 rule files reference, so the rule files
// themselves can be staged byte-for-byte without dragging in the
// whole tracking/cloud packages (repositories, HTTP, flows).
// Sources:
// - TrackingProviderId: features/tracking/TrackingProvider.kt:16-31
// - TrackingListStatus: features/tracking/TrackingWrites.kt:14-24
// - TrackingAttributedItem: features/tracking/TrackingAttribution.kt:3-9

enum class TrackingProviderId(
    val storageId: String,
    val displayName: String,
) {
    TRAKT("trakt", "Trakt"),
    SIMKL("simkl", "Simkl"),
    MDBLIST("mdblist", "MDBList");

    companion object {
        fun fromStorage(value: String?): TrackingProviderId? =
            entries.firstOrNull { provider ->
                provider.storageId.equals(value?.trim(), ignoreCase = true) ||
                    provider.name.equals(value?.trim(), ignoreCase = true)
            }
    }
}

enum class TrackingListStatus(val wireValue: String) {
    WATCHING("watching"),
    PLAN_TO_WATCH("plantowatch"),
    ON_HOLD("hold"),
    COMPLETED("completed"),
    DROPPED("dropped");

    companion object {
        internal fun fromWireValue(value: String?): TrackingListStatus? =
            entries.firstOrNull { status -> status.wireValue.equals(value, ignoreCase = true) }
    }
}

interface TrackingAttributedItem {
    val trackingContentId: String
    val trackingProviderId: String?
    val trackingProviderItemId: String?
    val trackingSourceUrl: String?
}
