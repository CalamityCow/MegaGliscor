package config

import io.github.cdimascio.dotenv.dotenv

/**
 * Environment-backed bot configuration.
 *
 * Values are read once at class-initialisation time, so a missing variable crashes the process
 * on first touch instead of producing a half-configured client later. Keeping credentials in
 * `env/dev.env` (untracked) means they never appear in source or logs.
 */
object Config {
    /**
     * Loader for `env/dev.env`. The directory is absolute on purpose: the bot is always launched
     * from the repository root, and a relative path would break when Gradle runs it from
     * `Kotlin/`. Change this line if the repo moves.
     */
    private val env =
        dotenv {
            directory = "/Users/jayden/Documents/MegaGliscor/env"
            filename = "dev.env"
        }

    /** Showdown username (`PS_USERNAME`); passed to [BotPlayer.user]. */
    val username = env["PS_USERNAME"] ?: error("USERNAME not found in environment variables")

    /** Showdown password (`PS_PASSWORD`); used only for the login assertion. */
    val password = env["PS_PASSWORD"] ?: error("PASSWORD not found in env variables")

    /** Avatar id (`PS_AVATAR`), e.g. a trainer sprite name. */
    val avatar = env["PS_AVATAR"] ?: error("AVATAR not found in env variables")

    /** WebSocket endpoint (`PS_ADDRESS`), including the `/showdown/websocket` path. */
    val address = env["PS_ADDRESS"] ?: error("ADDRESS not found in env variables")
}
