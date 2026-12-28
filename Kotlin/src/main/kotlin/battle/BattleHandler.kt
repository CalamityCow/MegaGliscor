package battle

import config.LoggerConfigs
import engine.PokeEngineWrapper
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.channels.ReceiveChannel
import kotlinx.coroutines.launch
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.int
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive
import protocol.PSMessage

/**
 * Owns one Showdown battle room for its whole lifetime.
 *
 * The handler is deliberately thin: it forwards every protocol line to the Rust tracker and
 * only makes decisions when Showdown sends a `|request|`. It keeps no battle state of its own
 * beyond the raw log and the current request id, because the Rust contract rebuilds the state
 * from first principles on every turn (so a parsing change cannot leave the client's copy
 * silently out of sync).
 *
 * @param roomId battle room id, e.g. `battle-gen9ou-123456`
 * @param incoming buffered channel fed by [protocol.MessageDistributor]
 * @param send sends one raw websocket command; normally `WebsocketClient.sendMessage`
 * @param scope scope that owns the message loop and is cancelled when the battle ends
 */
class BattleHandler(
    val roomId: String,
    private val incoming: ReceiveChannel<PSMessage.RoomMessage>,
    private val send: suspend (String) -> Unit,
    scope: CoroutineScope,
) {
    /**
     * The `rqid` of the outstanding request, echoed back with our choice.
     *
     * Showdown tolerates a missing id, but including it prevents a stale choice (computed for an
     * older request) from being applied to a newer one. `null` until the first request.
     */
    private var rqid: Int? = null

    /**
     * Every protocol line seen in this room. Handed to the Rust state tracker on each decision,
     * so the contract is rebuilt from first principles rather than mutated in place.
     */
    private val protocolLog = StringBuilder()

    /** Latest `|turn|N`, used to label exported choice lines. */
    private var currentTurn = 0

    /** Choices the bot sent, in order; exported next to the protocol log when the battle ends. */
    private val decisions = mutableListOf<String>()

    /** Guards [exportLog] so the log is written once, whether the room ended or was cancelled. */
    private var exported = false

    /**
     * Protocol commands that carry no information this handler acts on.
     *
     * Showdown interleaves presentation and cosmetic messages (`-crit`, `-supereffective`,
     * `-anim`, terrain/weather banners) with state changes. They are already in [protocolLog]
     * for the Rust parser; listing them here only keeps the debug log quiet. A command that is
     * *not* listed and not handled is logged as `unknown`, which is how new protocol features
     * become visible instead of being silently dropped.
     */
    private val ignoredPrefixes =
        setOf(
            "gen",
            "tier",
            "rule",
            "t:",
            "teamsize",
            "start",
            "",
            "-damage",
            "-heal",
            "-status",
            "-curestatus",
            "-cureteam",
            "-boost",
            "-unboost",
            "-weather",
            "-fieldstart",
            "-fieldend",
            "-sidestart",
            "-sideend",
            "-crit",
            "-supereffective",
            "-resisted",
            "-immune",
            "-miss",
            "-fail",
            "-block",
            "-prepare",
            "-mustrecharge",
            "-hitcount",
            "-singlemove",
            "-singleturn",
            "-activate",
            "-end",
            "-start",
            "-ability",
            "-item",
            "-enditem",
            "-transform",
            "-mega",
            "-primal",
            "-burst",
            "-zpower",
            "-terastallize",
            "-hint",
            "upkeep",
            "replace",
            "-swapboost",
            "-invertboost",
            "-clearboost",
            "-copyboost",
            "-clearallboost",
            "-clearpositiveboost",
            "-endability",
        )

    /** The message loop consuming [incoming]; completes when the room ends or is stopped. */
    val job: Job =
        scope.launch {
            try {
                LoggerConfigs.generalLogger.i { "BattleHandler started for $roomId" }
                for (msg in incoming) {
                    processBatch(msg)
                }
            } catch (e: CancellationException) {
                LoggerConfigs.generalLogger.i { "BattleHandler cancelled for $roomId" }
                throw e
            } finally {
                exportLog()
                LoggerConfigs.generalLogger.i { "BattleHandler ended for $roomId" }
            }
        }

    /**
     * Handles one websocket batch for this room, line by line.
     *
     * The whole batch is appended to [protocolLog] before dispatch so the tracker sees the same
     * order Showdown produced, including lines this handler ignores.
     */
    private suspend fun processBatch(msg: PSMessage.RoomMessage) {
        for (line in msg.lines) {
            if (line.startsWith("|")) {
                protocolLog.append(line).append('\n')
            }
            val parts = line.split("|")
            if (parts.size < 2) {
                // Empty lines or non-protocol noise — ignore silently
                continue
            }

            when (val cmd = parts[1]) {
                "init" -> {
                    handleInit(parts)
                }

                "poke" -> {
                    handlePokeInit(parts)
                }

                "player" -> {
                    handlePlayer(parts)
                }

                "turn", "move", "switch", "drag", "request", "faint" -> {
                    handleBattleUpdate(parts)
                }

                "win", "tie", "expire", "deinit" -> {
                    handleBattleEnd(cmd)
                    return
                }

                else -> {
                    handleUnknown(cmd, line)
                }
            }
        }
    }

    /**
     * Logs a protocol command this handler does not dispatch on.
     *
     * Expected-but-irrelevant commands are debug-level; anything else is a warning because it
     * may represent state the Rust tracker also misses (check `meta.unparsed` when one appears).
     */
    private fun handleUnknown(
        cmd: String,
        line: String,
    ) {
        if (cmd in ignoredPrefixes) {
            config.LoggerConfigs.websocketLogger.d { "[$roomId] ignored: $cmd" }
        } else {
            LoggerConfigs.websocketLogger.w { "[$roomId] unknown protocol: $line" }
        }
    }

    /**
     * Handles `|init|battle`: the first frame of a battle room.
     *
     * Only logged. Room registration happens in [protocol.MessageDistributor] (which reacts to
     * this same line) so that no frame is lost while a handler is being created.
     */
    private suspend fun handleInit(parts: List<String>) {
        val type = parts.getOrNull(2) ?: "unknown"
        LoggerConfigs.battleLogger.i { "Battle $roomId initialized (type: $type)" }
    }

    /**
     * Handles `|poke|`: team-preview roster entry. The Rust tracker records the species here.
     *
     * @param parts split protocol line; `parts[2]` is the player id, `parts[3]` the details
     *   string (`"Gliscor, L50, M"`)
     */
    private fun handlePokeInit(parts: List<String>) {
        val player = parts.getOrNull(2) ?: "unknown"
        val mon = parts.getOrNull(3) ?: "unknown"
        val item = parts.getOrNull(4) ?: "unknown"
        LoggerConfigs.battleLogger.i { "[$roomId] Adding Pokemon $mon, $item, for $player" }
    }

    /** Handles `|player|`: maps a seat (`p1`/`p2`) to a display name. */
    private fun handlePlayer(parts: List<String>) {
        val slot = parts.getOrNull(2) ?: return
        val name = parts.getOrNull(3) ?: return
        LoggerConfigs.battleLogger.i { "Battle $roomId — $slot = $name" }
    }

    /** Re-dispatches the state-bearing commands that share the `|cmd|` shell. */
    private suspend fun handleBattleUpdate(parts: List<String>) {
        when (val action = parts.getOrNull(1) ?: return) {
            "turn" -> {
                handleTurn(parts)
            }

            "move" -> {
                handleMove(parts)
            }

            "switch", "drag" -> {
                handleSwitch(parts)
            }

            "request" -> {
                handleRequest(parts)
            }

            "faint" -> {
                handleFaint(parts)
            }
        }
    }

    /** Handles `|turn|N`. The Rust tracker also consumes this from the log. */
    private fun handleTurn(parts: List<String>) {
        val turn = parts.getOrNull(2)?.toIntOrNull() ?: return
        currentTurn = turn
        LoggerConfigs.battleLogger.i { "Battle $roomId — Turn $turn" }
    }

    /**
     * Handles `|move|`: an executed move. This is also how the tracker learns an opponent's set.
     *
     * @param parts `parts[2]` is `p1a: Nickname`, `parts[3]` the move name
     */
    private fun handleMove(parts: List<String>) {
        val pokemon = parts.getOrNull(2) ?: return
        val move = parts.getOrNull(3) ?: return
        LoggerConfigs.battleLogger.i { "Battle $roomId — $pokemon used $move" }
    }

    /**
     * Handles `|switch|` and `|drag|` (and the client-side `|replace|` shape).
     *
     * @param parts `parts[2]` is `p1a: Nickname`, `parts[3]` the details string including level
     */
    private fun handleSwitch(parts: List<String>) {
        val pokemon = parts.getOrNull(2) ?: return
        val details = parts.getOrNull(3) ?: return
        LoggerConfigs.battleLogger.i { "Battle $roomId — $pokemon switched in ($details)" }
    }

    /** Handles `|faint|`: the tracker sets that slot's HP to zero. */
    private fun handleFaint(parts: List<String>) {
        val pokemon = parts.getOrNull(2) ?: return
        LoggerConfigs.battleLogger.i { "Battle $roomId — $pokemon fainted" }
    }

    /**
     * Handles `|request|`, the only message that asks the bot to act.
     *
     * The request JSON is the authoritative description of *our* side (real stats, PP, item,
     * ability, disabled moves) and is passed untouched to Rust, which overlays it on the
     * protocol-derived state. Four shapes occur:
     *
     * - empty payload — we are waiting on the opponent, nothing to send;
     * - `wait: true` — same, but explicitly flagged;
     * - `teamPreview: true` — choose a lead (engine-ranked, order left in team order);
     * - `forceSwitch` — replace a fainted active (engine-ranked, always a legal slot);
     * - `active` — a normal move request (the only engine-driven decision).
     */
    private suspend fun handleRequest(parts: List<String>) {
        val jsonStr = parts.getOrNull(2)

        // Empty request = "wait for opponent", clear state
        if (jsonStr.isNullOrBlank()) {
            LoggerConfigs.battleLogger.d { "Battle $roomId — empty request (waiting)" }
            return
        }

        val request = Json.parseToJsonElement(jsonStr).jsonObject
        rqid = request["rqid"]?.jsonPrimitive?.int

        val wait = request["wait"]?.jsonPrimitive?.boolean == true
        if (wait) {
            LoggerConfigs.battleLogger.i { "Battle $roomId — waiting for opponent" }
            return
        }

        val teamPreview = request["teamPreview"]?.jsonPrimitive?.boolean == true
        val forceSwitch = request["forceSwitch"]?.jsonArray
        val active = request["active"]?.jsonArray

        when {
            teamPreview -> {
                LoggerConfigs.battleLogger.i { "Battle $roomId — team preview" }
                // Same search as a turn: the contract's `team_preview` flag makes the engine's
                // root options the six leads instead of moves.
                sendChoice(PokeEngineWrapper.getBestLead(protocolLog.toString(), request))
            }

            forceSwitch != null -> {
                LoggerConfigs.battleLogger.i { "Battle $roomId — force switch required" }
                // The contract sets our side's `force_switch`, which is what makes poke-engine
                // offer switches; the wrapper guarantees the answer is a legal slot.
                sendChoice(PokeEngineWrapper.getBestSwitch(protocolLog.toString(), request))
            }

            active != null -> {
                LoggerConfigs.battleLogger.i { "Battle $roomId — move request (${active.size} active)" }
                // Use poke-engine MCTS to find the best move
                // The whole protocol log is replayed in Rust: the request carries only our side.
                val bestChoice =
                    PokeEngineWrapper.getBestMove(protocolLog.toString(), request)
                if (bestChoice != null) {
                    sendChoice(bestChoice)
                } else {
                    val fallback = PokeEngineWrapper.fallbackMove(request)
                    LoggerConfigs.battleLogger.w { "Engine failed to find best move, using request fallback: $fallback" }
                    sendChoice(fallback)
                }
            }

            else -> {
                LoggerConfigs.websocketLogger.w { "Battle $roomId — unrecognized request: $jsonStr" }
            }
        }
    }

    /**
     * Sends a choice to Showdown as `roomid|/choose <choice>|rqid`.
     *
     * The room id prefix is required: it tells the server which battle the command is for.
     * `rqid` is appended when known so a delayed answer cannot be applied to the next request.
     */
    private suspend fun sendChoice(choice: String) {
        val id = rqid?.toString() ?: ""
        // PS accepts: roomid|/choose move 1
        // The rqid is optional but good practice.
        val payload =
            if (id.isNotEmpty()) {
                "$roomId|/choose $choice|$id"
            } else {
                "$roomId|/choose $choice"
            }
        send(payload)
        decisions.add("# turn $currentTurn — sent: $choice (rqid=$rqid)")
        LoggerConfigs.battleLogger.i { "Battle $roomId — sent: $choice (rqid=$rqid)" }
    }

    /** Logs the end reason, exports the battle log, and cancels this room's loop; [BattleManager] then unregisters it. */
    private suspend fun handleBattleEnd(reason: String) {
        LoggerConfigs.battleLogger.i { "Battle $roomId ended ($reason)" }
        exportLog()
        job.cancel()
    }

    /** Writes the protocol log and sent choices to disk once. Failures are logged, never thrown. */
    private fun exportLog() {
        if (exported) return
        exported = true
        try {
            val files = BattleLogExport.export(roomId, protocolLog.toString(), decisions.toList())
            LoggerConfigs.generalLogger.i { "Exported battle log: ${files.joinToString(", ") { it.absolutePath }}" }
        } catch (e: Exception) {
            LoggerConfigs.generalLogger.w(e) { "Could not export battle log for $roomId" }
        }
    }

    /** Cancels the message loop. Idempotent; safe to call from shutdown or a battle end. */
    fun stop() {
        job.cancel()
    }
}
