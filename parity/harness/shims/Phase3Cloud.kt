package com.nuvio.app.features.cloud

// PARITY SHIM (not app code): verbatim copies of the three symbols
// WatchProgressModels.kt references from features/cloud/CloudLibraryModels.kt
// (const at :54, poster consts at :55-56, functions at :66-75). The
// data-URL artwork const is intentionally omitted (unused by staged
// files).

const val CloudLibraryContentType = "cloud"
const val TorboxCloudLibraryPosterUrl = "https://torbox.app/assets/logo-bb7a9579.svg"
const val PremiumizeCloudLibraryPosterUrl = "https://www.premiumize.me/icon_normal.svg"

fun cloudLibraryProviderPosterUrl(providerIdOrContentId: String?): String? =
    when (cloudLibraryProviderId(providerIdOrContentId)) {
        "torbox" -> TorboxCloudLibraryPosterUrl
        "premiumize" -> PremiumizeCloudLibraryPosterUrl
        else -> null
    }

fun cloudLibraryProviderId(providerIdOrContentId: String?): String =
    providerIdOrContentId.orEmpty()
        .trim()
        .removePrefix("$CloudLibraryContentType:")
        .substringBefore(':')
        .lowercase()
