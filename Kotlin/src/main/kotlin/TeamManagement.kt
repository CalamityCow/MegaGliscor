import java.io.File

/**
 * Converts human-readable pokepaste text into the packed team string Showdown's `/utm` expects.
 *
 * A pokepaste block looks like:
 * ```
 * Gliscor @ Toxic Orb
 * Ability: Poison Heal
 * EVs: 244 HP / 8 Def / 252 Spe
 * Jolly Nature
 * - Earthquake
 * ```
 * The packed form is pipe-delimited (`nickname|species|item|ability|moves|nature|evs|gender|ivs|...`)
 * with each Pokémon terminated by `]`. Showdown silently rejects a malformed packed team, which
 * makes this converter worth testing in isolation.
 */
object TeamManagement {
    /** Canonical stat order used by both the paste parser and the packed EV/IV fields. */
    private val STAT_ORDER = listOf("HP", "Atk", "Def", "SpA", "SpD", "Spe")

    /**
     * The first line of a paste block, split into its parts.
     *
     * @property nickname Display name; empty for an unnamed Pokémon.
     * @property species Actual species name (`""` when the display name *is* the species).
     * @property item Item id, already normalised, or `""` when no `@ item` was given.
     * @property gender `"M"`/`"F"`, or `""` when the paste does not specify one.
     */
    private data class NameInfo(
        val nickname: String,
        val species: String,
        val item: String,
        val gender: String,
    )

    /** One fully parsed Pokémon, ready to be packed. */
    private data class PokemonSet(
        val nickname: String,
        val species: String,
        val item: String,
        val ability: String,
        val moves: List<String>,
        val nature: String,
        val evs: Map<String, Int>,
        val gender: String,
        val ivs: Map<String, Int>,
        val teraType: String,
    )

    /**
     * Converts a whole pokepaste document to a packed team string.
     *
     * Blocks are separated by blank lines; the trailing `]` that [PokemonSet.toPackedString]
     * appends per Pokémon is stripped from the final result because `/utm` takes the team as one
     * string without a terminator.
     *
     * @param content the raw pokepaste text, one block per Pokémon
     * @return the packed team string suitable for `|/utm`
     */
    fun pokepasteToPackedString(content: String): String {
        val blocks =
            content
                .replace("\r\n", "\n")
                .split(Regex("\n[ \t]*\n"))
                .map { it.trim() }
                .filter { it.isNotEmpty() }

        return (
            blocks
                .joinToString("") { block ->
                    parseBlock(block).toPackedString()
                }
        ).removeSuffix("]")
    }

    /**
     * Reads a pokepaste from the JVM classpath and packs it.
     *
     * Tries the absolute classpath first, then the thread context classloader, because Gradle's
     * run task and a packaged jar resolve resources differently.
     *
     * @param resourcePath classpath path, with or without a leading `/`
     * @return the packed team string
     * @throws IllegalStateException when the resource does not exist
     */
    fun pokepasteToPackedStringFromResource(resourcePath: String): String {
        val path = resourcePath.removePrefix("/")
        val stream =
            this::class.java.getResourceAsStream("/$path")
                ?: Thread.currentThread().contextClassLoader.getResourceAsStream(path)
                ?: error("Resource not found: $resourcePath")
        val content = stream.bufferedReader().use { it.readText() }
        return pokepasteToPackedString(content)
    }

    /**
     * Picks one random pokepaste file from a plain folder and packs it for `/utm`.
     *
     * Hidden files are ignored. Returns `null` when the folder is missing or has no files, so
     * callers can fall back to a fixed team.
     *
     * @param dirPath filesystem path of the folder with one pokepaste per file
     * @return `(file name, packed team)` for the chosen file, or `null`
     */
    fun randomPackedTeamFromDirectory(dirPath: String): Pair<String, String>? {
        val files =
            File(dirPath).listFiles { file -> file.isFile && !file.name.startsWith(".") }?.toList()
                ?: return null
        if (files.isEmpty()) return null
        val chosen = files.random()
        return chosen.name to pokepasteToPackedString(chosen.readText())
    }

    /**
     * Parses one Pokémon block (first line plus the remaining detail lines).
     *
     * @param block the block's non-empty, trimmed lines joined by `\n`
     */
    private fun parseBlock(block: String): PokemonSet {
        val lines = block.lines().map { it.trim() }.filter { it.isNotEmpty() }
        val nameInfo = parseFirstLine(lines.firstOrNull() ?: "")
        val details = parseDetails(lines.drop(1))
        return PokemonSet(
            nickname = nameInfo.nickname,
            species = nameInfo.species,
            item = nameInfo.item,
            gender = nameInfo.gender,
            ability = details.ability,
            nature = details.nature,
            teraType = details.teraType,
            evs = details.evs,
            ivs = details.ivs,
            moves = details.moves,
        )
    }

    /**
     * Parses `Nickname (Species) (F) @ Item` into its components.
     *
     * The item is separated by the *last* `" @ "`, so a nickname containing an `@` still parses.
     * Gender and species annotations are optional and stripped right-to-left.
     */
    private fun parseFirstLine(line: String): NameInfo {
        val atIndex = line.lastIndexOf(" @ ")
        val namePart = if (atIndex >= 0) line.substring(0, atIndex).trim() else line
        val item = if (atIndex >= 0) normalizeId(line.substring(atIndex + 3)) else ""

        val (nameWithoutGender, gender) = extractGender(namePart)
        val (nickname, species) = extractNicknameAndSpecies(nameWithoutGender)

        return NameInfo(nickname, species, item, gender)
    }

