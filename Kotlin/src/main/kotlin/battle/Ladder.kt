package battle

import config.LoggerConfigs
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.contentOrNull
import kotlinx.serialization.json.jsonObject
import protocol.MessageDistributor
import protocol.PSInterface.searchBattle

/**
 * Keeps the bot on the ladder: search the format, wait for the battle, search again when it ends.
 *
 * The server decides when a battle starts (`|updatesearch|` / `|init|battle`, already routed to
 * [BattleManager]); this class only owns the search lifecycle:
 *
 * - [start] sends the first `/search <format>`;
 * - [BattleManager.battleEnded] triggers a new search (after a short delay) once no battle is open;
 * - `|updatesearch|` is read to learn whether we are still queued, and to retry when a search
 *   ends without a battle (for example a rejected team), with a slower backoff.
 */
class Ladder(
    private val format: String,
    private val battleManager: BattleManager,
    private val scope: CoroutineScope,
) {
    /** True between sending `/search` and the search ending (battle found, or it failed). */
    private var searching = false

    /** True while a battle room is open; no search is sent during a battle. */
    private var inBattle = false

    /** Subscribes to lobby updates and battle-end events, then starts the first search. */
    fun start() {
        MessageDistributor.globalMessages
            .onEach { msg ->
                msg.lines.forEach { line ->
                    if (line.startsWith("|updatesearch|")) onUpdateSearch(line)
                }
            }.launchIn(scope)
        battleManager.battleEnded
            .onEach { onBattleEnded() }
            .launchIn(scope)
        requestSearch()
    }

    /** Sends `/search <format>` unless a search or a battle is already active. */
    private fun requestSearch() {
        if (searching || inBattle) return
        searching = true
        scope.launch {
            LoggerConfigs.generalLogger.i { "Ladder: searching $format" }
            searchBattle(format)
        }
    }

    /** Starts the next search after a battle closes, unless another battle is still open. */
    private fun onBattleEnded() {
        if (battleManager.activeBattleCount() > 0) return
        inBattle = false
        searching = false
        scope.launch {
            delay(RESEARCH_DELAY_MS)
            requestSearch()
        }
    }

    /**
     * Reads one `|updatesearch|{json}` line and updates [searching] / [inBattle].
     *
     * `games` is an object (`roomId -> title`) on the live server, and an array in some older
     * captures; both shapes are accepted. A search that stops while no battle was found (for
     * example because the server rejected the team) is retried after [RETRY_DELAY_MS].
     */
    private fun onUpdateSearch(line: String) {
        val root =
            try {
                Json.parseToJsonElement(line.removePrefix("|updatesearch|")).jsonObject
            } catch (e: Exception) {
                LoggerConfigs.generalLogger.w { "Ladder: unreadable updatesearch: ${e.message}" }
                return
            }

        val searchingFormats =
            (root["searching"] as? JsonArray)
                ?.mapNotNull { (it as? JsonPrimitive)?.contentOrNull }
                ?: emptyList()

        val battleRooms =
            when (val games = root["games"]) {
                is JsonObject -> games.keys.filter { it.startsWith("battle-") }
                is JsonArray -> games.mapNotNull { (it as? JsonPrimitive)?.contentOrNull }.filter { it.startsWith("battle-") }
                else -> emptyList()
            }

        if (battleRooms.isNotEmpty()) {
            inBattle = true
            searching = false
            LoggerConfigs.generalLogger.i { "Ladder: battle found (${battleRooms.joinToString(", ")})" }
            return
        }
        if (searchingFormats.any { it.equals(format, ignoreCase = true) }) {
            searching = true
            return
        }
        if (!inBattle && searching) {
            searching = false
            LoggerConfigs.generalLogger.w {
                "Ladder: search for $format ended without a battle; retrying in ${RETRY_DELAY_MS / 1000}s"
            }
            scope.launch {
                delay(RETRY_DELAY_MS)
                requestSearch()
            }
        }
    }

    private companion object {
        /** Pause before the next search so the finished battle room can close first. */
        const val RESEARCH_DELAY_MS = 1_000L

        /** Backoff when a search ends without a battle. */
        const val RETRY_DELAY_MS = 10_000L
    }
}
