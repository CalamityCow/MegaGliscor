//! M0 gates for the state contract.
//!
//! Gate A — round-trip identity: a state must serialize to canonical JSON that re-parses to
//!          byte-identical JSON.
//! Gate C — real-log replay: a protocol log must replay into the expected tracked facts.

use serde_json::{json, Value};
use state_contract::{protocol, sample, BattleStateV1, Pokemon, PokemonSlot, WeatherKind};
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

/// Reads one of *our* team slots as a fully known Pokémon.
fn our_known(state: &BattleStateV1, index: usize) -> &Pokemon {
    match &state.our_side().team[index] {
        PokemonSlot::Known(p) => p,
        other => panic!("our slot {index} must be known, got {other:?}"),
    }
}

/// Gate B — the Tera fields a request carries reach the engine state, and nothing else moves.
///
/// Two invariants, both easy to break by "fixing" the typing: the declared Tera type must land in
/// `tera_type` even before the Tera is used (using the species' primary type there was the Ting-Lu
/// bug), and `types` must stay the species typing after the Tera, because poke-engine reads it as
/// the pre-Tera types for STAB and derives the defensive typing from `tera_type`.
#[test]
fn gate_b_request_tera_fields_reach_the_engine_state() {
    let request = fixture("request-mini.json");

    let mut state = sample::sample_complete_state();
    state_contract::request::apply_request(&mut state, &request).expect("fixture request applies");

    // Gliscor (Ground/Flying) declares a Water Tera and has not used it yet.
    let declared = our_known(&state, 0);
    assert!(
        !declared.terastallized,
        "`terastallized: \"\"` means the Tera is still available"
    );
    assert_eq!(
        declared.tera_type, "Water",
        "`teraType` is the declared Tera type, not the species' primary type"
    );
    assert_eq!(
        (
            declared.types.primary.as_str(),
            declared.types.secondary.as_str()
        ),
        ("Ground", "Flying")
    );

    // What reaches the engine: mega_evolved=false, terastallized=false, tera_type=WATER.
    let poke = state
        .to_poke_engine_state()
        .expect("complete state serializes");
    let gliscor_record = poke.split('/').next().unwrap().split('=').next().unwrap();
    assert!(
        gliscor_record.ends_with(",false,false,WATER"),
        "the declared Tera type must reach the engine unused: {gliscor_record}"
    );

    // One turn later: Showdown reports the Tera as spent. Only the flag and the type change.
    let spent_request = request.replacen(
        "\"teraType\": \"Water\"",
        "\"teraType\": \"Water\", \"terastallized\": \"Water\"",
        1,
    );
    assert_ne!(
        spent_request, request,
        "the first `teraType` in the fixture must be Gliscor's"
    );

    let mut spent = sample::sample_complete_state();
    state_contract::request::apply_request(&mut spent, &spent_request).expect("tera'd request applies");

    let gliscor = our_known(&spent, 0);
    assert!(gliscor.terastallized, "the Tera has been used");
    assert_eq!(gliscor.tera_type, "Water");
    assert_eq!(
        (
            gliscor.types.primary.as_str(),
            gliscor.types.secondary.as_str()
        ),
        ("Ground", "Flying"),
        "types stays the pre-Tera typing; the engine applies tera_type itself"
    );

    let poke = spent
        .to_poke_engine_state()
        .expect("tera'd state serializes");
    let gliscor_record = poke.split('/').next().unwrap().split('=').next().unwrap();
    assert!(
        gliscor_record.ends_with(",false,true,WATER"),
        "the used Tera must reach the engine as flag + type: {gliscor_record}"
    );
}

