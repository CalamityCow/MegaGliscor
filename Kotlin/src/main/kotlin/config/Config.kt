package config

import io.github.cdimascio.dotenv.dotenv
import java.io.File

/**
 * Environment-backed bot configuration.
 *
 * Values are read once at class-initialisation time, so a missing variable crashes the process
 * on first touch instead of producing a half-configured client later. Keeping credentials in
 * `env/dev.env` (untracked) means they never appear in source or logs.
 */
object Config {
    /**
     * Loader for `env/dev.env`. The directory is resolved from the repository root so the bot
     * works from any checkout location or OS; process env wins over file values. The file is
     * optional: a fresh clone without `env/` (for example on Kaggle) uses process env only.
     */
    private val env: EnvSource =
        run {
            val dir = File(RepoPaths.root, "env")
            if (File(dir, "dev.env").isFile) {
                val dot = dotenv { directory = dir.path; filename = "dev.env" }
                EnvSource { key -> dot[key] }
            } else {
                EnvSource { _ -> null }
            }
        }

    /** Showdown username (`PS_USERNAME`); passed to [BotPlayer.user]. Process env wins. */
    val username: String = System.getenv("PS_USERNAME") ?: env["PS_USERNAME"] ?: error("USERNAME not found in environment variables")

    /** Showdown password (`PS_PASSWORD`); used only for the login assertion. Process env wins. */
    val password: String = System.getenv("PS_PASSWORD") ?: env["PS_PASSWORD"] ?: error("PASSWORD not found in env variables")

    /** Avatar id (`PS_AVATAR`), e.g. a trainer sprite name. Process env wins. */
    val avatar: String = System.getenv("PS_AVATAR") ?: env["PS_AVATAR"] ?: error("AVATAR not found in env variables")

    /** WebSocket endpoint (`PS_ADDRESS`), including the `/showdown/websocket` path. Process env wins. */
    val address: String = System.getenv("PS_ADDRESS") ?: env["PS_ADDRESS"] ?: error("ADDRESS not found in env variables")

    /**
     * Number of determinization worlds per decision (`DETERMINIZATIONS`), or 1 for the plain
     * single-set search.
     *
     * The process environment wins over the env file so a run can override it without editing
     * anything: `DETERMINIZATIONS=8 ./gradlew :run`. Values below 1, or a missing or malformed
     * value, fall back to 1, which keeps the single-set behavior.
     */
    val determinizations: Int =
        (System.getenv("DETERMINIZATIONS") ?: env["DETERMINIZATIONS"])
            ?.trim()
            ?.toIntOrNull()
            ?.coerceAtLeast(1)
            ?: 1

    /**
     * Search budget per decision in milliseconds (`SEARCH_TIME_MS`).
     *
     * The default of 2000 ms doubles the search depth compared with the old fixed 1000 ms while
     * staying inside Showdown's 150-second battle timer for a normal-length game. The process
     * environment wins over the env file: `SEARCH_TIME_MS=5000 ./gradlew :run`. Values below 50
     * ms, or a missing or malformed value, fall back to 2000.
     */
    val searchTimeMs: Long =
        (System.getenv("SEARCH_TIME_MS") ?: env["SEARCH_TIME_MS"])
            ?.trim()
            ?.toLongOrNull()
            ?.coerceAtLeast(50)
            ?: 2000

    /**
     * Score lead a Tera option must have over the best non-Tera option (`TERA_MARGIN`).
     *
     * Root scores are close on quiet turns: in a saved turn the Tera move scored 0.4876 against
     * 0.4867 for the same move without Tera, and the bot spent its Tera on that noise. A Tera
     * option is now taken only when it beats the best plain option by this margin. 0 turns the
     * check off. The default is 0.02, about 6 points on the engine's internal evaluation scale.
     * The process environment wins over the env file.
     */
    val teraMargin: Double =
        (System.getenv("TERA_MARGIN") ?: env["TERA_MARGIN"])
            ?.trim()
            ?.toDoubleOrNull()
            ?.coerceAtLeast(0.0)
            ?: 0.02

    /**
     * Format for challenges and ladder search (`BATTLE_FORMAT`), e.g. `gen9ou` or
     * `gen9randombattle`. The process environment wins over the env file.
     */
    val battleFormat: String =
        (System.getenv("BATTLE_FORMAT") ?: env["BATTLE_FORMAT"])
            ?.trim()
            ?.takeIf { it.isNotEmpty() }
            ?: "gen9ou"

    /**
     * Showdown user to challenge (`PS_OPPONENT`). When empty or missing the bot plays the
     * ladder instead: it searches [battleFormat] and searches again after every battle.
     */
    val opponent: String? =
        (System.getenv("PS_OPPONENT") ?: env["PS_OPPONENT"])
            ?.trim()
            ?.takeIf { it.isNotEmpty() }

    /**
     * Folder of pokepaste team files used for self-play (`TRAINING_TEAMS_DIR`).
     *
     * In challenge mode (`PS_OPPONENT` set) the bot picks one random file before each battle.
     * Falls back to the fixed blimbal team when the folder is missing or empty. Process env wins.
     */
    val trainingTeamsDir: String =
        (System.getenv("TRAINING_TEAMS_DIR") ?: env["TRAINING_TEAMS_DIR"])
            ?.trim()
            ?.takeIf { it.isNotEmpty() }
            ?: File(RepoPaths.root, "Kotlin/src/main/resources/trainingteams").path

    /**
     * Directory for exported battle logs (`BATTLE_LOG_DIR`). Absolute so the files land in the
     * same place regardless of the directory Gradle or the launcher runs from.
     */
    val battleLogDir: String =
        (System.getenv("BATTLE_LOG_DIR") ?: env["BATTLE_LOG_DIR"])
            ?.trim()
            ?.takeIf { it.isNotEmpty() }
            ?: File(RepoPaths.root, "logs").path
}

/** Key-value source for one optional env file. Returns null when the file is absent. */
private class EnvSource(
    private val getter: (String) -> String?,
) {
    operator fun get(key: String): String? = getter(key)
}
