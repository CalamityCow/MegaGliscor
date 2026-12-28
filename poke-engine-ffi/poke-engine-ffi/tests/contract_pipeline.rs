//! Gate D — the client path, end to end.
//!
//! This is the gate that matters for the wiring: the inputs are exactly what the Kotlin client
//! forwards (raw protocol lines plus the `|request|` payload), and the output is a state string
//! the simulator can search. It fails if the contract cannot be completed, if a placeholder
//! leaks through, or if poke-engine reads something other than what we meant.

use poke_engine::state::State;
use state_contract::{protocol, request};

fn fixture(name: &str) -> String {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.pop(); // poke-engine-ffi -> workspace
    path.pop(); // workspace -> repo root
    path.push("contract");
    path.push("fixtures");
    path.push(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn request_plus_log_produces_a_playable_state() {
    let log = fixture("protocol-mini.txt");
    let request_json = fixture("request-mini.json");

    let perspective = request::perspective_of(&request_json);
    assert_eq!(perspective, "p1");

    let mut state = protocol::parse_log(&log, &perspective);
    request::apply_request(&mut state, &request_json).expect("request applies to the tracked state");

    let (complete, degraded) = state.complete().expect("every slot should have a species");
    assert_eq!(
        degraded.len(),
        6,
        "one note per filled opponent slot: {degraded:#?}"
    );
    assert!(
        degraded
            .iter()
            .all(|note| note.contains("usage-based most-likely set")),
        "notes must say what was assumed and where it came from: {degraded:#?}"
    );

    let json = complete.to_canonical_json().expect("completed state is valid");
    assert!(json.contains("\"perspective\":\"p1\""));
    assert!(json.contains("\"turn\":1"));

    let poke = complete.to_poke_engine_state().expect("completed state serializes");
    assert!(poke.contains("GLISCOR,100,GROUND,FLYING"), "{poke}");
    assert!(poke.contains("GREATTUSK,100,GROUND,FIGHTING"), "{poke}");

    let parsed = State::deserialize(&poke);

    // Our side comes from the request and is exact.
    let ours = parsed.side_one.get_active_immutable();
    assert_eq!(format!("{:?}", ours.id).to_lowercase(), "gliscor");
    assert_eq!(ours.hp, 120);
    assert_eq!(ours.maxhp, 353);
    assert_eq!(parsed.side_one.pokemon.pkmn[1].maxhp, 449, "Ting-Lu from the request");

    // The opponent comes from the protocol log plus the species table.
    let theirs = parsed.side_two.get_active_immutable();
    assert_eq!(format!("{:?}", theirs.id).to_lowercase(), "greattusk");
    assert_eq!(
        theirs.hp, theirs.maxhp,
        "an unrevealed opponent is presumed healthy"
    );
    assert!(theirs.maxhp > 300, "stats came from the species table");

    // Information the request cannot carry, recovered from the log.
    assert_eq!(parsed.side_two.side_conditions.stealth_rock, 1);
    assert_eq!(parsed.side_two.defense_boost, -1);

    let normalized = parsed.serialize();
    assert_eq!(
        State::deserialize(&normalized).serialize(),
        normalized,
        "poke-engine normalization stays idempotent"
    );
}

/// Volatile statuses and a Libero typechange must arrive in poke-engine's parsed state.
///
/// The contract writes these into the engine's side bitset (side field 8) and into the active
/// Pokémon's `types`. This test parses the emitted string with the real engine so a wrong name
/// cannot silently pass: poke-engine panics on a volatile name it does not know.
#[test]
fn volatile_statuses_and_typechange_reach_poke_engine() {
    let log = "|init|battle\n\
|player|p1|Bot|1|1500\n\
|player|p2|Rival|1|1500\n\
|poke|p1|Gliscor, M|\n\
|poke|p1|Ting-Lu|\n\
|poke|p1|Slowking-Galar, F|\n\
|poke|p1|Cinderace, M|\n\
|poke|p1|Corviknight, M|\n\
|poke|p1|Tyranitar, M|\n\
|poke|p2|Cinderace, M|\n\
|poke|p2|Kyurem|\n\
|poke|p2|Great Tusk, M|\n\
|poke|p2|Gholdengo|\n\
|poke|p2|Dragapult, M|\n\
|poke|p2|Kingambit, F|\n\
|teampreview\n\
|start\n\
|switch|p1a: Gliscor|Gliscor, M|100/100\n\
|switch|p2a: Cinderace|Cinderace, M|100/100\n\
|turn|1\n\
|-start|p2a: Cinderace|typechange|Fighting|[from] ability: Libero\n\
|-start|p2a: Cinderace|Substitute\n\
|-start|p2a: Cinderace|confusion\n\
|-start|p2a: Cinderace|quarkdrivespa\n";
    let state = protocol::parse_log(log, "p1");
    let (complete, _) = state.complete().expect("both sides have species");
    let poke = complete.to_poke_engine_state().expect("serializes");
    let parsed = State::deserialize(&poke);

    let theirs = parsed.side_two.get_active_immutable();
    let types = format!("{:?}", theirs.types);
    assert!(
        types.contains("FIGHTING") && types.contains("TYPELESS"),
        "the active type follows the Libero typechange: {types}"
    );
    let serialized = parsed.serialize();
    for name in ["SUBSTITUTE", "CONFUSION", "QUARKDRIVESPA", "TYPECHANGE"] {
        assert!(
            serialized.contains(name),
            "engine state must carry the {name} volatile bit"
        );
    }

    // Every name the contract is allowed to emit must be one poke-engine parses without panicking.
    let mut everything = complete.clone();
    everything.sides.two.volatile_statuses = state_contract::POKE_VOLATILES
        .iter()
        .map(|name| name.to_string())
        .collect();
    let poke = everything
        .to_poke_engine_state()
        .expect("all volatile names serialize");
    let parsed = State::deserialize(&poke);
    let serialized = parsed.serialize();
    for name in state_contract::POKE_VOLATILES {
        assert!(
            serialized.contains(name),
            "poke-engine dropped the {name} volatile bit"
        );
    }
}

/// The determinization entry point returns one serializable world per sample, world 0 equals the
/// single-set fill, and `count = 1` collapses back to exactly one state.
#[test]
fn prepare_determinizations_returns_serializable_worlds() {
    let log = fixture("protocol-mini.txt");
    let request_json = fixture("request-mini.json");

    let single = poke_engine_ffi::prepare_state(log.clone(), request_json.clone());
    assert!(single.error.is_none(), "single-set prep works: {:?}", single.error);

    let worlds = poke_engine_ffi::prepare_determinizations(log.clone(), request_json.clone(), 4, 7);
    assert_eq!(worlds.len(), 4, "one world per sample");
    let errors: Vec<_> = worlds.iter().map(|w| w.error.clone()).collect();
    assert!(errors.iter().all(|e| e.is_none()), "worlds serialize: {errors:?}");
    assert_eq!(
        worlds[0].poke_state, single.poke_state,
        "world 0 is the same usage-based set as the single-set path"
    );
    assert!(
        worlds.iter().any(|w| w.poke_state != worlds[0].poke_state),
        "sampled worlds should differ from the most-likely set"
    );
    for world in &worlds {
        let parsed = State::deserialize(&world.poke_state);
        assert!(!parsed.serialize().is_empty());
    }

    let collapsed = poke_engine_ffi::prepare_determinizations(log, request_json, 1, 7);
    assert_eq!(collapsed.len(), 1, "count 1 is the single-set fallback");
}

#[test]
fn a_slot_without_a_species_is_reported_not_invented() {
    let log = "|init|battle\n|player|p1|a|1|1500\n|player|p2|b|1|1500\n|teampreview\n";
    let request_json = fixture("request-mini.json");

    let mut state = protocol::parse_log(log, "p1");
    request::apply_request(&mut state, &request_json).expect("request applies");

    let errs = state
        .complete()
        .expect_err("a battle with no team-preview data cannot be completed");
    assert!(
        errs.iter().any(|e| e.contains("no usable species")),
        "the failure must name the gap: {errs:#?}"
    );
}
