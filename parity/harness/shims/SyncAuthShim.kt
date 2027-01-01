package com.nuvio.app.core.auth

import kotlinx.coroutines.flow.MutableStateFlow

// PARITY SHIM (not app code): compile-only stand-ins for the
// auth surface AddonSync.kt touches (AuthRepository.state,
// AuthState.Authenticated/userId/isAnonymous and the userId
// extension). The harness never drives auth flows; shapes
// mirror core/auth/AuthState.kt + AuthRepository.kt usage in
// AddonSync.kt (shouldPushAddonsToServer / currentAddonAccount).

sealed interface AuthState {
    data class Authenticated(
        val userId: String,
        val isAnonymous: Boolean = false,
    ) : AuthState

    data object Anonymous : AuthState
}

val AuthState.userId: String
    get() = (this as? AuthState.Authenticated)?.userId ?: ""

object AuthRepository {
    val state = MutableStateFlow<AuthState>(AuthState.Anonymous)
}
