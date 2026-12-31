package org.jetbrains.compose.resources

import nuvio.composeapp.generated.resources.StringResource

// PROBE SHIM (not app code): see ComposeResources.kt. Deterministic text;
// normally only surfaces inside exception messages for error cases.
// Returns: "probe-shim-string#<id>(<arg1>,<arg2>,...)", except ids 3/4
// (generic_trailer / source_embedded) which resolve to the real
// values/strings.xml texts because MetaDetailsParser embeds them in
// parsed values (trailer name/type, embedded-stream addonName) and the
// Rust port uses the same real strings.
suspend fun getString(resource: StringResource, vararg args: Any): String = when (resource.id) {
    3 -> "Trailer"
    4 -> "Embedded"
    // Parity extension (ids 1000+ from LangResources.kt/LangTexts.kt):
    // real English strings.xml texts. Probe parsers never request these
    // ids, so probe expected output is unchanged.
    else -> LANG_TEXTS[resource.id]?.let { formatProbeArgs(it, args) }
        ?: "probe-shim-string#" + resource.id +
            args.joinToString(prefix = "(", postfix = ")") { it.toString() }
}
