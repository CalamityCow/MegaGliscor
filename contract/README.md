# BattleStateV1 — the state contract

One versioned representation of a Pokémon battle, shared by everything that touches state:

| Participant | Role |
| --- | --- |
| Kotlin client (`Kotlin/`) | produces states from Showdown protocol (M1) |
| Rust engine (`poke-engine-ffi/state-contract`) | owns the type, validates, determinizes, serializes for the simulator |
| Python training pipeline (`contract/python/`) | reads states, builds tensor encodings (M3+) |

Everything on disk is `contract/battle_state.v1.schema.json`. The Rust crate is the
authority: if the schema and the code disagree, the code is right and the schema is a bug.

## Why this exists

The previous pipeline built the poke-engine state string by hand and filled anything it did
not know with a placeholder — every Pokémon became species `unknown`, types `Normal`/`Typeless`,
weather `none`, hazards zero, and the opponent's team six empty slots. The search then spent a
second per turn optimizing a battle that did not exist, and nothing in the system could tell.

This contract makes that failure mode impossible:

- **Unknowns are a variant.** An opponent Pokémon you have not seen is
  `{"kind": "unknown", ...}` carrying only the facts that are certain. There is nowhere to
  put a placeholder value.
- **Determinization is an explicit step.** `to_poke_engine_state()` refuses to serialize a state
  containing unknowns and tells you which slots are unresolved. You must call `determinize()`
  with a concrete opponent hypothesis first. That is exactly where the belief layer plugs in.
- **`meta.unparsed` is a state-loss metric.** Semantic protocol lines the tracker cannot
  interpret are recorded, not dropped. Driving this to zero is a measurable M1 goal.

## Shape

```
meta      format, version, generator, perspective (sides.one is this seat), turn, unparsed
sides     one / two → 6 team slots, active_index, conditions, boosts, wish, future sight, ...
field     weather, terrain, trick_room
belief    weighted opponent hypotheses, each a 6-slot determinization
```

Team slots are in **team-preview order**, so a slot index is stable across the whole battle and
matches what the client is asked to switch to.

## Versioning rules

- `meta.version` is an integer and `meta.format` is `megagliscor.battle_state`.
- Additive fields keep version 1. Renaming or removing a field, or changing the meaning of an
  existing one, requires `battle_state.v2.schema.json` and a second Rust type — v1 keeps
  parsing. Additive changes are expected while M1 lands; breaking ones are not.
- Canonical JSON is `serde_json::to_string` on the struct: field declaration order, no
  whitespace, all fields present including nulls. Consumers must not depend on key order beyond
  that guarantee; they must depend on the byte-for-byte round trip.

## Filling species-known slots

The client knows a Pokémon's species long before its set, and never knows types, base stats or
weight. `BattleStateV1::complete()` fills any `unknown` slot that has a species using the
vendored table in `state-contract/src/dex_gen9.rs` (generated from Showdown's `pokedex.json` by
`contract/tools/gen_dex.py`).

Every value that comes from that fill — types, weight, base stats, the 85-EV neutral spread, the
species' first ability, assumed PP — is reported as one note per slot in the `degraded` list, and
the notes travel back to the client with the state. A slot with no species at all is an error
that names the slot: the contract will not invent a Pokémon.

## Gates

**Gate A — round-trip identity.** `from_json(to_canonical_json(s))` re-serializes to
byte-identical JSON, for both a protocol-derived state and a fully-known state.

**Gate B — poke-engine fidelity.** A fully-known state serializes into a poke-engine state
string that the simulator parses back to the same values, and whose normalization is idempotent.
This is the check that would have caught the placeholder-state bug.

**Gate C — real-log replay.** A protocol log replays into the expected tracked facts (HP%,
faints, hazards, weather, boosts, revealed moves) and reports zero unparsed lines.

**Gate D — the client path.** Raw protocol lines plus a `|request|` payload, exactly what the
Kotlin client forwards, produce a state poke-engine can search: our side exact from the request,
the opponent filled from team preview plus the species table, hazards recovered from the log, and
one declared-assumption note per filled slot.

```bash
# Gate A + C
cd poke-engine-ffi && cargo test -p state-contract

# Gates B + D (needs the simulator)
cd poke-engine-ffi && cargo test --release -p poke-engine-ffi

# Regenerate the parity fixture consumed by Python
cd poke-engine-ffi && cargo run -p state-contract --bin battle_state -- \
  derive ../contract/fixtures/protocol-gen9ou.txt p1 > ../contract/fixtures/derived_state.v1.json

# Python side of the gate
cd contract/python && python3 -m unittest -v test_battle_state_contract
```

## Status

- Rust: complete for M0. Types, validation, canonical JSON, determinization, poke-engine
  serialization, protocol tracker, CLI.
- Python: reader + validation + the fixture checks it will consume, plus the feature encoder
  (`contract/python/feature_encoder.py`): one fixed 907-number vector per state, used by both
  training and live play. `contract/tools/export_dataset.py` turns battle logs into training rows.
- Kotlin: **wired.** `BattleHandler` buffers the battle's protocol lines and `PokeEngineWrapper`
  calls `prepareState(log, request)` over UniFFI; the Rust side builds, fills and serializes the
  state, and the client logs the `degraded` list each turn. The hand-built serializer
  (`GameStateToPokeEngineConverter`) is gone, so there is exactly one implementation of the wire
  format and Gate B guards it.
- The Kotlin side does not track state incrementally: it replays the whole protocol log on every
  decision. That is deliberate for now (a few kilobytes, cannot drift) and becomes unnecessary
  once the tracker is incremental.
- The replay fixture (`fixtures/protocol-gen9ou.txt`) is authored against Showdown's documented
  protocol rather than scraped from a replay, so it exercises known mechanics only. Replacing it
  with a corpus of real replays is a Gate C extension, and the first thing M1 should do.
- Not yet modelled: most volatile statuses, Wish/Future Sight bookkeeping, per-move PP for the
  opponent, Doubles at all.
