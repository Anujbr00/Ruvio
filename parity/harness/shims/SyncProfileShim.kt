package com.nuvio.app.features.profiles

// PARITY SHIM (not app code): compile-only stand-in for the
// ProfileRepository.activeProfileId read in AddonSync.kt
// (push revalidation; never executed by the harness).

object ProfileRepository {
    val activeProfileId: Int
        get() = 1
}
