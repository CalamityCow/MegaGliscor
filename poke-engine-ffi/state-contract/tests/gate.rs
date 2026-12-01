//! M0 gates for the state contract.
//!
//! Gate A — round-trip identity: a state must serialize to canonical JSON that re-parses to
//!          byte-identical JSON.
//! Gate C — real-log replay: a protocol log must replay into the expected tracked facts.

use state_contract::{protocol, sample, PokemonSlot, WeatherKind};
use std::path::PathBuf;

/// Reads a fixture from `contract/fixtures`, resolved relative to this crate rather than the
/// process's working directory, so `cargo test` works from any directory.
fn fixture(name: &str) -> String {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.pop(); // state-contract -> poke-engine-ffi
    path.pop(); // poke-engine-ffi -> repo root
    path.push("contract");
    path.push("fixtures");
    path.push(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn gate_a_protocol_state_round_trips_identically() {
    let state = protocol::parse_log(&fixture("protocol-gen9ou.txt"), "p1");

    let first = state.to_canonical_json().expect("derived state is valid");
    let reparsed = state_contract::BattleStateV1::from_json(&first).expect("canonical json parses");
    let second = reparsed.to_canonical_json().expect("reparsed state is valid");

    assert_eq!(first, second, "canonical JSON must be byte-stable");
}

#[test]
fn gate_a_complete_state_round_trips_identically() {
    let state = sample::sample_complete_state();
    let first = state.to_canonical_json().expect("sample is valid");
    let second = state_contract::BattleStateV1::from_json(&first)
        .expect("canonical json parses")
        .to_canonical_json()
        .expect("reparsed sample is valid");

    assert_eq!(first, second);
}

#[test]
fn gate_c_replay_tracks_the_battle() {
    let state = protocol::parse_log(&fixture("protocol-gen9ou.txt"), "p1");

    assert_eq!(state.meta.turn, 10);
    assert_eq!(state.meta.perspective, "p1");
    assert!(
        state.meta.unparsed.is_empty(),
        "every protocol line in the fixture must be modelled, unparsed: {:?}",
        state.meta.unparsed
    );
    assert!(state.validate().is_ok(), "{:?}", state.validate().unwrap_err());

    assert_eq!(state.sides.one.name, "MegaGliscor");
    assert_eq!(state.sides.two.name, "calamitycow");
    assert_eq!(state.our_side().player, "p1");

    // Team-preview order is preserved, including slots that never appeared.
    let ours = &state.sides.one.team;
    assert_eq!(ours[0].species(), Some("gliscor"));
    assert_eq!(ours[1].species(), Some("tinglu"));
    // Team preview gives us the roster by species even for Pokémon that never appear; their
    // sets stay unknown, which is what `revealed_moves` being empty records.
    assert_eq!(ours[2].species(), Some("slowkinggalar"));
    assert_eq!(ours[3].species(), Some("cinderace"));
    assert!(
        ours[2].revealed_moves().is_empty(),
        "Slowking never appeared, so no moves are revealed"
    );
    assert!(ours[3].revealed_moves().is_empty());
    assert_eq!(ours[4].species(), Some("corviknight"));
    assert_eq!(ours[5].species(), Some("tyranitar"));
    assert_eq!(state.sides.one.active_index, 4, "Corviknight is active");

    // Tracked HP and faints.
    assert_eq!(ours[0].hp_percent(), Some(34));
    assert_eq!(ours[1].hp_percent(), Some(0));
    assert_eq!(ours[4].hp_percent(), Some(0));
    assert_eq!(ours[5].hp_percent(), Some(52));

    // Hazards: our Stealth Rock survived on their side until it was spun away,
    // then two layers of Spikes went up and stayed.
    assert_eq!(state.sides.one.conditions.stealth_rock, 1);
    assert_eq!(state.sides.two.conditions.stealth_rock, 0);
    assert_eq!(state.sides.two.conditions.spikes, 2);

    // Weather from the Sand Stream reveal, indefinite because it came from an ability.
    assert_eq!(state.field.weather.kind, WeatherKind::Sand);
    assert_eq!(state.field.weather.turns, -1);

    // Boosts live on the side's active Pokémon.
    assert_eq!(state.sides.two.boosts.attack, 2);
    assert_eq!(state.sides.one.boosts.attack, 0);

    // The active opponent's revealed moves are recorded in observation order.
    let theirs = &state.sides.two.team;
    assert_eq!(theirs[2].species(), Some("kingambit"));
    assert!(!theirs[2].revealed_moves().is_empty());
    assert!(theirs[2].revealed_moves().contains(&"KOWTOWCLEAVE".to_string()));
}

#[test]
fn gate_c_unknown_state_cannot_be_serialized() {
    let state = protocol::parse_log(&fixture("protocol-gen9ou.txt"), "p1");
    let errs = state
        .to_poke_engine_state()
        .expect_err("a partially-known state must not serialize for the simulator");

    assert!(
        errs.iter().any(|e| e.contains("determinize before serializing")),
        "errors must say what to do to fix it: {errs:?}"
    );
}

#[test]
fn gate_a_poke_string_has_the_documented_shape() {
    let state = sample::sample_complete_state();
    let poke = state.to_poke_engine_state().expect("complete sample serializes");

    let sections: Vec<&str> = poke.split('/').collect();
    assert_eq!(sections.len(), 6, "side/side/weather/terrain/trick_room/preview");

    for (i, side) in sections.iter().take(2).enumerate() {
        let fields: Vec<&str> = side.split('=').collect();
        assert_eq!(fields.len(), 29, "side {i} field count");

        for p in fields.iter().take(6) {
            let parts: Vec<&str> = p.split(',').collect();
            assert_eq!(parts.len(), 29, "pokemon field count in side {i}");
        }
    }

    assert!(poke.ends_with("false"), "team_preview flag terminates the string");
}

/// Uniform read access to a slot, whether it has been completed or is still unknown.
///
/// The gate needs to assert on facts (species, HP%, revealed moves) that live in different
/// places depending on the variant, and it must not force completion just to inspect them.
trait SlotExt {
    /// Species id, if either the known Pokémon or the unknown slot carries one.
    fn species(&self) -> Option<&str>;
    /// HP as a rounded percentage; computed from absolute HP for known slots.
    fn hp_percent(&self) -> Option<u8>;
    /// Move ids in slot order (all four for known slots, observed ones for unknown slots).
    fn revealed_moves(&self) -> Vec<String>;
}

impl SlotExt for PokemonSlot {
    fn species(&self) -> Option<&str> {
        match self {
            PokemonSlot::Known(p) => Some(p.species.as_str()),
            PokemonSlot::Unknown(u) => u.species.as_deref(),
        }
    }

    fn hp_percent(&self) -> Option<u8> {
        match self {
            PokemonSlot::Known(p) => Some((p.hp as u32 * 100 / p.max_hp.max(1) as u32) as u8),
            PokemonSlot::Unknown(u) => u.revealed.hp_percent,
        }
    }

    fn revealed_moves(&self) -> Vec<String> {
        match self {
            PokemonSlot::Known(p) => p.moves.iter().map(|m| m.id.clone()).collect(),
            PokemonSlot::Unknown(u) => u.revealed.moves.clone(),
        }
    }
}
