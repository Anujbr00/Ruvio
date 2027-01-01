package com.nuvio.app.core.time

// PARITY SHIM (not app code): harness-controlled fake clock read by the
// Phase3PlatformActual EpisodeReleaseDatePlatform actual and set per
// fixture by ParityMain. Lives in common sources (srcA) because common
// code (ParityMain, Phase3AirDate) references it; platform sources may
// read common declarations, not the other way round.

internal object ParityFakeClock {
    var nowEpochMs: Long = 0L
}
