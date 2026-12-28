package battle

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach
import kotlinx.coroutines.launch
import protocol.MessageDistributor

/**
 * Registry of live battle rooms, one [BattleHandler] per room.
 *
 * Discovery has two paths that must agree: the lobby reports battle rooms in `|updatesearch|`,
 * and the distributor sees the first `|init|battle|` frame. Both call [startBattle], which is
 * idempotent at the room level via the `roomId !in activeBattles` check and
 * [protocol.MessageDistributor.registerRoom]'s put-if-absent semantics.
 *
 * @param send forwards one command to the websocket
 * @param scope scope for handler loops and the registry-cleanup job
 */
class BattleManager(
    private val send: suspend (String) -> Unit,
    private val scope: CoroutineScope,
) {
    /** Room id to handler. Mutated only from the scope's coroutines. */
    private val activeBattles = mutableMapOf<String, BattleHandler>()

    /** Backing flow for [battleEnded]; extra buffer so an emit during cleanup never suspends. */
    private val _battleEnded = MutableSharedFlow<String>(extraBufferCapacity = 8)

    /** Room ids whose battle finished and were removed from the registry (used by [Ladder]). */
    val battleEnded: SharedFlow<String> = _battleEnded

    init {
        // Auto-spawn handlers for battle rooms the distributor discovers.
        // This is what makes the bot respond even if the lobby never announced the battle.
        MessageDistributor.newBattleRooms
            .onEach { roomId ->
                if (roomId !in activeBattles) {
                    startBattle(roomId)
                }
            }.launchIn(scope)
    }

    /**
     * Starts tracking a battle room and returns the handler that will process its messages.
     *
     * Idempotent: `|updatesearch|` and the distributor's auto-discovery can both report the
     * same room, and a repeated call returns the existing handler instead of failing.
     *
     * @param roomId The battle room identifier to track.
     * @return The handler tracking the room, newly created or already active.
     */
    fun startBattle(roomId: String): BattleHandler {
        val existing = activeBattles[roomId]
        if (existing != null) return existing

        val channel = MessageDistributor.registerRoom(roomId)
        val handler = BattleHandler(roomId, channel, send, scope)
        activeBattles[roomId] = handler
        // Clean up when the handler dies
        scope.launch {
            handler.job.join()
            activeBattles.remove(roomId)
            MessageDistributor.unregisterRoom(roomId)
            _battleEnded.emit(roomId)
        }

        return handler
    }

    /** Number of battle rooms currently tracked; 0 means the bot is free to search again. */
    fun activeBattleCount(): Int = activeBattles.size

    /**
     * Stops the handler for a single battle room if it is currently active.
     *
     * @param roomId The battle room identifier to stop.
     */
    fun stopBattle(roomId: String) {
        activeBattles[roomId]?.stop()
    }

    /**
     * Stops every active battle handler and clears the registry.
     */
    fun stopAll() {
        activeBattles.values.forEach { it.stop() }
        activeBattles.clear()
    }
}
