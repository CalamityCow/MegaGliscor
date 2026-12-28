//! Reference states used by the contract gates.
//!
//! These are shaped like a real gen9 OU battle rather than minimal toy objects, because the
//! gates are only meaningful if the state they serialize is the kind of state the bot will
//! actually produce.

use crate::*;

/// Builds a complete (serializable) Pokémon for the sample states.
///
/// Stats are fixed at 200 rather than derived from base stats: these samples exist to test the
/// *shape* of serialization, not the stat formula, and fixed numbers make the golden string
/// stable across species-table regenerations. `max_hp` and `hp` are separate arguments so a
/// fainted Pokémon (`hp == 0`) is representable without special-casing.
fn mon(
    species: &str,
    nickname: Option<&str>,
    types: (&str, &str),
    max_hp: i16,
    hp: i16,
    status: Status,
    tera_type: &str,
    moves: [&str; 4],
) -> Pokemon {
    Pokemon {
        species: species.to_string(),
        nickname: nickname.map(|n| n.to_string()),
        level: 100,
        types: TypePair {
            primary: types.0.to_string(),
            secondary: types.1.to_string(),
        },
        base_types: TypePair {
            primary: types.0.to_string(),
            secondary: types.1.to_string(),
        },
        hp,
        max_hp,
        ability: "NONE".to_string(),
        base_ability: "NONE".to_string(),
        item: "NONE".to_string(),
        nature: "SERIOUS".to_string(),
        evs: None,
        stats: Stats {
            attack: 200,
            defense: 200,
            special_attack: 200,
            special_defense: 200,
            speed: 200,
        },
        status,
        rest_turns: 0,
        sleep_turns: 0,
        weight_kg: 50.0,
        moves: moves
            .iter()
            .map(|m| MoveState {
                id: m.to_string(),
                pp: 16,
                disabled: false,
                revealed: true,
            })
            .collect(),
        mega_evolved: false,
        terastallized: false,
        tera_type: tera_type.to_string(),
    }
}

/// A side with no team and default conditions, used as the base for both sample states.
///
/// `team` is left empty on purpose: [`crate::BattleStateV1::validate`] rejects a side without six
/// slots, so a caller that forgets to assign a team gets a loud failure rather than a silent one.
fn empty_side(player: &str, name: &str) -> SideState {
    SideState {
        player: player.to_string(),
        name: name.to_string(),
        active_index: 0,
        team: Vec::new(),
        conditions: SideConditions::default(),
        volatile_durations: VolatileDurations::default(),
        volatile_statuses: Vec::new(),
        substitute_health: 0,
        boosts: Boosts::default(),
        wish: Wish::default(),
        future_sight: FutureSight::default(),
        force_switch: false,
        force_trapped: false,
        baton_passing: false,
        shed_tailing: false,
        slow_uturn: false,
        last_used_move: LastUsedMove::default(),
    }
}