/// Gate A — the two non-move request shapes set the string fields the engine decides on.
///
/// poke-engine never reads a Showdown request: it picks a lead because the state's trailing
/// `team_preview` flag is set, and it offers switches because our side's `force_switch` field is
/// set (or the active Pokémon's HP is zero). If either flag stops being serialized, the engine
/// offers moves we are not allowed to make and the client's switch wiring silently degrades to
/// its fallback. This is a string-shape check, not a simulator check, so it sits with the other
/// Gate A tests even though what it guards is what Gate B's fidelity depends on.
#[test]
fn gate_a_switch_and_preview_requests_set_engine_flags() {
    let base: Value = serde_json::from_str(&fixture("request-mini.json")).expect("fixture parses");

    // A replacement request: no move list, a fainted active, and `forceSwitch` set.
    let mut force = base.clone();
    force["active"] = json!([]);
    force["forceSwitch"] = json!([true]);
    force["side"]["pokemon"][0]["condition"] = json!("0 fnt");
    let force = serde_json::to_string(&force).unwrap();

    let mut state = sample::sample_complete_state();
    state_contract::request::apply_request(&mut state, &force).expect("force-switch request applies");

    assert!(state.our_side().force_switch, "the request's `forceSwitch` reached the side");
    assert_eq!(our_known(&state, 0).hp, 0, "`0 fnt` must parse as zero HP");
    assert_eq!(state.our_side().active_index, 0, "the fainted Pokémon is still the active slot");

    let poke = state
        .to_poke_engine_state()
        .expect("force-switch state serializes");
    assert_eq!(
        poke.split('/').next().unwrap().split('=').nth(22),
        Some("true"),
        "side field 22 is poke-engine's `force_switch`, which turns its root into switches"
    );

    // Team preview: the trailing flag is what makes the engine's root options the six leads.
    let mut preview = base;
    preview["teamPreview"] = json!(true);
    let preview = serde_json::to_string(&preview).unwrap();

    let mut state = sample::sample_complete_state();
    state_contract::request::apply_request(&mut state, &preview).expect("team-preview request applies");
    assert!(state.meta.team_preview);

    let poke = state
        .to_poke_engine_state()
        .expect("team-preview state serializes");
    assert!(poke.ends_with("true"), "the state ends with the `team_preview` flag: {poke}");
}

/// Gate C — replaying from the `p2` seat must keep our team on `sides.one` and the opponent on
/// `sides.two`.
///
/// The protocol parser swaps the seats so `sides.one` is always the perspective seat. The
/// request overlay must write our team to that same seat: when it switched on
/// `meta.perspective` instead, a bot in seat `p2` overwrote the opponent's side with its own
/// team, and the search played against a copy of itself.
#[test]
fn gate_c_p2_perspective_keeps_the_opponent_on_side_two() {
    // A log where we sit in seat `p2` (Gliscor's team) and the opponent is `p1` (Great Tusk etc.).
    let log = "|init|battle\n\
|player|p1|Rival|1|1500\n\
|player|p2|Bot|1|1500\n\
|poke|p1|Great Tusk, M|\n\
|poke|p1|Gholdengo|\n\
|poke|p1|Kingambit, F|\n\
|poke|p1|Dragapult, M|\n\
|poke|p1|Clodsire, M|\n\
|poke|p1|Enamorus, F|\n\
|poke|p2|Gliscor, M|\n\
|poke|p2|Ting-Lu, M|\n\
|poke|p2|Slowking-Galar, F|\n\
|poke|p2|Cinderace, M|\n\
|poke|p2|Corviknight, M|\n\
|poke|p2|Tyranitar, M|\n\
|teampreview\n\
|start\n\
|switch|p1a: Tusk|Great Tusk, M|100/100\n\
|switch|p2a: Gliscor|Gliscor, M|100/100\n\
|turn|1\n";
    let p1_request = fixture("request-mini.json");
    let request = p1_request.replacen("\"id\": \"p1\"", "\"id\": \"p2\"", 1);
    assert_ne!(request, p1_request, "the request fixture must carry a p1 side id");
    assert_eq!(state_contract::request::perspective_of(&request), "p2");

    let mut state = protocol::parse_log(&log, "p2");
    assert_eq!(state.our_side().player, "p2", "sides.one holds the p2 seat");
    assert_eq!(state.their_side().player, "p1");

    state_contract::request::apply_request(&mut state, &request).expect("request applies");

    // Our side now carries the request team (Gliscor first), not the log's p2 roster.
    assert_eq!(state.our_side().player, "p2");
    assert_eq!(
        state.our_side().team[0].species(),
        Some("gliscor"),
        "the request team must land on our seat"
    );
    // The opponent keeps its own roster from `|poke|`, untouched by the request overlay.
    assert_eq!(state.their_side().player, "p1");
    assert_eq!(state.their_side().team[0].species(), Some("greattusk"));
    assert_eq!(state.their_side().team[1].species(), Some("gholdengo"));
    assert_eq!(state.their_side().team[2].species(), Some("kingambit"));
    assert_eq!(state.their_side().team[3].species(), Some("dragapult"));
    assert_eq!(state.their_side().team[4].species(), Some("clodsire"));
    assert_eq!(state.their_side().team[5].species(), Some("enamorus"));

    // In the serialized state, side one (us) is the request team and side two is the opponent.
    let (complete, _) = state.complete().expect("every slot has a species");
    let poke = complete.to_poke_engine_state().expect("completed state serializes");
    let sides: Vec<&str> = poke.split('/').take(2).collect();
    assert!(sides[0].contains("GLISCOR,100,GROUND,FLYING"), "side one is our team: {}", sides[0]);
    assert!(
        sides[1].contains("GREATTUSK,100,GROUND,FIGHTING"),
        "side two is the opponent: {}",
        sides[1]
    );
    assert!(
        !sides[1].contains("GLISCOR"),
        "the opponent's side must not be overwritten by our team: {}",
        sides[1]
    );
}

