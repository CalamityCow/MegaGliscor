@file:Suppress("ktlint:standard:no-wildcard-imports")

import TeamManagement.pokepasteToPackedStringFromResource
import battle.BattleManager
import battle.Ladder
import config.Config
import config.LoggerConfigs
import config.LoggerConfigs.generalLogger
import kotlinx.coroutines.*
import lobby.LobbyHandler
import protocol.MessageDistributor
import protocol.PSInterface.connectAndLogin
import protocol.PSInterface.sendChallenge
import protocol.PSInterface.setAvatar
import protocol.PSInterface.setTeam
import protocol.WebsocketClient
import protocol.WebsocketClient.close
import config.RepoPaths

/**
 * Process entry point: load the native engine, connect, log in and start fighting.
 *
 * Startup is strictly ordered, and each step depends on the previous one having completed:
 *
 * 1. load `libpoke_engine_ffi` (UniFFI exports are unusable until this succeeds),
 * 2. open the raw websocket and start [MessageDistributor] so no frame is missed,
 * 3. log in and set the avatar (needs the `challstr` that step 2 routes),
 * 4. start [BattleManager] and the lobby listener (needs the routed global messages),
 * 5. upload a team for formats that require one,
 * 6. issue a challenge or ladder search, then idle forever.
 *
 * The shutdown hook closes the websocket; there is no other lifecycle management.
 */
fun main(): Unit =
    runBlocking(SupervisorJob()) {
        Runtime.getRuntime().addShutdownHook(
            Thread {
                generalLogger.i("Application shutting down.")
                runBlocking { close() }
            },
        )

        // JNA looks up the library by name; System.load below loads it eagerly so a missing or
        // stale build fails here, with a clear path, instead of on the first MCTS call.
        // The path comes from RepoPaths: POKE_ENGINE_LIB, MG_REPO_ROOT, or the OS default name.
        val engineLib = RepoPaths.engineLib
        System.setProperty("jna.library.path", engineLib.parent)
        System.load(engineLib.absolutePath)

        val engineBot =
            BotPlayer(
                Config.username,
                Config.password,
                Config.avatar,
                Config.address,
            )

        // 1. Connect raw websocket
        WebsocketClient.setAddress(engineBot.address)
        WebsocketClient.connect()

        // 2. Start parsing & routing messages
        MessageDistributor.start(this)

        // 3. Login
        connectAndLogin(engineBot)
        setAvatar(engineBot)

        // 4. Start battle manager & lobby handler
        // BattleManager discovers rooms from both `|updatesearch|` (lobby) and the first
        // `|init|battle` frame (distributor), so it is safe to start after login.
        val battleManager =
            BattleManager(
                send = { msg -> WebsocketClient.sendMessage(msg) },
                scope = this,
            )

        LobbyHandler(battleManager, this).start()

        // 5. Set team. Self-play (PS_OPPONENT set) picks a random team from the training
        //    teams folder; ladder and an empty folder use the fixed blimbal team.
        val trainingTeam =
            if (Config.opponent != null) {
                TeamManagement.randomPackedTeamFromDirectory(Config.trainingTeamsDir)
            } else {
                null
            }
        val team = trainingTeam?.second ?: pokepasteToPackedStringFromResource("/gen9teams/blimbal")
        LoggerConfigs.generalLogger.i {
            if (trainingTeam != null) {
                "Setting team from trainingteams/${trainingTeam.first}: $team"
            } else {
                "Setting team: $team"
            }
        }
        setTeam(team)

//        setTeam(
//            "Kyurem||leftovers|pressure|substitute,earthpower,freezedry,protect|Timid|52,,,204,,252||,0,,,,|||,,,,,ground]Corviknight||rockyhelmet|pressure|defog,bravebird,roost,uturn|Impish|248,,252,,8,|||||,,,,,dragon]Ting-Lu||leftovers|vesselofruin|earthquake,payback,rest,sleeptalk|Careful|252,,4,,252,|||||,,,,,water]Dondozo||leftovers|unaware|curse,waterfall,bodypress,rest|Careful|248,,8,,252,|||||,,,,,dark]Slowking-Galar||shucaberry|regenerator|futuresight,sludgebomb,icebeam,chillyreception|Relaxed|252,,252,,4,||,0,,,,0|||,,,,,water]Cinderace||heavydutyboots|blaze|pyroball,willowisp,uturn,courtchange|Jolly|232,24,,,,252|||||,,,,,flying",
//        )

        // 6. Do battle stuffs
        // `PS_OPPONENT` set → one direct challenge (no ladder rating at stake, known opponent).
        // Unset → ladder: search the format, and search again after every battle.
        val opponent = Config.opponent
        if (opponent != null) {
            if (System.getProperty("mgselfplay") != null) {
                // Self-play: Foul Play sends the challenge and LobbyHandler accepts it. Do not
                // challenge back: two crossed challenges can stall the battle start.
                LoggerConfigs.generalLogger.i { "Waiting for challenge from $opponent in ${Config.battleFormat}" }
            } else {
                LoggerConfigs.generalLogger.i { "Challenging $opponent in ${Config.battleFormat}" }
                sendChallenge(opponent, Config.battleFormat)
            }
        } else {
            Ladder(Config.battleFormat, battleManager, this).start()
        }

        awaitCancellation()
    }
