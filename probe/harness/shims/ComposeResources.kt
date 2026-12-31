package nuvio.composeapp.generated.resources

// PROBE SHIMS (not app code): stand-ins for Compose-generated resources.
// Res.string.* is passed only to getString():
// - AddonManifestParser.requiredString(): builds the
//   IllegalArgumentException message for a missing/blank required field.
// - ManagedAddon.displayTitle: fallback label (harness never reads it).
// No parsed field value can be affected. The resulting message text is
// part of the generated expected output for error cases and is recorded
// verbatim by the harness.
class StringResource(val id: Int)

object StringRes {
    val generic_addon: StringResource = StringResource(1)
    val addons_manifest_missing_field: StringResource = StringResource(2)
}

object Res {
    val string: StringRes = StringRes
}
