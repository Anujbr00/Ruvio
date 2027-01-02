package com.nuvio.android

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeoutOrNull
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.ruvio_ffi.RuvioException
import uniffi.ruvio_ffi.RuvioHandle
import uniffi.ruvio_ffi.version

/**
 * Phase-5 step-3 on-device smoke test for the Rust FFI lib,
 * now on the UniFFI 0.33 generated Kotlin bindings (no
 * hand-written JNA, no callbacks).
 *
 * Exercises: typed error mapping on create, init over a
 * filesDir-backed config, sync invoke (ping, manifest parse,
 * kv round trip), typed dispatch errors, async invoke
 * completion, and a cancellation spike probe: a 6s smoke_delay
 * is cancelled via coroutine cancellation after 250ms; the
 * Rust-side completion marker in kv proves whether the Rust
 * work actually stopped (marker stays at the completed call's
 * value) or ran on to completion (marker becomes "6000").
 * This is test code only — the app itself does not call Rust.
 */
@RunWith(AndroidJUnit4::class)
class RuvioFfiSmokeTest {

    private fun kvGet(key: String): String =
        JSONObject().put("method", "kv_get")
            .put("params", JSONObject().put("key", key)).toString()

    @Test
    fun ffiSmoke() {
        assertTrue(version().startsWith("ruvio-ffi/"))

        // Error mapping on create: bad config JSON -> InvalidConfig.
        val bad = try {
            RuvioHandle("{not json")
            null
        } catch (e: RuvioException.InvalidConfig) {
            e
        }
        assertNotNull("bad config must throw InvalidConfig", bad)
        assertTrue(bad!!.v1.contains("invalid config JSON"))

        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val config = JSONObject()
            .put("data_dir", context.filesDir.absolutePath)
            .put("platform", "android")
            .toString()
        val handle = RuvioHandle(config)
        try {
            // Init + ping (sync invoke).
            val ping = JSONObject(handle.invoke(JSONObject().put("method", "ping").toString()))
            assertTrue(ping.optBoolean("pong"))

            // Parse one manifest.
            val manifestText =
                """{"name":"Smoke","version":"1.0","scrapers":[{"id":"s1","name":"S One","version":"1","filename":"s.js"}]}"""
            val parsed = JSONObject(
                handle.invoke(
                    JSONObject().put("method", "manifest_parse")
                        .put("params", JSONObject().put("text", manifestText)).toString(),
                ),
            )
            assertEquals("Smoke", parsed.optString("name"))
            assertEquals(
                "s1",
                parsed.optJSONArray("scrapers")?.optJSONObject(0)?.optString("id"),
            )

            // Storage round trip.
            val stored = JSONObject(
                handle.invoke(
                    JSONObject().put("method", "kv_put")
                        .put("params", JSONObject().put("key", "smoke_k").put("value", "smoke_v"))
                        .toString(),
                ),
            )
            assertTrue(stored.optBoolean("stored"))
            val got = JSONObject(handle.invoke(kvGet("smoke_k")))
            assertEquals("smoke_v", got.optString("value"))
            val missing = JSONObject(handle.invoke(kvGet("smoke_missing")))
            assertTrue(missing.isNull("value"))

            // Error mapping: unknown method -> typed UnknownMethod.
            try {
                handle.invoke(JSONObject().put("method", "nope").toString())
                fail("unknown method must throw UnknownMethod")
            } catch (e: RuvioException.UnknownMethod) {
                assertEquals("nope", e.v1)
            }

            runBlocking {
                // Async completion via the generated suspend fun.
                val delayReq = JSONObject().put("method", "smoke_delay")
                    .put("params", JSONObject().put("ms", 30)).toString()
                val out = JSONObject(handle.invokeAsync(delayReq))
                assertEquals(30L, out.optLong("delayed_ms"))
                // Completion marker landed in kv.
                val marker = JSONObject(handle.invoke(kvGet("smoke_delay_done")))
                assertEquals("30", marker.optString("value"))

                // Cancellation spike probe: cancel a 6s smoke_delay
                // after 250ms. If coroutine cancellation drops the
                // Rust future promptly, the abort-on-drop guard stops
                // the work and the marker never becomes "6000" (it
                // would only be written at ~6s if work ran on).
                val longReq = JSONObject().put("method", "smoke_delay")
                    .put("params", JSONObject().put("ms", 6000)).toString()
                val deferred = async(Dispatchers.Default) { handle.invokeAsync(longReq) }
                delay(250)
                deferred.cancel()
                // Record whether the cancelled job settles promptly
                // (diagnostic only; the marker below is the proof).
                val settledPromptly = withTimeoutOrNull(2_000) {
                    deferred.join()
                    true
                } ?: false
                // Now past the 6s mark since launch (~6.75s).
                delay(4_500)
                val markerAfter = JSONObject(handle.invoke(kvGet("smoke_delay_done")))
                assertEquals(
                    "SPIKE: cancelled Rust work must stop (marker=" +
                        "${markerAfter.optString("value")}, settledPromptly=$settledPromptly)",
                    "30",
                    markerAfter.optString("value"),
                )
                // The cancelled call surfaces as CancellationException.
                try {
                    deferred.await()
                    fail("cancelled deferred must throw CancellationException")
                } catch (e: CancellationException) {
                    // Expected.
                }
            }

            // Handle still healthy after cancellation.
            val ping2 = JSONObject(handle.invoke(JSONObject().put("method", "ping").toString()))
            assertTrue(ping2.optBoolean("pong"))
        } finally {
            handle.destroy()
        }
    }
}
