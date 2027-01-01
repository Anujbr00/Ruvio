package com.nuvio.app.core.network

import kotlinx.coroutines.flow.MutableStateFlow

// PARITY SHIM (not app code): compile-only stand-ins for the
// network surface AddonSync.kt touches (ServerConfiguration
// .backendUrl via ServerConfigurationRepository.active, and
// SupabaseProvider.client). The harness executes only the
// pure parts of AddonSync.kt (row/edit serialization and
// applyEdits); no RPC is ever performed through these shims.

data class ServerConfiguration(
    val backendUrl: String = "https://parity.invalid",
)

object ServerConfigurationRepository {
    val active = MutableStateFlow(ServerConfiguration())
}

object SupabaseProvider {
    val client = io.github.jan.supabase.SupabaseClient()
}
