package io.github.jan.supabase.postgrest.query

// PARITY SHIM (not app code): compile-only stand-ins for the
// supabase-kt query enums AddonSync.kt references. See
// SyncPostgrestShim.kt.

enum class Order {
    ASCENDING,
    DESCENDING,
}

enum class Count {
    EXACT,
    ESTIMATED,
    PLANNED,
    NONE,
}
