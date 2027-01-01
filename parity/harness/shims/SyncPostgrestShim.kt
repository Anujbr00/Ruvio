package io.github.jan.supabase.postgrest

import io.github.jan.supabase.SupabaseClient
import io.github.jan.supabase.postgrest.query.Count
import io.github.jan.supabase.postgrest.query.Order
import kotlinx.serialization.json.JsonObject

// PARITY SHIM (not app code): compile-only stand-ins for the
// supabase-kt PostgREST DSL surface AddonSync.kt references
// (from/select{filter,order,count}/decodeList/countOrNull/rpc).
// The harness never executes pull/push; these exist so the
// verbatim AddonSync.kt compiles and its pure parts (AddonRow,
// AddonEdit, applyEdits, JSON config) can run.

class PostgrestFilterBuilder {
    fun eq(column: String, value: Any?) {}
}

class PostgrestSelectBuilder {
    fun filter(block: PostgrestFilterBuilder.() -> Unit) {}

    fun order(column: String, order: Order) {}

    fun count(count: Count) {}
}

class PostgrestResult {
    inline fun <reified T> decodeList(): List<T> = emptyList()

    fun countOrNull(): Long? = null
}

class PostgrestQueryBuilder {
    suspend fun select(block: suspend PostgrestSelectBuilder.() -> Unit): PostgrestResult =
        PostgrestResult()
}

class Postgrest {
    fun from(table: String): PostgrestQueryBuilder = PostgrestQueryBuilder()
}

val SupabaseClient.postgrest: Postgrest
    get() = Postgrest()

suspend fun SupabaseClient.rpc(function: String, params: JsonObject): PostgrestResult =
    PostgrestResult()