    /**
     * Strips a trailing `(M)`/`(F)` marker.
     *
     * @return the name without the marker, and the marker itself (`""` when absent)
     */
    private fun extractGender(namePart: String): Pair<String, String> {
        val match = Regex("""(.+) \((M|F)\)$""").find(namePart)
        return if (match != null) {
            match.groupValues[1].trim() to match.groupValues[2]
        } else {
            namePart to ""
        }
    }

    /**
     * Splits `Nickname (Species)` into its two names.
     *
     * If the parenthesised name equals the nickname (Showdown writes `Gliscor (Gliscor)` for an
     * unnamed Pokémon in some exports), the species is treated as absent so the packed form does
     * not repeat it.
     *
     * @return `(nickname, species)`, with `""` for whichever part was not written
     */
    private fun extractNicknameAndSpecies(name: String): Pair<String, String> {
        val match = Regex("""(.+) \((.+)\)$""").find(name)
        return if (match != null) {
            val nickname = match.groupValues[1].trim()
            val species = match.groupValues[2].trim()
            if (species.equals(nickname, ignoreCase = true)) nickname to "" else nickname to species
        } else {
            name to ""
        }
    }

    /** The optional detail lines of a paste block, with Showdown's defaults filled in. */
    private data class Details(
        val ability: String = "",
        val nature: String = "",
        val teraType: String = "",
        val evs: Map<String, Int> = STAT_ORDER.associateWith { 0 },
        val ivs: Map<String, Int> = STAT_ORDER.associateWith { 31 },
        val moves: List<String> = emptyList(),
    )

    /**
     * Parses ability, Tera type, EVs, IVs, nature and moves from a block's body.
     *
     * Defaults match Showdown's: 0 EVs, 31 IVs, no nature (the server then picks a neutral
     * one). Lines are matched by prefix, so unrecognised lines (level, shiny, happiness) are
     * ignored rather than failing the parse.
     */
    private fun parseDetails(lines: List<String>): Details {
        val evs = STAT_ORDER.associateWith { 0 }.toMutableMap()
        val ivs = STAT_ORDER.associateWith { 31 }.toMutableMap()
        val moves = mutableListOf<String>()
        var ability = ""
        var nature = ""
        var teraType = ""

        for (line in lines) {
            when {
                line.startsWith("Ability: ") -> ability = normalizeId(line.removePrefix("Ability: "))
                line.startsWith("Tera Type: ") -> teraType = normalizeId(line.removePrefix("Tera Type: "))
                line.startsWith("EVs: ") -> parseStats(line.removePrefix("EVs: "), evs, 0)
                line.startsWith("IVs: ") -> parseStats(line.removePrefix("IVs: "), ivs, 31)
                line.endsWith(" Nature") -> nature = line.removeSuffix(" Nature").trim()
                line.startsWith("- ") -> moves.add(normalizeMove(line.removePrefix("- ")))
            }
        }

        return Details(ability, nature, teraType, evs, ivs, moves)
    }

    /**
     * Parses `"244 HP / 8 Def / 252 Spe"` into `target`.
     *
     * @param statText the slash-separated stat list, without the `EVs: `/`IVs: ` prefix
     * @param target map to write into; keys are from [STAT_ORDER]
     * @param defaultValue value to use if a number fails to parse
     */
    private fun parseStats(
        statText: String,
        target: MutableMap<String, Int>,
        defaultValue: Int,
    ) {
        statText.split("/").map { it.trim() }.forEach { stat ->
            val spaceIndex = stat.indexOf(' ')
            if (spaceIndex > 0) {
                val value = stat.substring(0, spaceIndex).trim().toIntOrNull() ?: defaultValue
                val statName = stat.substring(spaceIndex + 1).trim()
                if (statName in STAT_ORDER) {
                    target[statName] = value
                }
            }
        }
    }

    /** Lowercases and strips spaces/hyphens/apostrophes — Showdown ID format */
    private fun normalizeId(text: String): String =
        text
            .trim()
            .lowercase()
            .replace(" ", "")
            .replace("-", "")
            .replace("'", "")

    /** Moves use the same id alphabet as items and abilities in Showdown's packed format. */
    private fun normalizeMove(move: String): String =
        move
            .trim()
            .lowercase()
            .replace(" ", "")
            .replace("-", "")
            .replace("'", "")

    /**
     * Packs this set into Showdown's `|`-delimited form, terminated by `]`.
     *
     * Field order is fixed by the protocol: nickname, species, item, ability, moves, nature,
     * EVs, gender, IVs, then three legacy fields (Shiny, level, Tera type as a leading-comma
     * field). Empty EV/IV fields mean "use the default", which is why [formatStats] elides them.
     */
    private fun PokemonSet.toPackedString(): String {
        val evString = formatStats(evs, defaultValue = 0, omitValue = 0)
        val ivString = formatStats(ivs, defaultValue = 31, omitValue = 31)
        val movesString = moves.joinToString(",")
        val lastField = if (teraType.isNotEmpty()) ",,,,,$teraType" else ""

        val parts =
            listOf(
                nickname,
                species,
                item,
                ability,
                movesString,
                nature,
                evString,
                gender,
                ivString,
                "",
                "",
                lastField,
            )
        return parts.joinToString("|") + "]"
    }

    /**
     * Formats an EV/IV map as a comma-separated list in [STAT_ORDER].
     *
     * Values equal to [omitValue] become empty strings so the server applies its default, and a
     * fully-default spread becomes `""` rather than six commas.
     */
    private fun formatStats(
        stats: Map<String, Int>,
        defaultValue: Int,
        omitValue: Int,
    ): String {
        val values = STAT_ORDER.map { stats[it] ?: defaultValue }
        return if (values.all { it == omitValue }) {
            ""
        } else {
            values.joinToString(",") { if (it == omitValue) "" else it.toString() }
        }
    }
}
