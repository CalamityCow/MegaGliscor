package engine

import config.LoggerConfigs
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import uniffi.poke_engine_ffi.bestMoveMcts
import uniffi.poke_engine_ffi.prepareState

/**
 * Decision pipeline built on the versioned state contract.
 *
 * This object no longer serializes anything. It forwards everything the client knows — the raw
 * protocol lines for this battle plus the current `|request|` payload — to the Rust side, which
 * tracks the battle, applies the request to our own side, fills species-known slots from the
 * vendored species table and emits the simulator's state string. Every value that had to be
 * assumed comes back in `degraded` and is logged, so the remaining gaps are visible per turn
 * instead of being baked silently into the state.
 *
 * Mapping the engine's choice back onto Showdown's numbering still happens here, because only
 * the request knows the order of our move buttons.
 */
object PokeEngineWrapper {
    /**
     * Last state string handed to the engine, kept only so [dumpFailingState] can save it.
     *
     * `null` until the first successful [prepareState]; overwritten every turn, so a crash dump
     * always describes the decision that just failed.
     */
    private var lastStateStr: String? = null

    /** Last canonical contract JSON, saved alongside [lastStateStr] for post-mortem inspection. */
    private var lastContractJson: String? = null

    /**
     * @param protocolLog Raw Showdown protocol lines for this battle so far.
     * @param requestJson The `|request|` payload that asks us for a decision.
     * @param timeMsForSearch Search budget in milliseconds.
     * @return A Showdown choice (`"move 2"`, `"switch 3"`), or null if no decision could be made.
     */
    fun getBestMove(
        protocolLog: String,
        requestJson: JsonObject,
        timeMsForSearch: Long = 1000,
    ): String? =
        try {
            val prepared = prepareState(protocolLog, requestJson.toString())
            lastContractJson = prepared.contractJson.ifEmpty { null }

            val pipelineError = prepared.error
            if (pipelineError != null) {
                LoggerConfigs.generalLogger.e { "State pipeline rejected this turn: $pipelineError" }
                return null
            }

            if (prepared.degraded.isNotEmpty()) {
                LoggerConfigs.battleLogger.i {
                    "Declared assumptions this turn (${prepared.degraded.size}):"
                }
                prepared.degraded.forEach { assumption ->
                    LoggerConfigs.battleLogger.i { "  $assumption" }
                }
            }

            val stateStr = prepared.pokeState
            lastStateStr = stateStr
            LoggerConfigs.battleLogger.d { "Contract state -> poke-engine (${stateStr.length} chars)" }

            val searchResult = bestMoveMcts(stateStr, timeMsForSearch.toULong(), 0U)
            LoggerConfigs.battleLogger.i {
                "MCTS completed: ${searchResult.iterations} iterations, ${searchResult.sideOne.size} options"
            }

            val bestOption = searchResult.sideOne.maxByOrNull { it.averageScore }
            if (bestOption == null) {
                LoggerConfigs.generalLogger.w { "No moves available from MCTS" }
                null
            } else {
                LoggerConfigs.battleLogger.i {
                    "Best move: ${bestOption.moveChoice} (score: ${bestOption.averageScore}, visits: ${bestOption.visits})"
                }
                convertEngineChoiceToPS(bestOption.moveChoice, requestJson)
            }
        } catch (e: Exception) {
            LoggerConfigs.generalLogger.e(e) { "Error in state pipeline / MCTS search" }
            dumpFailingState()
            null
        }

