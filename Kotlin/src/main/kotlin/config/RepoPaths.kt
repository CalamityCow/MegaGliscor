package config

import java.io.File

/**
 * Locates the repository root and the compiled Rust engine library on any OS.
 *
 * The root is taken from `MG_REPO_ROOT` (env) first, then the `mg.repoRoot` system property,
 * then found by walking up from the working directory until a folder with `poke-engine-ffi`
 * is seen. No machine-specific absolute path is needed.
 */
object RepoPaths {
    /** Repository root folder. */
    val root: File by lazy {
        val explicit =
            System.getenv("MG_REPO_ROOT")?.takeIf { it.isNotBlank() }
                ?: System.getProperty("mg.repoRoot")?.takeIf { it.isNotBlank() }
        if (explicit != null) {
            File(explicit).absoluteFile
        } else {
            var dir: File? = File(System.getProperty("user.dir")).absoluteFile
            while (dir != null) {
                if (File(dir, "poke-engine-ffi").isDirectory) return@lazy dir
                dir = dir.parentFile
            }
            error("Repository root not found. Set MG_REPO_ROOT to the folder that contains poke-engine-ffi.")
        }
    }

    /** File name of the compiled Rust library on this OS. */
    val engineLibName: String by lazy {
        val os = System.getProperty("os.name").lowercase()
        when {
            os.contains("mac") || os.contains("darwin") -> "libpoke_engine_ffi.dylib"
            os.contains("win") -> "poke_engine_ffi.dll"
            else -> "libpoke_engine_ffi.so"
        }
    }

    /** Full path to the compiled Rust library. `POKE_ENGINE_LIB` overrides the default. */
    val engineLib: File by lazy {
        val explicit = System.getenv("POKE_ENGINE_LIB")?.takeIf { it.isNotBlank() }
        if (explicit != null) {
            File(explicit).absoluteFile
        } else {
            File(root, "poke-engine-ffi/target/release/$engineLibName")
        }
    }
}
