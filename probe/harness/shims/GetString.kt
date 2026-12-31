package org.jetbrains.compose.resources

import nuvio.composeapp.generated.resources.StringResource

// PROBE SHIM (not app code): see ComposeResources.kt. Deterministic text;
// only ever surfaces inside exception messages for error cases.
// Returns: "probe-shim-string#<id>(<arg1>,<arg2>,...)".
suspend fun getString(resource: StringResource, vararg args: Any): String =
    "probe-shim-string#" + resource.id +
        args.joinToString(prefix = "(", postfix = ")") { it.toString() }
