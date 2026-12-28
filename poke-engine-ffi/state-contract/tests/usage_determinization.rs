//! M1 gates: usage-based fill in `complete()` and usage-sampled determinizations.
//!
//! The state starts from the sample battle and replaces one opponent slot (Great Tusk) with an
//! unknown slot, so every assertion is about what the profile fills rather than about fixture
//! data that is already fully known.

use state_contract::{dex, sample, BattleStateV1, PokemonSlot, Revealed, UnknownSlot};

/// Sample state with a single unknown opponent slot at index 1 (Great Tusk).
fn state_with_unknown_tusk(revealed_moves: &[&str]) -> BattleStateV1 {
    let mut state = sample::sample_complete_state();
    state.sides.two.team[1] = PokemonSlot::Unknown(UnknownSlot {
        species: Some("greattusk".to_string()),
        nickname: Some("Tusk".to_string()),
        revealed: Revealed {
            hp_percent: Some(100),
            moves: revealed_moves.iter().map(|m| m.to_string()).collect(),
            ..Default::default()
        },
    });
    state
}

/// Reads opponent slot 1 as a known Pokémon, failing loudly if it is still unknown.
fn tusk(state: &BattleStateV1) -> &state_contract::Pokemon {
    match &state.sides.two.team[1] {
        PokemonSlot::Known(pokemon) => pokemon,
        other => panic!("opponent slot 1 should be known, got {other:?}"),
    }
}

#[test]
fn complete_fills_an_unknown_slot_from_the_usage_table() {
    let state = state_with_unknown_tusk(&["RAPIDSPIN"]);
    let (complete, notes) = state.complete().expect("every slot has a species");
    let tusk = tusk(&complete);

    // The top entry of each Great Tusk usage table in gen9 OU (2026-11).
    assert_eq!(tusk.item, "HEAVYDUTYBOOTS");
    assert_eq!(tusk.ability, "PROTOSYNTHESIS");
    assert_eq!(tusk.nature, "JOLLY");
    assert_eq!(tusk.evs, Some([0, 252, 4, 0, 0, 252]));
    assert_eq!(tusk.tera_type, "Steel");
    // The revealed move stays first, and the three remaining slots are the next most common
    // moves that are not already revealed.
    assert_eq!(tusk.moves[0].id, "RAPIDSPIN");
    assert!(tusk.moves[0].revealed);
    assert_eq!(
        tusk.moves.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        vec!["RAPIDSPIN", "HEADLONGRUSH", "ICESPINNER", "STEALTHROCK"]
    );
    assert!(
        notes.iter().any(|n| n.contains("usage-based most-likely set")),
        "the note must say where the set came from: {notes:?}"
    );

    // Stats follow the usage spread, not the declared 85-EV neutral default.
    let entry = dex::lookup("greattusk").expect("great tusk is in the species table");
    let (hp, stats) = dex::stats_for_spread(&entry, 100, "JOLLY", [0, 252, 4, 0, 0, 252]);
    assert_eq!(tusk.max_hp, hp);
    assert_eq!(tusk.stats, stats);
}

#[test]
fn complete_falls_back_to_declared_defaults_without_a_usage_row() {
    let mut state = sample::sample_complete_state();
    state.sides.two.team[2] = PokemonSlot::Unknown(UnknownSlot {
        species: Some("aggron".to_string()),
        nickname: None,
        revealed: Revealed::default(),
    });

    let (complete, notes) = state.complete().expect("aggron is in the species table");
    let aggron = match &complete.sides.two.team[2] {
        PokemonSlot::Known(pokemon) => pokemon,
        other => panic!("aggron should be known, got {other:?}"),
    };
    assert_eq!(aggron.evs, None, "no usage row means the engine's declared spread");
    assert_eq!(aggron.nature, "SERIOUS");
    assert_eq!(aggron.item, "NONE");
    assert_eq!(aggron.ability, "STURDY");
    assert!(
        notes.iter().any(|n| n.contains("declared defaults")),
        "the note must say the fallback was used: {notes:?}"
    );
}

#[test]
fn sampled_determinizations_serialize_and_keep_revealed_facts() {
    let state = state_with_unknown_tusk(&["RAPIDSPIN"]);
    let hypotheses = state
        .sample_hypotheses(16, 42)
        .expect("great tusk has usage data");
    assert_eq!(hypotheses.len(), 16);
    assert!(hypotheses
        .iter()
        .all(|h| (h.weight - 1.0 / 16.0).abs() < 1e-6));

    let mut items = std::collections::BTreeSet::new();
    for hypothesis in &hypotheses {
        let world = state
            .determinize(hypothesis)
            .expect("the hypothesis covers the unknown slot");
        let poke = world
            .to_poke_engine_state()
            .expect("a determinized state serializes");
        assert!(poke.contains("GREATTUSK,100,GROUND,FIGHTING"), "{poke}");

        let tusk = tusk(&world);
        assert_eq!(tusk.moves[0].id, "RAPIDSPIN", "the revealed move stays first");
        assert!(tusk.moves[0].revealed);
        let ids: Vec<&str> = tusk.moves.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids.len(), 4);
        for (i, id) in ids.iter().enumerate() {
            assert_ne!(*id, "NONE", "world {hypothesis:?}");
            assert!(!ids[i + 1..].contains(id), "duplicate move in {ids:?}");
        }
        items.insert(tusk.item.clone());
    }
    assert!(
        items.len() > 1,
        "16 samples should not all pick the same item: {items:?}"
    );

    // World 0 is the mode, so it must equal the single-set fill from `complete()`.
    let (complete, _) = state.complete().expect("complete works");
    let mode_world = state.determinize(&hypotheses[0]).expect("mode determinizes");
    assert_eq!(
        mode_world
            .to_poke_engine_state()
            .expect("mode world serializes"),
        complete
            .to_poke_engine_state()
            .expect("complete state serializes"),
        "the first determinization must equal the single-set fill"
    );
}

#[test]
fn sampling_is_reproducible_from_the_seed() {
    let state = state_with_unknown_tusk(&[]);
    let first = state.sample_hypotheses(8, 7).expect("usage data exists");
    let second = state.sample_hypotheses(8, 7).expect("usage data exists");
    assert_eq!(first, second);
}

#[test]
fn sampling_falls_back_for_a_species_without_usage_data() {
    let mut state = sample::sample_complete_state();
    state.sides.two.team[2] = PokemonSlot::Unknown(UnknownSlot {
        species: Some("aggron".to_string()),
        nickname: None,
        revealed: Revealed::default(),
    });

    // Aggron has no usage row. One missing row must not fail every world and drop the turn back
    // to the single-set search: it gets the same declared defaults `complete()` uses.
    let hypotheses = state
        .sample_hypotheses(4, 1)
        .expect("a species without a usage row is filled with declared defaults");
    assert_eq!(hypotheses.len(), 4);
    let world = state.determinize(&hypotheses[0]).expect("world 0 determinizes");
    let aggron = match &world.sides.two.team[2] {
        PokemonSlot::Known(pokemon) => pokemon,
        other => panic!("aggron slot should be known, got {other:?}"),
    };
    assert_eq!(aggron.evs, None, "declared spread, not a usage set");
    assert_eq!(aggron.nature, "SERIOUS");
    world
        .to_poke_engine_state()
        .expect("a fallback world still serializes");
}