/// Gate C — `|-swapsideconditions` (Court Change) must exchange the hazards and screens between
/// the two sides, in both directions.
///
/// Showdown sends only `|-swapsideconditions` for Court Change. When the tracker ignored that
/// line, our side still looked hazard-covered after our own Court Change, so the bot clicked
/// Court Change again and undid its own swap.
#[test]
fn gate_c_court_change_swaps_side_conditions() {
    let log = "|init|battle\n\
|player|p1|Rival|1|1500\n\
|player|p2|Bot|1|1500\n\
|poke|p2|Cinderace, M|\n\
|poke|p1|Great Tusk, M|\n\
|teampreview\n\
|start\n\
|switch|p1a: Tusk|Great Tusk, M|100/100\n\
|switch|p2a: Cinderace|Cinderace, M|100/100\n\
|turn|1\n\
|-sidestart|p2: Bot|move: Stealth Rock\n\
|-sidestart|p2: Bot|move: Spikes\n\
|-sidestart|p2: Bot|move: Spikes\n\
|-sidestart|p1: Rival|move: Reflect\n\
|move|p2a: Cinderace|Court Change|p2a: Cinderace\n\
|-swapsideconditions\n\
|turn|2\n";
    let state = protocol::parse_log(&log, "p2");
    assert!(
        state.meta.unparsed.is_empty(),
        "`-swapsideconditions` must be modelled, unparsed: {:?}",
        state.meta.unparsed
    );

    // After our Court Change the hazards are on the opponent (side two) and the Reflect is ours.
    // `|turn|2` then ticks the screen down once, as the engine's end-of-turn step does.
    assert_eq!(state.our_side().conditions.stealth_rock, 0);
    assert_eq!(state.our_side().conditions.spikes, 0);
    assert_eq!(state.our_side().conditions.reflect, 4);
    assert_eq!(state.their_side().conditions.stealth_rock, 1);
    assert_eq!(state.their_side().conditions.spikes, 2);
    assert_eq!(state.their_side().conditions.reflect, 0);

    // A second Court Change (after `|turn|3` ticked the Reflect to 3) swaps everything straight
    // back.
    let log2 = format!("{log}|turn|3\n|-swapsideconditions\n");
    let state = protocol::parse_log(&log2, "p2");
    assert_eq!(state.our_side().conditions.stealth_rock, 1);
    assert_eq!(state.our_side().conditions.spikes, 2);
    assert_eq!(state.our_side().conditions.reflect, 0);
    assert_eq!(state.their_side().conditions.stealth_rock, 0);
    assert_eq!(state.their_side().conditions.spikes, 0);
    assert_eq!(state.their_side().conditions.reflect, 3);
}