    /**
     * Converts poke-engine's choice into Pokémon Showdown's numbering.
     *
     * poke-engine's own formatting is not Showdown's: a move comes back as a bare id
     * (`earthquake`, or `earthquake-tera` for the Tera variant in this build) and a switch comes
     * back as a bare species name (`tinglu`). Older builds used `move:`/`switch:` prefixes, so
     * those are accepted too.
     *
     * Everything is matched against the request's own buttons, so the mapping cannot drift from
     * what we were actually allowed to click. Exposed for the debug runner to print the mapping.
     *
     * @param engineChoice the engine's move/switch identifier
     * @param requestJson the request that produced the legal options
     * @return a Showdown choice (`"move 2"`, `"move 2 terastallize"`, `"switch 3"`); falls back
     *   to `"move 1"` if nothing matches, because sending *something* legal beats timing out
     */
    fun convertEngineChoiceToPS(
        engineChoice: String,
        requestJson: JsonObject,
    ): String {
        val choice = engineChoice.trim()

        if (choice.startsWith("switch")) {
            val target =
                choice
                    .removePrefix("switch")
                    .trim()
                    .trimStart(':', ' ')
                    .trim()
            if (target.isNotEmpty() && target.all(Char::isDigit)) {
                return "switch ${target.toInt() + 1}"
            }
            return switchFor(target, requestJson) ?: "switch 1"
        }

        val teraVariant = choice.endsWith("-tera")
        val moveName =
            choice
                .removePrefix("move")
                .removePrefix(":")
                .trim()
                .removeSuffix("-tera")
        val wantedMove = normalize(moveName)

        val active = requestJson["active"]?.jsonArray?.firstOrNull()?.jsonObject
        val canTerastallize = active?.get("canTerastallize")?.jsonPrimitive?.content

        active?.get("moves")?.jsonArray?.forEachIndexed { index, element ->
            val name = element.jsonObject["move"]?.jsonPrimitive?.content
            if (name != null && normalize(name) == wantedMove) {
                val useTera = teraVariant && !canTerastallize.isNullOrBlank()
                return if (useTera) "move ${index + 1} terastallize" else "move ${index + 1}"
            }
        }

        switchFor(moveName, requestJson)?.let { return it }

        LoggerConfigs.generalLogger.w {
            "Could not map engine choice '$engineChoice' to a request slot; falling back to move 1"
        }
        return "move 1"
    }

    /**
     * Finds the Showdown switch number for a species the engine named.
     *
     * poke-engine identifies a switch by species id, while Showdown numbers team slots. The
     * request's `side.pokemon` array is in team order, so the index there is the number to send.
     * Nicknames are ignored: the species is `details` before the first comma.
     *
     * @return `"switch N"`, or `null` when the species is not on our team
     */
    private fun switchFor(
        species: String,
        requestJson: JsonObject,
    ): String? {
        val wanted = normalize(species)
        if (wanted.isEmpty()) return null

        val team = requestJson["side"]?.jsonObject?.get("pokemon")?.jsonArray ?: return null
        team.forEachIndexed { index, element ->
            val details =
                element.jsonObject["details"]?.jsonPrimitive?.content ?: return@forEachIndexed
            if (normalize(details.substringBefore(",")) == wanted) {
                return "switch ${index + 1}"
            }
        }
        return null
    }

    /**
     * Folds a Showdown name to the alphabet the engine's ids use.
     *
     * Strips spaces, hyphens and punctuation and upper-cases, matching Rust's `choice_id`:
     * `"Will-O-Wisp"` and `"willowisp"` both become `"WILLOWISP"`.
     */
    private fun normalize(name: String): String = name.filter { it.isLetterOrDigit() }.uppercase()

    /**
     * Writes the last state and contract JSON to `/tmp` after a pipeline or search failure.
     *
     * Best-effort: a failure while dumping is logged, never rethrown, so the original error is
     * the one the caller sees.
     */
    private fun dumpFailingState() {
        try {
            lastStateStr?.let { java.io.File("/tmp/poke_engine_error_state.txt").writeText(it) }
            lastContractJson?.let { java.io.File("/tmp/poke_engine_error_contract.json").writeText(it) }
            LoggerConfigs.generalLogger.d {
                "Wrote failing state to /tmp/poke_engine_error_state.txt and contract to /tmp/poke_engine_error_contract.json"
            }
        } catch (ioe: Exception) {
            LoggerConfigs.generalLogger.e(ioe) { "Failed to dump failing state to /tmp" }
        }
    }
}
