//! Gate B — poke-engine fidelity.
//!
//! The contract's serialization is only useful if the simulator reads it back as the same
//! battle. This asserts three things in order of how they can fail:
//!
//! 1. poke-engine parses our string (no panic, no silent fallback),
//! 2. the values it parsed are the values we meant,
//! 3. normalization is idempotent — `deserialize(serialize(x))` is stable.

use poke_engine::state::State;
use state_contract::sample;

#[test]
fn contract_state_parses_in_poke_engine() {
    let state = sample::sample_complete_state();
    let poke = state.to_poke_engine_state().expect("complete sample serializes");

    let parsed = State::deserialize(&poke);

    // 2. the values the simulator sees are the values we meant
    let active = parsed.side_one.get_active_immutable();
    assert_eq!(active.hp, 120, "our active (Gliscor) HP");
    assert_eq!(active.maxhp, 353);
    assert_eq!(format!("{:?}", active.id).to_lowercase(), "gliscor");

    let their_active = parsed.side_two.get_active_immutable();
    assert_eq!(format!("{:?}", their_active.id).to_lowercase(), "kingambit");

    assert_eq!(format!("{:?}", parsed.side_one.active_index), "P0");
    assert_eq!(format!("{:?}", parsed.side_two.active_index), "P2");
    assert_eq!(parsed.side_two.substitute_health, 88);
    assert_eq!(parsed.side_one.wish.0, 1);
    assert_eq!(parsed.side_one.wish.1, 176);
    assert_eq!(parsed.side_two.attack_boost, 2);
    assert_eq!(parsed.side_one.defense_boost, 2);
    assert_eq!(parsed.side_one.side_conditions.stealth_rock, 1);
    assert_eq!(parsed.side_two.side_conditions.spikes, 2);
    assert_eq!(parsed.side_two.side_conditions.reflect, 3);
    assert!(parsed.trick_room.active);
    assert_eq!(parsed.trick_room.turns_remaining, 3);
    assert!(!parsed.team_preview);

    // 3. normalization is stable
    let normalized = parsed.serialize();
    let again = State::deserialize(&normalized).serialize();
    assert_eq!(again, normalized, "poke-engine normalization must be idempotent");

    // 1. and our output is already in poke-engine's canonical spelling
    assert_eq!(
        normalized, poke,
        "\nours:  {poke}\ncanon: {normalized}\n\
         (if they differ only in token casing, fix the token tables in state-contract)"
    );
}
