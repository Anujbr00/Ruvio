package co.touchlab.kermit

// PARITY SHIM (not app code): no-op stand-in for the Kermit Logger
// used by TmdbService/TmdbMetadataService. Signature mirrors real
// Kermit: throwable first (defaulted), message lambda last, so
// both `log.w { }` and `log.w(e) { }` call shapes resolve.
// Messages never enter expected output.

class Logger private constructor() {
    companion object {
        fun withTag(tag: String): Logger = Logger()
    }

    fun w(throwable: Throwable? = null, message: () -> String) {}
    fun d(throwable: Throwable? = null, message: () -> String) {}
}
