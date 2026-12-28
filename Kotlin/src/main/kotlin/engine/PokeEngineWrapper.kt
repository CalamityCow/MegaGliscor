package engine

import config.Config
import config.LoggerConfigs
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.booleanOrNull
import kotlinx.serialization.json.intOrNull
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import uniffi.poke_engine_ffi.MoveResult
import uniffi.poke_engine_ffi.bestMoveMcts
import uniffi.poke_engine_ffi.prepareDeterminizations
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
 * The three request shapes that ask for a decision all search the same state and differ only in
 * how the winning root option is read: a normal turn takes the best of moves *and* switches, a
 * `forceSwitch` request takes the best of the switches poke-engine offers for a fainted active,
 * and team preview takes the engine's best lead. Mapping back onto Showdown's numbering still
 * happens here, because only the request knows the order of our buttons and team slots.
 *
 * When [Config.determinizations] is greater than 1, the turn is instead searched on several
 * usage-sampled determinizations of the opponent's unknown slots, and the world-by-world
 * choices are averaged by a vote. If that pipeline fails, the single-set search runs instead.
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
        timeMsForSearch: Long = Config.searchTimeMs,
    ): String? =
        search(
            protocolLog,
            requestJson,
            timeMsForSearch,
            pick = { options -> options.bestWithTeraMargin() },
            toChoice = { best, request -> convertEngineChoiceToPS(best.moveChoice, request) },
        )

    /**
     * Highest-scoring option, with a margin required before a Tera option is taken.
     *
     * The engine offers a `-tera` variant of every move, and on quiet turns its score sits within
     * noise of the plain move (a saved turn had 0.4876 against 0.4867). Without a margin the bot
     * spent its Tera on that tiny edge. Now a Tera option wins only when it beats the best plain
     * option by [Config.teraMargin]; otherwise the plain option is used and the Tera is kept.
     */
    private fun List<MoveResult>.bestWithTeraMargin(): MoveResult? {
        val best = maxByOrNull { it.averageScore } ?: return null
        if (!isTeraChoice(best.moveChoice)) return best
        val bestPlain = filter { !isTeraChoice(it.moveChoice) }.maxByOrNull { it.averageScore } ?: return best
        val lead = best.averageScore - bestPlain.averageScore
        if (lead >= Config.teraMargin) return best
        LoggerConfigs.battleLogger.i {
            "Held back Tera option ${best.moveChoice} (score ${best.averageScore}): " +
                "${bestPlain.moveChoice} scores ${bestPlain.averageScore}, lead $lead is under ${Config.teraMargin}"
        }
        return bestPlain
    }

    /** True when the engine option is the Tera variant (`earthquake-tera`). */
    private fun isTeraChoice(choice: String): Boolean = choice.trim().endsWith("-tera")

    /**
     * Chooses the replacement for a fainted active Pokémon (a `forceSwitch` request).
     *
     * The contract marks our side `force_switch` in the state string, and that is the flag
     * poke-engine reads to make its root options the legal switches instead of moves, so this is
     * the same search as a normal turn with a narrower answer. Only switch options are
     * considered and the number is read from the request, so nothing but a switch to a healthy,
     * non-active slot can be sent: a failed pipeline, or a dylib that predates the flag handling,
     * falls back to [defaultSwitch], which reads the same request.
     *
     * @return `"switch N"`, always legal for the current request
     */
    fun getBestSwitch(
        protocolLog: String,
        requestJson: JsonObject,
        timeMsForSearch: Long = Config.searchTimeMs,
    ): String {
        val choice =
            search(
                protocolLog,
                requestJson,
                timeMsForSearch,
                pick = { options -> options.bestSwitch(requestJson) },
                toChoice = { best, request -> switchFor(best.moveChoice, request) },
            )

        return choice ?: defaultSwitch(requestJson)
    }

    /**
     * Chooses which Pokémon leads at team preview.
     *
     * With the state's `team_preview` flag set, poke-engine's root options are one option per
     * team member rather than moves, so the choice is "which of these six comes in first". The
     * rest of the order is left in team order, which keeps the answer a valid permutation and
     * therefore independent of how much of the preview format Showdown accepts.
     *
     * @return `"team <order>"`, e.g. `"team 415623"`; the untouched order if the search fails
     */
    fun getBestLead(
        protocolLog: String,
        requestJson: JsonObject,
        timeMsForSearch: Long = Config.searchTimeMs,
    ): String {
        val lead =
            search(
                protocolLog,
                requestJson,
                timeMsForSearch,
                pick = { options -> options.bestSwitch(requestJson) },
                toChoice = { best, request -> switchIndex(best.moveChoice, request)?.let { teamOrder(request, it) } },
            )

        return lead ?: teamOrder(requestJson, null)
    }

    /**
     * Runs the decision pipeline and returns the winning Showdown choice.
     *
     * With [Config.determinizations] above 1, the turn is searched on that many usage-sampled
     * worlds and the world-by-world choices are averaged by a vote ([searchDeterminized]). If
     * sampling is unavailable for this turn, the plain single-set search ([searchSingle]) runs
     * instead, exactly as before the flag existed.
     *
     * @param pick selects one root option per world, or null when none is usable
     * @param toChoice maps that option to Showdown's numbering, or null when it is not a legal
     *   choice for this request
     * @return the averaged Showdown choice, or null when no world produced one
     */
    private fun search(
        protocolLog: String,
        requestJson: JsonObject,
        timeMsForSearch: Long,
        pick: (List<MoveResult>) -> MoveResult?,
        toChoice: (MoveResult, JsonObject) -> String?,
    ): String? {
        val worldCount = Config.determinizations
        if (worldCount > 1) {
            val averaged = searchDeterminized(protocolLog, requestJson, timeMsForSearch, worldCount, pick, toChoice)
            if (averaged != null) return averaged
            LoggerConfigs.generalLogger.w {
                "Determinized search unavailable; falling back to the single-set search"
            }
        }
        return searchSingle(protocolLog, requestJson, timeMsForSearch, pick)?.let { best -> toChoice(best, requestJson) }
    }

    /**
     * The single-set search: one contract state from `prepare_state`, one MCTS run.
     *
     * Every request shape shares this: the prepare step, the `degraded` logging that makes
     * assumptions visible, and the crash dump all have to behave identically whichever option is
     * picked afterwards, and duplicating them per shape is how they drift apart.
     *
     * @param pick selects one of our root options, or null when none is usable
     * @return the chosen option with its score and visit count, or null on any pipeline failure
     */
    private fun searchSingle(
        protocolLog: String,
        requestJson: JsonObject,
        timeMsForSearch: Long,
        pick: (List<MoveResult>) -> MoveResult?,
    ): MoveResult? =
        try {
            val prepared = prepareState(protocolLog, requestJson.toString())
            lastContractJson = prepared.contractJson.ifEmpty { null }

            val pipelineError = prepared.error
            if (pipelineError != null) {
                LoggerConfigs.generalLogger.e { "State pipeline rejected this turn: $pipelineError" }
                null
            } else {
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

                val bestOption = pick(searchResult.sideOne)
                if (bestOption == null) {
                    LoggerConfigs.generalLogger.w {
                        "No usable option among ${searchResult.sideOne.size} from MCTS"
                    }
                    null
                } else {
                    LoggerConfigs.battleLogger.i {
                        "Best option: ${bestOption.moveChoice} (score: ${bestOption.averageScore}, visits: ${bestOption.visits})"
                    }
                    bestOption
                }
            }
        } catch (e: Exception) {
            LoggerConfigs.generalLogger.e(e) { "Error in state pipeline / MCTS search" }
            dumpFailingState()
            null
        }

    /**
     * Runs MCTS on [worldCount] usage-sampled determinizations and picks the choice with the
     * most world-level votes.
     *
     * World 0 is the most-likely set; the rest are sampled by Rust from the usage tables. Each
     * world gets an equal share of the time budget and one vote (the option [pick] chooses in
     * that world, mapped by [toChoice]). Ties are broken by the summed score of the worlds that
     * voted for the choice, which keeps a single strong world ahead of a merely frequent one.
     *
     * @return the winning Showdown choice, or null when sampling failed and the caller should
     *   fall back to the single-set search
     */
    private fun searchDeterminized(
        protocolLog: String,
        requestJson: JsonObject,
        timeMsForSearch: Long,
        worldCount: Int,
        pick: (List<MoveResult>) -> MoveResult?,
        toChoice: (MoveResult, JsonObject) -> String?,
    ): String? =
        try {
            val worlds =
                prepareDeterminizations(
                    protocolLog,
                    requestJson.toString(),
                    worldCount.toUInt(),
                    kotlin.random.Random.nextLong().toULong(),
                )
            val failure = worlds.firstOrNull()?.error
            if (worlds.size < 2 || failure != null) {
                if (failure != null) {
                    LoggerConfigs.generalLogger.w { "Determinization pipeline rejected this turn: $failure" }
                }
                null
            } else {
                val first = worlds.first()
                lastContractJson = first.contractJson.ifEmpty { null }
                lastStateStr = first.pokeState
                if (first.degraded.isNotEmpty()) {
                    LoggerConfigs.battleLogger.i {
                        "Declared assumptions this turn (${worlds.size} worlds; world 1 notes):"
                    }
                    first.degraded.forEach { assumption ->
                        LoggerConfigs.battleLogger.i { "  $assumption" }
                    }
                }

                val perWorldMs = (timeMsForSearch / worlds.size).coerceAtLeast(50)
                val votes = linkedMapOf<String, Vote>()
                worlds.forEachIndexed { index, world ->
                    val searchResult = bestMoveMcts(world.pokeState, perWorldMs.toULong(), 0U)
                    val best = pick(searchResult.sideOne)
                    val choice = best?.let { toChoice(it, requestJson) }
                    if (best == null || choice == null) {
                        LoggerConfigs.battleLogger.w {
                            "Determinization ${index + 1}/${worlds.size}: no usable option among " +
                                "${searchResult.sideOne.size}"
                        }
                        return@forEachIndexed
                    }
                    val vote = votes.getOrPut(choice) { Vote() }
                    vote.count += 1
                    vote.scoreSum += best.averageScore
                    LoggerConfigs.battleLogger.d {
                        "Determinization ${index + 1}/${worlds.size}: ${best.moveChoice} -> $choice " +
                            "(score: ${best.averageScore}, visits: ${best.visits}, ${searchResult.iterations} iterations)"
                    }
                }

                val winner =
                    votes.entries.maxWithOrNull(
                        compareBy<Map.Entry<String, Vote>> { it.value.count }.thenBy { it.value.scoreSum },
                    )
                LoggerConfigs.battleLogger.i {
                    "Determinization vote (${worlds.size} worlds, ${perWorldMs}ms each): " +
                        votes.entries.joinToString(", ") { (choice, vote) ->
                            "$choice=${vote.count} (score ${vote.scoreSum})"
                        }
                }
                winner?.key
            }
        } catch (e: Exception) {
            LoggerConfigs.generalLogger.e(e) { "Error in determinized MCTS search" }
            dumpFailingState()
            null
        }

    /** Vote tally for one Showdown choice across determinization worlds. */
    private class Vote {
        /** Number of worlds whose best option mapped to this choice. */
        var count: Int = 0

        /** Sum of the worlds' `averageScore` for this choice; used only to break count ties. */
        var scoreSum: Double = 0.0
    }

    /**
     * First legal choice read from the request itself, used only when the search produced nothing.
     *
     * Sending `move 1` unconditionally can be rejected when slot 1 is disabled or out of PP, and a
     * rejected choice costs the turn. This reads the request's own buttons instead: the first
     * enabled move with PP left, else the first switchable slot, else `move 1` as a last resort.
     */
    fun fallbackMove(requestJson: JsonObject): String {
        val moves = requestJson["active"]?.jsonArray?.firstOrNull()?.jsonObject?.get("moves")?.jsonArray
        if (moves != null) {
            moves.forEachIndexed { index, element ->
                val move = element.jsonObject
                val disabled = move["disabled"]?.jsonPrimitive?.booleanOrNull == true
                val pp = move["pp"]?.jsonPrimitive?.intOrNull ?: 1
                if (!disabled && pp > 0) return "move ${index + 1}"
            }
        }
        switchableSlots(requestJson).firstOrNull()?.let { return "switch ${it.first + 1}" }
        return "move 1"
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
     *   to a legal option if nothing matches, because sending *something* legal beats timing out
     */
    fun convertEngineChoiceToPS(
        engineChoice: String,
        requestJson: JsonObject,
    ): String {
        val choice = engineChoice.trim()

        if (choice.startsWith("switch")) {
            val target = choice.removePrefix("switch").trimStart(':', ' ').trim()
            return switchFor(target, requestJson) ?: defaultSwitch(requestJson)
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
     * The highest-scoring option the engine reports as a switch to a slot we may switch into.
     *
     * The engine names a switch by species, so [switchIndex] doubles as the test: an option is a
     * switch exactly when that species can legally come in right now.
     */
    private fun List<MoveResult>.bestSwitch(requestJson: JsonObject): MoveResult? =
        filter { switchIndex(it.moveChoice, requestJson) != null }
            .maxByOrNull { it.averageScore }

    /**
     * Team slots that could come in right now, as `index to species`, in team order.
     *
     * The one place switch legality is decided: the active Pokémon cannot replace itself and a
     * fainted one cannot come back, so both are dropped here. That makes the answer safe for a
     * normal-turn switch, a `forceSwitch` replacement and a team-preview lead, where nobody is
     * active yet.
     */
    private fun switchableSlots(requestJson: JsonObject): List<Pair<Int, String>> {
        val team = requestJson["side"]?.jsonObject?.get("pokemon")?.jsonArray ?: return emptyList()
        return team.mapIndexedNotNull { index, element ->
            val mon = element.jsonObject
            if (mon["active"]?.jsonPrimitive?.booleanOrNull == true) return@mapIndexedNotNull null
            // Fainted Pokémon are reported as `"0 fnt"`; everything else is `"hp/max"`.
            val condition = mon["condition"]?.jsonPrimitive?.content
            if (condition == null || condition.startsWith("0 ")) return@mapIndexedNotNull null
            val details = mon["details"]?.jsonPrimitive?.content ?: return@mapIndexedNotNull null
            index to details.substringBefore(",")
        }
    }

    /**
     * 0-based index of the team slot a species id names, if that slot can come in now.
     *
     * poke-engine identifies a switch by species id, while Showdown numbers team slots. The
     * request's `side.pokemon` array is in team order, so the index there is the number to send.
     * Nicknames are ignored: the species is `details` before the first comma.
     *
     * @return the index into `side.pokemon`, or `null` if unknown, active or fainted
     */
    private fun switchIndex(
        species: String,
        requestJson: JsonObject,
    ): Int? {
        val wanted = normalize(species)
        if (wanted.isEmpty()) return null
        return switchableSlots(requestJson).firstOrNull { normalize(it.second) == wanted }?.first
    }

    /** [switchIndex] formatted as a Showdown choice, or null when that slot cannot come in. */
    private fun switchFor(
        species: String,
        requestJson: JsonObject,
    ): String? = switchIndex(species, requestJson)?.let { "switch ${it + 1}" }

    /**
     * First slot that could legally be switched in, used when the search produced nothing.
     *
     * Showdown rejects `switch N` for the active slot or a fainted one, and a rejected choice
     * means a lost turn, so the fallback is computed from the request instead of guessed. It is
     * only wrong when nothing at all can come in, which means the battle is already lost.
     */
    private fun defaultSwitch(requestJson: JsonObject): String {
        switchableSlots(requestJson).firstOrNull()?.let { return "switch ${it.first + 1}" }
        LoggerConfigs.generalLogger.w { "No legal switch in the request; sending switch 1" }
        return "switch 1"
    }

    /**
     * Builds Showdown's team-preview choice: the lead first, then everyone else in team order.
     *
     * A full permutation is always accepted, whereas a bare `team <n>` relies on the server
     * filling in the rest, so the whole order is spelled out.
     *
     * @param leadIndex 0-based index to lead with, or null to keep team order untouched
     */
    private fun teamOrder(
        requestJson: JsonObject,
        leadIndex: Int?,
    ): String {
        val size = requestJson["side"]?.jsonObject?.get("pokemon")?.jsonArray?.size ?: 6
        val rest = (0 until size).filter { it != leadIndex }
        val order = if (leadIndex != null) listOf(leadIndex) + rest else rest
        return "team " + order.joinToString("") { (it + 1).toString() }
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
