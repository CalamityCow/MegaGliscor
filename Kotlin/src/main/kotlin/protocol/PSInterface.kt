package protocol

import BotPlayer
import config.LoggerConfigs
import io.ktor.http.Parameters
import kotlinx.coroutines.flow.first
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.boolean
import kotlinx.serialization.json.jsonObject
import kotlinx.serialization.json.jsonPrimitive

/**
 * Thin command layer over the Showdown websocket protocol.
 *
 * Login is the only multi-step flow: the server pushes `|challstr|`, we POST it with the
 * account credentials to the login API, and the returned assertion is sent back in `/trn`.
 * Everything else is a single `|/command` line.
 *
 * All functions suspend because they either write to the socket or wait for a global message.
 */
object PSInterface {
    /**
     * Connects to the server, logs in, and authenticates the current player session.
     *
     * Note that this calls `WebsocketClient.connect()` itself; `main` also connects first so
     * that [MessageDistributor] is already routing before the `challstr` arrives. Reconnecting
     * here is harmless because the session assignment is overwritten, but it is what makes this
     * function usable on its own.
     *
     * @param player The player credentials and connection details.
     */
    suspend fun connectAndLogin(player: BotPlayer) {
        WebsocketClient.setAddress(player.address)
        WebsocketClient.connect()
        // A local Showdown server runs with --no-security, so it takes `/trn name,0,` with no
        // token. Only the public server needs the login POST to play.pokemonshowdown.com.
        val local =
            player.address.startsWith("ws://localhost") || player.address.startsWith("ws://127.0.0.1")
        val assertion = if (local) "" else getAssertion(player, returnChallstr())
        WebsocketClient.sendMessage("|/trn ${player.user},0,$assertion")
        LoggerConfigs.websocketLogger.i { "Successfully logged in as ${player.user}" }
    }

    /**
     * Waits for the first challenge string sent by the server and returns it in login format.
     *
     * @return The parsed challenge string in login format.
     */
    /**
     * Blocks until a `|challstr|` line arrives and returns it as `id|challenge`.
     *
     * The `first {}` is the ordering guarantee: the login POST needs the full string, and the
     * server sends it exactly once per connection.
     *
     * @throws NoSuchElementException if the server never sends one (bad endpoint or a proxy
     *   that strips the frame)
     */
    suspend fun returnChallstr(): String {
        val message =
            MessageDistributor.globalMessages.first { msg ->
                msg.lines.any { line ->
                    val split = line.split("|")
                    split.size >= 4 && split[1] == "challstr"
                }
            }
        val line = message.lines.first { it.startsWith("|challstr|") }
        val split = line.split("|")
        return "${split[2]}|${split[3]}"
    }

    /**
     * One-shot helper for global messages (challenges, popups, etc.).
     *
     * @param predicate The condition the global message must satisfy.
     * @return The first matching global message.
     */
    suspend inline fun waitForGlobal(crossinline predicate: (PSMessage.GlobalMessage) -> Boolean): PSMessage.GlobalMessage =
        MessageDistributor.globalMessages.first { predicate(it) }

    /**
     * Exchanges the challenge string for a login assertion used to authenticate the session.
     *
     * @param player The player credentials used for login.
     * @param challstr The server-issued challenge string.
     * @return The assertion returned by the login endpoint.
     */
    suspend fun getAssertion(
        player: BotPlayer,
        challstr: String,
    ): String {
        val response =
            WebsocketClient.httpPost(
                Parameters.build {
                    append("name", player.user)
                    append("pass", player.password)
                    append("challstr", challstr)
                },
                "https://play.pokemonshowdown.com/api/login",
            )
        val json = response.removePrefix("]")
        val parsed = Json.parseToJsonElement(json).jsonObject

        val success = parsed["actionsuccess"]?.jsonPrimitive?.boolean ?: false
        LoggerConfigs.websocketLogger.i { "Login response: $json" }
        if (!success) error("Login failed: ${parsed["message"]}")
        return parsed["assertion"]?.jsonPrimitive?.content
            ?: error("Assertion not found in response")
    }

    /**
     * Sends the avatar selection command for the current player.
     *
     * @param player The player whose avatar should be set.
     */
    suspend fun setAvatar(player: BotPlayer) {
        WebsocketClient.sendMessage("|/avatar ${player.avatar}")
    }

    /**
     * Requests matchmaking for the given format.
     *
     * @param format The battle format to search for.
     */
    suspend fun searchBattle(format: String) {
        WebsocketClient.sendMessage("|/search $format")
    }

    /**
     * Sends a battle challenge to another player.
     *
     * @param username The target player's username.
     * @param format The battle format to challenge them in.
     */
    suspend fun sendChallenge(
        username: String,
        format: String,
    ) {
        WebsocketClient.sendMessage("|/challenge $username, $format")
    }

    /**
     * Accepts an incoming battle challenge from the specified user.
     *
     * @param username The username of the player who challenged us.
     */
    suspend fun acceptChallenge(username: String) {
        WebsocketClient.sendMessage("|/accept $username")
    }

    /**
     * Sets the team to be used based on the packed-string format
     *
     * @param teamString The packed-string representing the team to be used
     */
    suspend fun setTeam(teamString: String) {
        WebsocketClient.sendMessage("|/utm $teamString")
    }
}
