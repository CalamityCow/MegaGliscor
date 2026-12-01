package protocol

/**
 * One websocket batch from Showdown, split into the two kinds that need different routing.
 *
 * Showdown sends newline-separated batches. A batch whose first line starts with `>` belongs to
 * a room (`>battle-gen9ou-1`); one without a `>` header is global (login, chat, lobby). The
 * router in [MessageDistributor] dispatches on this distinction.
 */
sealed class PSMessage {
    /** The original batch, newlines and all, kept for logging and debugging. */
    abstract val raw: String

    /**
     * A batch addressed to one room.
     *
     * @property roomId room name without the leading `>`, e.g. `battle-gen9ou-123456`
     * @property lines protocol lines only; the `>` header is removed
     * @property raw the unmodified batch
     */
    data class RoomMessage(
        val roomId: String,
        val lines: List<String>,
        override val raw: String,
    ) : PSMessage()

    /**
     * A batch with no room header: login, `|challstr|`, `|updatesearch|`, chat and PMs.
     *
     * @property lines every line in the batch, headers included
     * @property raw the unmodified batch
     */
    data class GlobalMessage(
        val lines: List<String>,
        override val raw: String,
    ) : PSMessage()
}

object PSParser {
    /**
     * PS sends batches separated by `\n`.
     * Room batches start with `>roomid`; global batches have no `>` prefix on the first line.
     *
     * Carriage returns are stripped because Showdown may send CRLF depending on the server.
     *
     * @param batch The raw websocket batch to parse.
     * @return The parsed PS message; never `null` (an empty batch yields an empty global message).
     */
    fun parse(batch: String): PSMessage {
        val lines = batch.split("\n").map { it.removeSuffix("\r") }
        val first = lines.firstOrNull()?.trim() ?: return PSMessage.GlobalMessage(emptyList(), batch)

        return if (first.startsWith(">")) {
            val roomId = first.removePrefix(">")
            PSMessage.RoomMessage(roomId, lines.drop(1), batch)
        } else {
            PSMessage.GlobalMessage(lines, batch)
        }
    }
}
