package co.touchlab.kermit

// PARITY SHIM (not app code): no-op stand-in for the Kermit Logger
// used by TmdbService/TmdbMetadataService (log.w/log.d calls only;
// messages never enter expected output).

class Logger private constructor() {
    companion object {
        fun withTag(tag: String): Logger = Logger()
    }

    fun w(message: () -> String, throwable: Throwable? = null) {}
    fun w(throwable: Throwable, message: () -> String) {}
    fun d(message: () -> String, throwable: Throwable? = null) {}
}
