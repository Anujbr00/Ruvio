package com.nuvio.app.features.servers

// PARITY SHIM (not app code): stand-in for ServerItemRef in
// features/servers/ServerModels.kt (lines 83-86; the real file also
// carries ServerConnection/ServerItem types that pull details/home/
// tracking models outside the parity closure). Only isServerId is
// touched by the copied AddonSubtitleLoader.kt; the "srv1:" prefix is
// the wire constant from ServerModels.kt.
object ServerItemRef {
    fun isServerId(id: String?): Boolean = id?.startsWith("srv1:") == true
}
