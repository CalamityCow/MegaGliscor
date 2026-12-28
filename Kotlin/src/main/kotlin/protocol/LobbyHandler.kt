// lobby/LobbyHandler.kt
package lobby

import battle.BattleManager
import config.Config
import config.LoggerConfigs
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach
import kotlinx.serialization.json.*
import protocol.MessageDistributor
import protocol.PSInterface
import protocol.PSMessage

/**
 * Listens to global (non-room) messages and reacts to lobby events.
 *
 * Today it only uses `|updatesearch|`, which lists the rooms we are currently in — that is how
 * a ladder search turns into a battle handler. Challenge acceptance and PM handling are stubs
 * (`handleChallenges` is a no-op), so the bot cannot yet be driven by an incoming challenge.
 *
 * @param battleManager registry that will own any discovered battle room
 * @param scope scope for the collection job started by [start]
 */
class LobbyHandler(
    private val battleManager: BattleManager,
    private val scope: CoroutineScope,
) {
    /** Subscribes to [MessageDistributor.globalMessages] and never completes on its own. */
    fun start() {
        MessageDistributor.globalMessages
            .onEach { handleGlobalMessage(it) }
            .launchIn(scope)
    }

    /**
     * Dispatches each line of a global batch by prefix.
     *
     * Lines are independent, so one unknown line never stops the rest of the batch from being
     * processed.
     */
    private suspend fun handleGlobalMessage(msg: PSMessage.GlobalMessage) {
        msg.lines.forEach { line ->
            when {
                line.startsWith("|updatesearch|") -> handleUpdateSearch(line)
                line.startsWith("|challenges|") -> handleChallenges(line)
                line.startsWith("|pm|") -> handlePrivateMessage(line)
                // TODO: Add more handlers for other global messages as needed
            }
        }
    }

    /**
     * Reads `|updatesearch|{json}` and starts a handler for every active `battle-*` room.
     *
     * `games` is a heterogeneous array on Showdown (battle rooms are strings, search state is an
     * object), so non-string entries are skipped rather than treated as an error.
     */
    private suspend fun handleUpdateSearch(line: String) {
        val games =
            Json
                .parseToJsonElement(line.removePrefix("|updatesearch|"))
                .jsonObject["games"] as? JsonArray
                ?: return

        games
            .mapNotNull { (it as? JsonPrimitive)?.content }
            .filter { it.startsWith("battle-") }
            .forEach { battleManager.startBattle(it) }
    }

    /**
     * Handles `|challenges|` from the server.
     *
     * Intentionally empty: challenges are only accepted manually through
     * [protocol.PSInterface.acceptChallenge] from `main`, so a stranger cannot pull the bot into
     * a battle it is not prepared for.
     */
    private fun handleChallenges(line: String) {
        // Auto-accept is driven by the PM text in `handlePrivateMessage`.
    }

    /**
     * Accepts a battle challenge from the configured opponent (`PS_OPPONENT`) only.
     *
     * Showdown sends a challenge as `|pm|\u2605Sender|\u2605Receiver|/challenge <format>|...`.
     * Self-play uses this so a local Foul Play bot can challenge us again after each battle.
     * Any other sender is ignored.
     */
    private suspend fun handlePrivateMessage(line: String) {
        val opponent = Config.opponent ?: return
        val parts = line.split("|")
        if (parts.size < 5 || parts[1] != "pm") return
        val sender =
            parts[2]
                .trim()
                .removePrefix("\u2605")
                .removePrefix("\u2606")
                .removePrefix("!")
                .removePrefix("\u203d")
        val text = parts[4]
        if (!sender.equals(opponent, ignoreCase = true)) return
        if (!text.startsWith("/challenge ")) return
        // Self-play: use a new random training team for this battle before accepting.
        val trainingTeam = TeamManagement.randomPackedTeamFromDirectory(Config.trainingTeamsDir)
        if (trainingTeam != null) {
            LoggerConfigs.generalLogger.i {
                "Accepting challenge from $sender with trainingteams/${trainingTeam.first}: $text"
            }
            PSInterface.setTeam(trainingTeam.second)
        } else {
            LoggerConfigs.generalLogger.i { "Accepting challenge from $sender: $text" }
        }
        PSInterface.acceptChallenge(sender)
    }
}
