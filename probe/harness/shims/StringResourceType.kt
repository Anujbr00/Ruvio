package org.jetbrains.compose.resources

// PROBE/PARITY SHIM (not app code): in real Compose, StringResource
// lives in org.jetbrains.compose.resources (PlayerLanguagePreferences
// imports it from there); the probe stand-in type was defined in the
// generated-resources package. This alias makes both paths name the
// same shim class.
typealias StringResource = nuvio.composeapp.generated.resources.StringResource
