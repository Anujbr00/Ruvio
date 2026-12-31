package com.nuvio.app.core.build

// PROBE SHIM (not app code): the real AppFeaturePolicy is an `expect object`
// with platform actuals. Only `p2pEnabled` is referenced by the copied
// StreamModels.kt, inside isSelectableForPlayback(), which neither parser
// ever calls. It cannot affect any parsed value.
// Returns: false.
object AppFeaturePolicy {
    val p2pEnabled: Boolean = false
}
