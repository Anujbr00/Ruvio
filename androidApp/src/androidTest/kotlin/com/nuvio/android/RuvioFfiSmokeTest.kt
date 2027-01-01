package com.nuvio.android

import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.sun.jna.Callback
import com.sun.jna.Library
import com.sun.jna.Native
import com.sun.jna.Pointer
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

/**
 * Phase-5 step-3 on-device smoke test for the Rust FFI lib.
 *
 * Exercises the real C ABI through JNA (test-only dependency):
 * load libruvio_ffi.so, create/init an app over a filesDir-backed
 * config, ping, manifest parse, kv storage round trip, async
 * invoke completion + cancellation, and error mapping. This is
 * test code only — the app itself does not call Rust yet.
 */
@RunWith(AndroidJUnit4::class)
class RuvioFfiSmokeTest {

    interface RuvioLib : Library {
        fun ruvio_create(configJson: String?): Pointer?
        fun ruvio_destroy(handle: Pointer?)
        fun ruvio_free_string(ptr: Pointer?)
        fun ruvio_last_error(): String?
        fun ruvio_version(): String?
        fun ruvio_invoke(handle: Pointer?, requestJson: String?): Pointer?
        fun ruvio_invoke_async(
            handle: Pointer?,
            requestJson: String?,
            callback: AsyncCallback?,
            userdata: Pointer?,
        ): Long

        fun ruvio_cancel(handle: Pointer?, requestId: Long): Int
    }

    interface AsyncCallback : Callback {
        fun invoke(userdata: Pointer?, response: String?)
    }

    companion object {
        @JvmStatic
        val lib: RuvioLib = Native.load("ruvio_ffi", RuvioLib::class.java)
    }

    private fun invoke(handle: Pointer?, request: String): String {
        val ptr = lib.ruvio_invoke(handle, request)
        assertNotNull("ruvio_invoke returned null: ${lib.ruvio_last_error()}", ptr)
        val text = ptr!!.getString(0)
        lib.ruvio_free_string(ptr)
        return text
    }

    @Test
    fun ffiSmoke() {
        assertTrue(lib.ruvio_version()?.startsWith("ruvio-ffi/") == true)

        // Error mapping on create: bad config JSON -> null + last_error.
        assertNull(lib.ruvio_create("{not json"))
        assertFalse(lib.ruvio_last_error().isNullOrEmpty())

        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val config = JSONObject()
            .put("data_dir", context.filesDir.absolutePath)
            .put("platform", "android")
            .toString()
        val handle = lib.ruvio_create(config)
        assertNotNull("ruvio_create failed: ${lib.ruvio_last_error()}", handle)
        try {
            // Init + ping.
            val ping = JSONObject(invoke(handle, JSONObject().put("method", "ping").toString()))
            assertTrue(ping.optBoolean("pong"))

            // Parse one manifest.
            val manifestText =
                """{"name":"Smoke","version":"1.0","scrapers":[{"id":"s1","name":"S One","version":"1","filename":"s.js"}]}"""
            val parsed = JSONObject(
                invoke(handle, JSONObject().put("method", "manifest_parse")
                    .put("params", JSONObject().put("text", manifestText)).toString()),
            )
            assertEquals("Smoke", parsed.optString("name"))
            assertEquals(
                "s1",
                parsed.optJSONArray("scrapers")?.optJSONObject(0)?.optString("id"),
            )

            // Storage round trip.
            val stored = JSONObject(
                invoke(handle, JSONObject().put("method", "kv_put")
                    .put("params", JSONObject().put("key", "smoke_k").put("value", "smoke_v"))
                    .toString()),
            )
            assertTrue(stored.optBoolean("stored"))
            val got = JSONObject(
                invoke(handle, JSONObject().put("method", "kv_get")
                    .put("params", JSONObject().put("key", "smoke_k")).toString()),
            )
            assertEquals("smoke_v", got.optString("value"))
            val missing = JSONObject(
                invoke(handle, JSONObject().put("method", "kv_get")
                    .put("params", JSONObject().put("key", "smoke_missing")).toString()),
            )
            assertTrue(missing.isNull("value"))

            // Error mapping: unknown method -> {"error": ...}.
            val err = JSONObject(invoke(handle, JSONObject().put("method", "nope").toString()))
            assertTrue(err.optString("error").contains("unknown method"))

            // Async completion.
            val latch = CountDownLatch(1)
            val slot = AtomicReference<String?>()
            val completing = object : AsyncCallback {
                override fun invoke(userdata: Pointer?, response: String?) {
                    slot.set(response)
                    latch.countDown()
                }
            }
            val delayReq = JSONObject().put("method", "smoke_delay")
                .put("params", JSONObject().put("ms", 30)).toString()
            val id = lib.ruvio_invoke_async(handle, delayReq, completing, null)
            assertTrue("async invoke must return id > 0", id > 0)
            assertTrue(
                "async callback must fire",
                latch.await(10, TimeUnit.SECONDS),
            )
            assertEquals(30L, JSONObject(slot.get()).optLong("delayed_ms"))
            assertEquals(0, lib.ruvio_cancel(handle, id))

            // Async cancellation suppresses the callback.
            val cancelLatch = CountDownLatch(1)
            val cancellable = object : AsyncCallback {
                override fun invoke(userdata: Pointer?, response: String?) {
                    cancelLatch.countDown()
                }
            }
            val longReq = JSONObject().put("method", "smoke_delay")
                .put("params", JSONObject().put("ms", 5000)).toString()
            val id2 = lib.ruvio_invoke_async(handle, longReq, cancellable, null)
            assertTrue(id2 > 0)
            assertEquals(1, lib.ruvio_cancel(handle, id2))
            assertFalse(
                "cancelled callback must not fire",
                cancelLatch.await(300, TimeUnit.MILLISECONDS),
            )
            assertEquals(0, lib.ruvio_cancel(handle, id2))
        } finally {
            lib.ruvio_destroy(handle)
        }
    }
}
