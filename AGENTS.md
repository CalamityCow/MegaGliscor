# MegaGliscor agent notes

Gen9 OU Pokémon Showdown bot. A Kotlin client calls a Rust wrapper (`poke-engine-ffi`) around
pmariglia's `poke-engine` (MCTS + hand-written evaluation) through UniFFI.

## Layout

- `Kotlin/` – bot client. `battle/BattleHandler.kt` handles protocol messages, `engine/PokeEngineWrapper.kt`
  calls the FFI, `config/Config.kt` reads settings.
- `poke-engine-ffi/` – Cargo workspace (`poke-engine-ffi` crate + `uniffi-bindgen`).
  - `state-contract/src/protocol.rs` – protocol tracker (turns Showdown `|...|` lines into `SideState`).
  - `state-contract/src/lib.rs` – `SideState`, `Revealed`, `POKE_VOLATILES`, engine state serialization,
    determinization sampling.
  - `state-contract/src/request.rs`, `dex.rs`, `sample.rs` – request overlay, dex build, world sampling.
  - `poke-engine-ffi/src/lib.rs` – exported `prepare_state`, `prepare_determinizations`, `best_move_mcts`.
- `logs/` – exported battle logs (`.txt` + `.choices.txt`). Gitignored; keep them as future training data.
- `env/dev.env` – Showdown credentials. Never print or commit values.

## Commands

```bash
# Rust tests (from repo root, inside poke-engine-ffi/)
cd poke-engine-ffi && cargo test -p state-contract
cd poke-engine-ffi && cargo test -p poke-engine-ffi

# Kotlin compile without rebuilding the native library (safe while the bot runs)
cd Kotlin && ./gradlew :compileKotlin -x generateUniFFI
```

## Rules

- Do not rebuild the release dylib or run the bot (full Gradle build) while the user's live bot
  process is running. Debug tests and `:compileKotlin -x generateUniFFI` are safe.
- Do not revert uncommitted work. Build on the working tree.
- Ladder is the default mode. Direct challenge only when `PS_OPPONENT` is set.
- Seat rule: `sides.one` is always our seat. `our_side` / `their_side` must never switch on
  `meta.perspective`.
- Side field 8 in engine state is a `:`-separated volatile bitset. Names must be exact
  `PokemonVolatileStatus` variant names from `POKE_VOLATILES` or the engine panics.
- Court Change swaps exactly the 8 fields the engine swaps: stealth_rock, spikes, toxic_spikes,
  sticky_web, reflect, light_screen, aurora_veil, tailwind.
- Any determinization sampling failure falls back to single-set `searchSingle`.

## Settings (env vars, process env wins over `env/dev.env`)

- `DETERMINIZATIONS` (default 1), `SEARCH_TIME_MS` (default 2000), `TERA_MARGIN` (default 0.02),
  `BATTLE_FORMAT` (default gen9ou), `PS_OPPONENT` (empty = ladder), `BATTLE_LOG_DIR` (default `logs/`).

## Answer style

Write in simple English. Short sentences. Active voice. The user does not know Rust, so explain
Rust concepts in plain terms.
