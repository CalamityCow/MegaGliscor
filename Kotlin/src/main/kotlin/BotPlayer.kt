/**
 * Credentials and connection details for the Showdown account the bot logs in as.
 *
 * A plain data holder: [protocol.PSInterface] reads these fields directly when it builds the
 * `/trn` login command, the login POST body and the `/avatar` command. Nothing validates them
 * here, so a missing value only surfaces as a failed login.
 *
 * @property user Showdown username, sent verbatim in `/trn` and in the login request's `name`.
 * @property password Account password; only ever sent to the login endpoint, never over chat.
 * @property avatar Avatar id sent with `/avatar` immediately after a successful login.
 * @property address WebSocket endpoint, e.g. `wss://sim3.psim.us/showdown/websocket`.
 */
class BotPlayer(
    var user: String,
    var password: String,
    var avatar: String,
    var address: String,
)
