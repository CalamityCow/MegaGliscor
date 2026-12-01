package config

import co.touchlab.kermit.Logger

/**
 * The bot's named Kermit loggers.
 *
 * Tags exist so a single subsystem can be filtered from a noisy battle: protocol traffic in
 * [websocketLogger], one line per decision in [battleLogger], pipeline rejections and crashes in
 * [generalLogger]. All four share Kermit's default (stdout) writer.
 */
object LoggerConfigs {
    /** Native-library load and UniFFI smoke-test messages. */
    val rustBindingLogger = Logger.withTag("rust-binding-logger")

    /** Raw websocket frames in, commands out, and unrecognised protocol lines. */
    val websocketLogger = Logger.withTag("websocket-logger")

    /** Startup/shutdown plus anything that is an error rather than a battle event. */
    val generalLogger = Logger.withTag("general-logger")

    /** Turn-by-turn narration: requests, declared assumptions, chosen move, MCTS stats. */
    val battleLogger = Logger.withTag("battle-logger")
}
