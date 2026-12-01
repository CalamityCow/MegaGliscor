package protocol

import config.LoggerConfigs
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.launchIn
import kotlinx.coroutines.flow.onEach
import java.util.concurrent.ConcurrentHashMap

/**
 * Fan-out from the single websocket stream to per-room channels and global listeners.
 *
 * There is exactly one socket, but many consumers: one [battle.BattleHandler] per battle room,
 * plus [lobby.LobbyHandler] and the login flow for global traffic. This object keeps that routing
 * in one place and, importantly, registers a battle room on the *first* frame it sees, so the
 * `|init|battle` line that creates the room is never dropped.
 *
 * All maps are concurrent because routing runs on the websocket's IO dispatcher while rooms are
 * registered from the main coroutine.
 */
object MessageDistributor {
    /** Room id to its buffered channel. A channel exists once the room is registered. */
    private val roomChannels = ConcurrentHashMap<String, Channel<PSMessage.RoomMessage>>()

    /** Backing flow for [globalMessages]; replay 0 because login only cares about new frames. */
    private val _globalMessages =
        MutableSharedFlow<PSMessage.GlobalMessage>(
            replay = 0,
            extraBufferCapacity = 100,
        )
    /** Read-only view of global batches; collectors must be active before login starts. */
    val globalMessages: SharedFlow<PSMessage.GlobalMessage> = _globalMessages

    /** Emitted when we auto-discover a battle room we haven't registered yet. */
    private val _newBattleRooms =
        MutableSharedFlow<String>(
            replay = 0,
            extraBufferCapacity = 10,
        )
    /** Room ids discovered from the socket itself, for [battle.BattleManager]'s auto-spawn. */
    val newBattleRooms: SharedFlow<String> = _newBattleRooms

    /** Guards [start] so two callers cannot install two routing collectors. */
    private var started = false

    /**
     * Starts consuming websocket batches and routes them to room or global listeners.
     *
     * @param scope The coroutine scope used to collect websocket messages.
     */
    fun start(scope: CoroutineScope) {
        if (started) return
        started = true

        WebsocketClient.messages
            .onEach { rawBatch ->
                when (val msg = PSParser.parse(rawBatch)) {
                    is PSMessage.RoomMessage -> routeToRoom(msg)
                    is PSMessage.GlobalMessage -> _globalMessages.emit(msg)
                }
            }.launchIn(scope)
    }

    /**
     * Sends a room message to the registered channel, auto-registering battle rooms when the
     * first init batch arrives.
     *
     * @param msg The room message to route.
     */
    private suspend fun routeToRoom(msg: PSMessage.RoomMessage) {
        val channel = roomChannels[msg.roomId]
        if (channel != null) {
            channel.send(msg)
            return
        }

        // Auto-register battle rooms on first sight
        if (msg.roomId.startsWith("battle-") && msg.lines.any { it.startsWith("|init|battle") }) {
            val newChannel = registerRoom(msg.roomId)
            newChannel.send(msg)
            _newBattleRooms.emit(msg.roomId)
            LoggerConfigs.websocketLogger.i { "Auto-registered battle room ${msg.roomId}" }
            return
        }

        LoggerConfigs.websocketLogger.w { "No handler for room ${msg.roomId}" }
    }

    /**
     * Registers a room so future battle messages can be delivered to its channel.
     *
     * Put-if-absent rather than `get`-then-`put`: the lobby path and the auto-discovery path can
     * race for the same room, and two channels would split that battle's messages between two
     * handlers. The loser's channel is closed so it cannot leak.
     *
     * @param roomId The room identifier to register.
     * @return The channel associated with the room.
     */
    fun registerRoom(roomId: String): Channel<PSMessage.RoomMessage> {
        val newChannel = Channel<PSMessage.RoomMessage>(capacity = Channel.BUFFERED)
        val existing = roomChannels.putIfAbsent(roomId, newChannel)
        return if (existing != null) {
            newChannel.close() // don't leak it
            existing
        } else {
            newChannel
        }
    }

    /**
     * Unregisters a room and closes its message channel.
     *
     * @param roomId The room identifier to unregister.
     */
    fun unregisterRoom(roomId: String) {
        roomChannels.remove(roomId)?.close()
    }
}
