package kotlinx.atomicfu.locks

// PARITY SHIM (not app code): TmdbMetadataService guards its
// enrichment cache with kotlinx.atomicfu SynchronizedObject. The
// harness is effectively single-case-threaded; a plain ReentrantLock
// gives the same mutual-exclusion semantics for fixture execution.

import java.util.concurrent.locks.ReentrantLock

class SynchronizedObject {
    val lock = ReentrantLock()
}

inline fun <T> synchronized(lock: Any?, block: () -> T): T {
    val l = (lock as? SynchronizedObject)?.lock ?: return block()
    l.lock()
    try {
        return block()
    } finally {
        l.unlock()
    }
}