/// A fully known mid-battle state: both teams revealed, hazards up, one Pokémon burned,
/// Trick Room active and a sandstorm running. Serializes for the simulator.
pub fn sample_complete_state() -> BattleStateV1 {
    let ours = vec![
        PokemonSlot::Known(mon(
            "gliscor",
            Some("Gliscor"),
            ("Ground", "Flying"),
            353,
            120,
            Status::None,
            "Normal",
            ["STEALTHROCK", "EARTHQUAKE", "PROTECT", "TOXIC"],
        )),
        PokemonSlot::Known(mon(
            "tinglu",
            Some("Ting-Lu"),
            ("Ground", "Dark"),
            449,
            449,
            Status::None,
            "Water",
            ["SPIKES", "EARTHQUAKE", "PAYBACK", "SLEEPTALK"],
        )),
        PokemonSlot::Known(mon(
            "slowkinggalar",
            Some("Slowking-Galar"),
            ("Poison", "Psychic"),
            396,
            210,
            Status::Burn,
            "Water",
            ["FUTURESIGHT", "SLUDGEBOMB", "ICEBEAM", "CHILLYRECEPTION"],
        )),
        PokemonSlot::Known(mon(
            "cinderace",
            Some("Cinderace"),
            ("Fire", "Typeless"),
            351,
            351,
            Status::None,
            "Fighting",
            ["PYROBALL", "WILLOWISP", "UTURN", "COURTCHANGE"],
        )),
        PokemonSlot::Known(mon(
            "corviknight",
            Some("Corv"),
            ("Flying", "Steel"),
            363,
            363,
            Status::None,
            "Dragon",
            ["DEFOG", "BRAVEBIRD", "ROOST", "UTURN"],
        )),
        PokemonSlot::Known(mon(
            "tyranitar",
            Some("Tar"),
            ("Rock", "Dark"),
            404,
            0,
            Status::None,
            "Flying",
            ["CRUNCH", "SUPERPOWER", "THUNDERWAVE", "PURSUIT"],
        )),
    ];

    let theirs = vec![
        PokemonSlot::Known(mon(
            "greattusk",
            Some("Tusk"),
            ("Ground", "Fighting"),
            421,
            300,
            Status::None,
            "Normal",
            ["HEADLONGRUSH", "RAPIDSPIN", "STEALTHROCK", "KNOCKOFF"],
        )),
        PokemonSlot::Known(mon(
            "gholdengo",
            Some("Ghold"),
            ("Steel", "Ghost"),
            373,
            373,
            Status::None,
            "Normal",
            ["MAKEITRAIN", "SHADOWBALL", "NASTYPLOT", "RECOVER"],
        )),
        PokemonSlot::Known(mon(
            "kingambit",
            Some("Gambit"),
            ("Dark", "Steel"),
            401,
            401,
            Status::None,
            "Normal",
            ["KOWTOWCLEAVE", "SUCKERPUNCH", "SWORDSDANCE", "IRONHEAD"],
        )),
        PokemonSlot::Known(mon(
            "dragapult",
            Some("Pult"),
            ("Dragon", "Ghost"),
            341,
            341,
            Status::None,
            "Normal",
            ["DRAGONDARTS", "UTURN", "WILLOWISP", "HEX"],
        )),
        PokemonSlot::Known(mon(
            "clodsire",
            Some("Clod"),
            ("Poison", "Ground"),
            433,
            433,
            Status::None,
            "Normal",
            ["EARTHQUAKE", "TOXIC", "RECOVER", "STEALTHROCK"],
        )),
        PokemonSlot::Known(mon(
            "enamorus",
            Some("Enam"),
            ("Fairy", "Flying"),
            351,
            0,
            Status::None,
            "Normal",
            ["MOONBLAST", "EARTHPOWER", "CALMMIND", "TAUNT"],
        )),
    ];

    let mut one = empty_side("p1", "MegaGliscor");
    one.team = ours;
    one.active_index = 0;
    one.conditions = SideConditions {
        stealth_rock: 1,
        ..Default::default()
    };
    one.boosts.defense = 2;
    one.wish = Wish {
        turns: 1,
        hp: 176,
    };
    one.last_used_move = LastUsedMove {
        kind: LastUsedMoveKind::Move,
        index: Some(1),
    };

    let mut two = empty_side("p2", "calamitycow");
    two.team = theirs;
    two.active_index = 2;
    two.conditions = SideConditions {
        spikes: 2,
        stealth_rock: 0,
        reflect: 3,
        ..Default::default()
    };
    two.boosts.attack = 2;
    two.substitute_health = 88;
    two.force_switch = true;
    two.last_used_move = LastUsedMove {
        kind: LastUsedMoveKind::Switch,
        index: Some(2),
    };

    BattleStateV1 {
        meta: Meta {
            format: CONTRACT_FORMAT.to_string(),
            version: CONTRACT_VERSION,
            generator: "state-contract/sample".to_string(),
            perspective: "p1".to_string(),
            turn: 12,
            team_preview: false,
            unparsed: Vec::new(),
        },
        sides: Sides { one, two },
        field: FieldState {
            weather: Weather {
                kind: WeatherKind::Sand,
                turns: -1,
            },
            terrain: Terrain {
                kind: TerrainKind::None,
                turns: 0,
            },
            trick_room: TrickRoom {
                active: true,
                turns: 3,
            },
        },
        belief: Belief::default(),
    }
}

/// The same battle, but from the client's point of view: the opponent's bench is unseen, and
/// what has been revealed is recorded as facts rather than guessed.
pub fn sample_state_with_unknowns() -> BattleStateV1 {
    let mut state = sample_complete_state();

    state.sides.two.team[1] = PokemonSlot::Unknown(UnknownSlot {
        species: Some("gholdengo".to_string()),
        nickname: Some("Ghold".to_string()),
        revealed: Revealed {
            hp_percent: Some(100),
            moves: vec!["MAKEITRAIN".to_string()],
            ..Default::default()
        },
    });
    state.sides.two.team[3] = PokemonSlot::Unknown(UnknownSlot {
        species: None,
        nickname: None,
        revealed: Revealed::default(),
    });

    state
}
