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
        degraded.iter().all(|note| note.contains("85-EV")),
        "notes must say what was assumed: {degraded:#?}"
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
