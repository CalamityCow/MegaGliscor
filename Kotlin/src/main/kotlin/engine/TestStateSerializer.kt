package engine

import kotlinx.serialization.json.Json
import kotlinx.serialization.json.jsonObject
import uniffi.poke_engine_ffi.debugRoundtripState
import uniffi.poke_engine_ffi.legalOptions
import uniffi.poke_engine_ffi.prepareState

/**
 * Debug utility for the state contract pipeline.
 *
 * Give it a `|request|` payload and (optionally) the protocol log for the battle so far; it
 * reports the simulator state, every value that had to be assumed, and the legal options
 * poke-engine sees. Useful for checking a converter change without playing a game.
 */
object TestStateSerializer {
    /**
     * Runs the whole client-side pipeline and prints each stage's result.
     *
     * Stages: `prepareState` (log + request -> contract -> engine string), a byte-comparison
     * round trip through `debugRoundtripState`, the legal option list, and a preview of how every
     * option maps back to a Showdown choice. A failure at a specific stage identifies which layer
     * is wrong without needing a battle.
     *
     * Side effects: writes the state string to `/tmp/poke_engine_state.txt`.
     *
     * @param requestJsonStr a `|request|` JSON payload
     * @param protocolLog the battle's raw protocol lines; empty means the tracker sees nothing, so
     *   only a request describing a full team can succeed
     */
    fun testRoundTrip(
        requestJsonStr: String,
        protocolLog: String = "",
    ) {
        println("=== Testing state contract pipeline ===")

        try {
            val prepared = prepareState(protocolLog, requestJsonStr)

            val pipelineError = prepared.error
            if (pipelineError != null) {
                println("✗ Pipeline rejected the state: $pipelineError")
                println("  (pass the battle's protocol lines to give the tracker something to work with)")
                return
            }

            println("✓ Built simulator state from the contract")
            println("  Declared assumptions: ${prepared.degraded.size}")
            prepared.degraded.forEach { println("    - $it") }
            println("  Contract JSON: ${prepared.contractJson.length} chars")

            val stateStr = prepared.pokeState
            java.io.File("/tmp/poke_engine_state.txt").writeText(stateStr)
            println("  State string: ${stateStr.length} chars (written to /tmp/poke_engine_state.txt)")

            val normalized = debugRoundtripState(stateStr)
            if (normalized == stateStr) {
                println("✓ poke-engine round-trip is byte-identical")
            } else {
                println("⚠ poke-engine normalized the state (semantics may still match)")
            }

            val options = legalOptions(stateStr)
            println("✓ Legal options, side one: ${options[0]}")

            // The engine's choice strings are not Showdown's choice grammar; print the mapping
            // so a mismatch is visible without playing a game.
            val requestObject = Json.parseToJsonElement(requestJsonStr).jsonObject
            println("✓ Choice mapping preview:")
            options[0].forEach { option ->
                val mapped = PokeEngineWrapper.convertEngineChoiceToPS(option, requestObject)
                println("    ${option.padEnd(22)} -> $mapped")
            }
        } catch (e: Exception) {
            println("✗ Error: ${e.message}")
            e.printStackTrace()
        }
    }
}
