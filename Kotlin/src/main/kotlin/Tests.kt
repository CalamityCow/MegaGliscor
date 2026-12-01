import config.LoggerConfigs.rustBindingLogger
import uniffi.poke_engine_ffi.testConnection

/**
 * Manual smoke checks for the UniFFI boundary.
 *
 * Not wired into Gradle or CI; run [connectionTest] from a scratch main when you have just
 * rebuilt `libpoke_engine_ffi` and want to prove the JVM can load it and call across the bridge
 * before debugging anything that depends on battle state.
 */
object Tests {
    /**
     * Calls the Rust `test_connection` export and prints its greeting.
     *
     * A failure here means the native library is missing, built for the wrong architecture, or
     * not on `jna.library.path` — not that the state pipeline is broken.
     */
    fun connectionTest() {
        rustBindingLogger.i { "Connection test" }

        val result = testConnection()

        println(result)
    }
}
