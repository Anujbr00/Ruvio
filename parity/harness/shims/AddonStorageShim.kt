package com.nuvio.app.features.addons

// PARITY SHIM (not app code): compile-only stand-in for the
// AddonStorage expect object (AddonPlatform.kt) methods that
// AddonSync.kt's pending-edit persistence references. The
// harness never executes AddonSync load/save.

object AddonStorage {
    fun loadPendingEdits(profileId: Int): String? = null

    fun savePendingEdits(profileId: Int, payload: String?) {}
}
