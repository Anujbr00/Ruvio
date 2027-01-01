package com.nuvio.app.core.sync

import kotlinx.serialization.json.JsonObjectBuilder
import kotlinx.serialization.json.put

// PARITY SHIM (not app code): stand-in for
// SyncClientIdentity.putSyncOriginClientId (core/sync/
// SyncClientIdentity.kt:43-45, param "p_origin_client_id").
// The harness sets ParitySyncOrigin.clientId from the fixture
// input so push-param output carries a deterministic origin.

object ParitySyncOrigin {
    var clientId: String = "parity-origin"
}

fun JsonObjectBuilder.putSyncOriginClientId() {
    put("p_origin_client_id", ParitySyncOrigin.clientId)
}
