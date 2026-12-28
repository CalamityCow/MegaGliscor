package battle

import config.Config
import java.io.File

/**
 * Writes a finished battle to disk so it can be shared for debugging.
 *
 * Two files per battle, both named after the room id:
 * - `<roomId>.txt`: the raw Showdown protocol lines, in order (the battle transcript);
 * - `<roomId>.choices.txt`: the choices the bot sent, one per line with turn and rqid.
 *
 * The protocol file keeps the `|request|` lines too, so the requests that drove each decision
 * are in the same file as the server's answers.
 */
object BattleLogExport {
    /**
     * Writes both files into [Config.battleLogDir], creating the directory when needed.
     *
     * @return the files written, or throws on I/O failure (the caller logs it)
     */
    fun export(roomId: String, protocolLog: String, choices: List<String>): List<File> {
        val dir = File(Config.battleLogDir)
        dir.mkdirs()

        val battleFile = File(dir, "$roomId.txt")
        battleFile.writeText(protocolLog)

        val choiceFile = File(dir, "$roomId.choices.txt")
        choiceFile.writeText(
            buildString {
                appendLine("# $roomId — choices sent by the bot")
                choices.forEach { appendLine(it) }
            },
        )
        return listOf(battleFile, choiceFile)
    }
}
