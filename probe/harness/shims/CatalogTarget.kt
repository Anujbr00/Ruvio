package com.nuvio.app.features.catalog

// PROBE SHIM (not app code): minimal stand-in for the real
// features/catalog/CatalogTarget.kt (which pulls in LibrarySortOption
// and other UI types outside the parser closure). HomeModels.kt only
// mentions CatalogTarget as the type of HomeCatalogSection.target;
// neither MetaDetailsParser nor HomeCatalogParser constructs or reads a
// CatalogTarget, so this shape cannot affect any parsed value.
sealed interface CatalogTarget {
    val contentType: String
    val supportsPagination: Boolean
}

enum class CatalogTargetKind {
    ADDON,
    LIBRARY,
    COLLECTION_SOURCE,
}