/// Gate C — Future Sight must be tracked the way poke-engine counts it.
///
/// Showdown sends `|-start|<user>|move: Future Sight` when the move is used and
/// `|-end|<hit target>|move: Future Sight` when the hit lands two turns later. The tracker
/// used to ignore both, so the engine always saw zero pending Future Sight and the bot clicked
/// Future Sight several turns in a row; every later click failed. The count here starts at 3
/// and ticks down on each `|turn|` line, matching the engine, and the request overlay must
/// translate the user's slot index when it reorders our team.
#[test]
fn gate_c_future_sight_is_tracked_like_the_engine() {
    let intro = "|init|battle\n\
|player|p1|Rival|1|1500\n\
|player|p2|Bot|1|1500\n\
|poke|p2|Kyurem|\n\
|poke|p2|Slowking-Galar, F|\n\
|poke|p2|Cinderace, M|\n\
|poke|p2|Corviknight, M|\n\
|poke|p2|Ting-Lu|\n\
|poke|p2|Dondozo, F|\n\
|poke|p1|Great Tusk, M|\n\
|poke|p1|Samurott|\n\
|poke|p1|Kingambit, F|\n\
|poke|p1|Dragapult, M|\n\
|poke|p1|Clodsire, M|\n\
|poke|p1|Enamorus, F|\n\
|teampreview\n\
|start\n\
|switch|p1a: Samurott|Samurott|100/100\n\
|switch|p2a: Slowking|Slowking-Galar, F|100/100\n\
|turn|1\n";
    let used = format!(
        "{intro}|move|p2a: Slowking|Future Sight|p1a: Samurott\n\
|-start|p2a: Slowking|move: Future Sight\n"
    );
    let state = protocol::parse_log(&used, "p2");
    assert_eq!(
        state.our_side().future_sight.turns,
        3,
        "the engine sets the count to 3 when the move is used"
    );
    assert_eq!(
        state.our_side().future_sight.user_index,
        1,
        "the pending move remembers its user's slot"
    );

    let turn2 = format!("{used}|upkeep\n|turn|2\n");
    let state = protocol::parse_log(&turn2, "p2");
    assert_eq!(state.our_side().future_sight.turns, 2);

    let turn3 = format!(
        "{turn2}|move|p2a: Slowking|Future Sight||[still]\n\
|-fail|p2a: Slowking\n\
|upkeep\n\
|turn|3\n"
    );
    let state = protocol::parse_log(&turn3, "p2");
    assert_eq!(
        state.our_side().future_sight.turns,
        1,
        "the hit lands at the end of the turn where the count is 1"
    );

    // `-end` targets the Pokémon that gets hit, so it clears the opposite side's pending move.
    let resolved = format!(
        "{turn3}|-end|p1a: Samurott|move: Future Sight\n\
|-immune|p1a: Samurott\n\
|upkeep\n\
|turn|4\n"
    );
    let state = protocol::parse_log(&resolved, "p2");
    assert_eq!(state.our_side().future_sight.turns, 0);
    assert_eq!(state.our_side().future_sight.user_index, 0);
    assert!(
        state.meta.unparsed.is_empty(),
        "Future Sight lines must be modelled, unparsed: {:?}",
        state.meta.unparsed
    );

    // The request overlay reorders our team; the user index must follow Slowking to its new
    // slot. The fixture request lists Slowking-Galar third, while the log listed it second.
    let p1_request = fixture("request-mini.json");
    let request = p1_request.replacen("\"id\": \"p1\"", "\"id\": \"p2\"", 1);
    let mut state = protocol::parse_log(&used, "p2");
    assert_eq!(state.our_side().future_sight.user_index, 1);
    state_contract::request::apply_request(&mut state, &request).expect("request applies");
    assert_eq!(state.our_side().future_sight.turns, 3);
    assert_eq!(
        state.our_side().future_sight.user_index,
        2,
        "Slowking moved to slot 2 in the request order"
    );

    // The engine reads the count and the user index from these side fields.
    let (complete, _) = state.complete().expect("every slot has a species");
    let poke = complete.to_poke_engine_state().expect("completed state serializes");
    let ours: Vec<&str> = poke.split('/').next().unwrap().split('=').collect();
    assert_eq!(ours[20], "3", "side field 20 is future_sight turns");
    assert_eq!(ours[21], "2", "side field 21 is future_sight user_index");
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

/// Gate C — volatile statuses, type changes and per-turn counters must reach the engine.
///
/// The engine models confusion, Substitute, Taunt, Protosynthesis/Quark Drive boosts, partial
/// trapping, Perish Song and Libero/Protean type changes through its side bitset. A saved log
/// showed all of these happening while the tracker wrote an empty bitset, so the search played
/// on without them. Weather, terrain, screens and Tailwind also carry a remaining-turn count
/// the engine decrements at end of turn; the tracker must tick the same way.
#[test]
fn gate_c_volatiles_typechange_and_counters_reach_the_engine() {
    let intro = "|init|battle\n\
|player|p1|Rival|1|1500\n\
|player|p2|Bot|1|1500\n\
|poke|p1|Great Tusk, M|\n\
|poke|p1|Gholdengo|\n\
|poke|p1|Dragapult, M|\n\
|poke|p1|Kingambit, F|\n\
|poke|p1|Clodsire, M|\n\
|poke|p1|Enamorus, F|\n\
|poke|p2|Kyurem|\n\
|poke|p2|Cinderace, M|\n\
|poke|p2|Great Tusk, M|\n\
|poke|p2|Slowking-Galar, F|\n\
|poke|p2|Corviknight, M|\n\
|poke|p2|Ting-Lu|\n\
|teampreview\n\
|start\n\
|switch|p1a: Tusk|Great Tusk, M|100/100\n\
|switch|p2a: Kyurem|Kyurem|404/404\n\
|turn|1\n";

    // Substitute sets both the health and the engine's SUBSTITUTE bit.
    let sub = format!(
        "{intro}|move|p2a: Kyurem|Substitute|p2a: Kyurem\n\
|-start|p2a: Kyurem|Substitute\n\
|-damage|p2a: Kyurem|303/404\n"
    );
    let state = protocol::parse_log(&sub, "p2");
    assert!(
        state.our_side().volatile_statuses.iter().any(|v| v == "SUBSTITUTE"),
        "Substitute must be in the bitset: {:?}",
        state.our_side().volatile_statuses
    );
    assert!(state.our_side().substitute_health > 0);
    let (complete, _) = state.complete().expect("complete fills both sides");
    let poke = complete.to_poke_engine_state().expect("serializes");
    let ours: Vec<&str> = poke.split('/').next().unwrap().split('=').collect();
    assert_eq!(ours[8], "SUBSTITUTE:", "side field 8 is the volatile bitset");

    // `-end` removes the bit and the health.
    let broken = format!("{sub}|-end|p2a: Kyurem|Substitute\n");
    let state = protocol::parse_log(&broken, "p2");
    assert!(state.our_side().volatile_statuses.is_empty());
    assert_eq!(state.our_side().substitute_health, 0);

    // Libero typechange updates the current typing and marks TYPECHANGE; switching out resets
    // both. Confusion, Taunt, Quark Drive, Perish and partial trapping set their own bits.
    let typechange_log = "|init|battle\n\
|player|p1|Rival|1|1500\n\
|player|p2|Bot|1|1500\n\
|poke|p1|Great Tusk, M|\n\
|poke|p1|Gholdengo|\n\
|poke|p1|Dragapult, M|\n\
|poke|p1|Kingambit, F|\n\
|poke|p1|Clodsire, M|\n\
|poke|p1|Enamorus, F|\n\
|poke|p2|Cinderace, M|\n\
|poke|p2|Kyurem|\n\
|poke|p2|Great Tusk, M|\n\
|poke|p2|Slowking-Galar, F|\n\
|poke|p2|Corviknight, M|\n\
|poke|p2|Ting-Lu|\n\
|teampreview\n\
|start\n\
|switch|p1a: Tusk|Great Tusk, M|100/100\n\
|switch|p2a: Cinderace|Cinderace, M|100/100\n\
|turn|1\n\
|move|p2a: Cinderace|High Jump Kick|p1a: Tusk\n\
|-start|p2a: Cinderace|typechange|Fighting|[from] ability: Libero\n\
|-start|p2a: Cinderace|Substitute\n\
|-start|p2a: Cinderace|confusion\n\
|-start|p2a: Cinderace|move: Taunt\n\
|-start|p2a: Cinderace|quarkdrivespa\n\
|-start|p2a: Cinderace|perish3\n\
|-activate|p1a: Tusk|move: Magma Storm|[of] p2a: Cinderace\n";
    let state = protocol::parse_log(typechange_log, "p2");
    let vol = &state.our_side().volatile_statuses;
    for name in ["TYPECHANGE", "CONFUSION", "TAUNT", "QUARKDRIVESPA", "PERISH3"] {
        assert!(vol.iter().any(|v| v == name), "missing {name} in {vol:?}");
    }
    assert!(
        state.their_side().volatile_statuses.iter().any(|v| v == "PARTIALLYTRAPPED"),
        "the Magma Storm target is partially trapped: {:?}",
        state.their_side().volatile_statuses
    );
    let (complete, _) = state.complete().expect("complete fills both sides");
    let mon = our_known(&complete, 0);
    assert_eq!(
        (mon.types.primary.as_str(), mon.types.secondary.as_str()),
        ("Fighting", "Typeless"),
        "current typing follows the typechange line"
    );
    assert_eq!(
        (mon.base_types.primary.as_str(), mon.base_types.secondary.as_str()),
        ("Fire", "Typeless"),
        "base typing is kept for the switch-out reset"
    );
    let poke = complete.to_poke_engine_state().expect("serializes");
    assert!(poke.contains("FIGHTING,TYPELESS,FIRE,TYPELESS"));

    // Switching out clears the active-only bits and the changed typing.
    let switched = format!("{typechange_log}|switch|p2a: Kyurem|Kyurem|404/404\n");
    let state = protocol::parse_log(&switched, "p2");
    assert!(state.our_side().volatile_statuses.is_empty());
    assert!(state.our_side().team[0].revealed_types().is_none());

    // A request overlay must keep the protocol-tracked typing on our rebuilt slot.
    let request = r#"{"active":[{"moves":[{"move":"Pyro Ball","id":"pyroball","pp":8,"maxpp":8,"disabled":false}],"canTerastallize":"Flying"}],"side":{"id":"p2","name":"Bot","pokemon":[{"ident":"p2: Cinderace","details":"Cinderace, M","condition":"359/359","active":true,"moves":["pyroball"],"item":"heavydutyboots","ability":"blaze","teraType":"Flying","terastallized":""}]}}"#;
    let mut state = protocol::parse_log(typechange_log, "p2");
    state_contract::request::apply_request(&mut state, request).expect("request applies");
    let cinderace = our_known(&state, 0);
    assert_eq!(cinderace.types.primary, "Fighting");
    assert!(state.our_side().volatile_statuses.iter().any(|v| v == "TYPECHANGE"));

    // Weather, terrain, Tailwind and screens tick down once per `|turn|` line, matching the
    // engine's end-of-turn decrement, and turn off when they reach zero.
    let fields = format!(
        "{intro}|-weather|RainDance\n\
|-fieldstart|move: Grassy Terrain\n\
|-sidestart|p2: Bot|move: Tailwind\n\
|-sidestart|p2: Bot|move: Reflect\n\
|turn|2\n"
    );
    let state = protocol::parse_log(&fields, "p2");
    assert_eq!(state.field.weather.kind, WeatherKind::Rain);
    assert_eq!(state.field.weather.turns, 4);
    assert_eq!(state.field.terrain.turns, 4);
    assert_eq!(state.our_side().conditions.tailwind, 3);
    assert_eq!(state.our_side().conditions.reflect, 4);
    let expired = format!("{fields}|turn|3\n|turn|4\n|turn|5\n|turn|6\n|turn|7\n");
    let state = protocol::parse_log(&expired, "p2");
    assert_eq!(state.field.weather.kind, WeatherKind::None);
    assert_eq!(state.field.weather.turns, 0);
    assert_eq!(state.field.terrain.turns, 0);
    assert_eq!(state.our_side().conditions.tailwind, 0);
    assert_eq!(state.our_side().conditions.reflect, 0);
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
    /// Current typing recorded on an unknown slot, if a typechange was observed.
    fn revealed_types(&self) -> Option<state_contract::TypePair>;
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

    fn revealed_types(&self) -> Option<state_contract::TypePair> {
        match self {
            PokemonSlot::Known(_) => None,
            PokemonSlot::Unknown(u) => u.revealed.types.clone(),
        }
    }
}
