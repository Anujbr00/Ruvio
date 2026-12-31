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

object StringRes

object Res {
    val string: StringRes = StringRes
}

// Like the real generated code: top-level extension properties on
// Res.string (this is what makes the parser/models imports resolve).
val StringRes.generic_addon: StringResource get() = StringResource(1)
val StringRes.addons_manifest_missing_field: StringResource get() = StringResource(2)
// Meta-details parser fallback labels. Ids 3/4 map to the real
// values/strings.xml texts in GetString.kt ("Trailer" / "Embedded")
// because they surface as parsed field values, not just in messages.
val StringRes.generic_trailer: StringResource get() = StringResource(3)
val StringRes.source_embedded: StringResource get() = StringResource(4)
// RuntimeFormat.kt display helpers (never called by the parsers; the
// properties only need to exist for the copied file to compile).
val StringRes.details_runtime_hours_minutes: StringResource get() = StringResource(5)
val StringRes.details_runtime_hours_only: StringResource get() = StringResource(6)
val StringRes.details_runtime_minutes_only: StringResource get() = StringResource(7)
