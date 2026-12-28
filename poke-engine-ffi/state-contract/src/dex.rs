//! Species data and the declared fill policy.
//!
//! The client knows a Pokémon's species long before it knows its set, and it never knows
//! types or base stats. This module turns "species + observed facts" into a Pokémon the
//! simulator can use, and reports every value it had to assume.
//!
//! The fill source is the usage table (`usage.rs`): the most likely item, ability, nature/EV
//! spread, moves and Tera type for the species. When a species has no usage row the policy
//! falls back to the boring declared defaults (level 100, an 85-EV neutral spread, the species'
//! first ability). Either way every assumption ends up in the degraded list that travels with
//! the state. Revealed facts always win over both.

use crate::dex_gen9::DEX;
use crate::usage;
use crate::{MoveState, Pokemon, PokemonSlot, Revealed, Stats, Status, TypePair, UnknownSlot};

/// Used when the protocol does not carry a level.
pub const DECLARED_LEVEL: u8 = 100;
/// The simulator's own default spread, used so that untrained-set stats are reproducible.
pub const DECLARED_EV: i32 = 85;
pub const DECLARED_IV: i32 = 31;
/// Assumed PP for a move slot we have not seen used (we never see the opponent's PP).
pub const DECLARED_PP: i8 = 16;

/// One row of the vendored species table.
#[derive(Debug, Clone, Copy)]
pub struct Entry {
    /// Showdown species id, lowercase (`gliscor`, `slowkinggalar`).
    pub species: &'static str,
    /// Primary and secondary type; mono-type species store `"Typeless"` as the second.
    pub types: [&'static str; 2],
    /// Base stats in contract order: HP, Atk, Def, SpA, SpD, Spe.
    pub base_stats: [u8; 6],
    /// Weight in kilograms, for weight-based moves.
    pub weight_kg: f32,
    /// Primary (slot-0) ability id, upper-case; the only ability this table knows.
    pub ability: &'static str,
}

/// The parts of a Pokémon the client cannot observe: what a usage row or a belief hypothesis
/// supplies. `None` means "no assumption for this field"; `build_pokemon` then keeps the
/// declared default.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AssumedSet {
    pub item: Option<String>,
    pub ability: Option<String>,
    pub nature: Option<String>,
    /// EVs in contract order: HP, Atk, Def, SpA, SpD, Spe.
    pub evs: Option<[u8; 6]>,
    /// Move ids (upper-case) to fill slots not covered by revealed moves.
    pub moves: Vec<String>,
    /// Tera type as Showdown spells it (`"Steel"`).
    pub tera_type: Option<String>,
}

/// Looks up a species by Showdown id (`gliscor`, `tinglu`, `slowkinggalar`).
pub fn lookup(species: &str) -> Option<Entry> {
    let index = DEX.binary_search_by(|row| row.0.cmp(species)).ok()?;
    let (species, types, base_stats, weight_kg, ability) = DEX[index];
    Some(Entry {
        species,
        types,
        base_stats,
        weight_kg,
        ability,
    })
}

/// Gen-9 HP formula for the declared IV/EV spread: `((2*base + IV + EV/4) * level / 100) + level + 10`.
///
/// Integer division is intentional and matches the games: the EV term is floored before the
/// level scaling, so this reproduces Showdown's numbers exactly for a 31/85 spread.
fn hp_stat(base: u8, level: u8) -> i16 {
    let core = 2 * base as i32 + DECLARED_IV + DECLARED_EV / 4;
    (core * level as i32 / 100 + level as i32 + 10) as i16
}

/// Gen-9 non-HP stat formula with a neutral nature: `((2*base + IV + EV/4) * level / 100) + 5`.
///
/// A neutral nature multiplies by 1.0, so it is omitted; a real set's nature can shift this by
/// 10%, which is one of the reasons declared stats are a lower bound on accuracy.
fn other_stat(base: u8, level: u8) -> i16 {
    let core = 2 * base as i32 + DECLARED_IV + DECLARED_EV / 4;
    (core * level as i32 / 100 + 5) as i16
}

/// Stats for a declared (85-EV, neutral nature) spread at `level`.
pub fn declared_stats(entry: &Entry, level: u8) -> (i16, Stats) {
    let b = entry.base_stats;
    (
        hp_stat(b[0], level),
        Stats {
            attack: other_stat(b[1], level),
            defense: other_stat(b[2], level),
            special_attack: other_stat(b[3], level),
            special_defense: other_stat(b[4], level),
            speed: other_stat(b[5], level),
        },
    )
}

/// The stat a nature raises and lowers, as indices into the non-HP stats (0 Atk, 1 Def, 2 SpA,
/// 3 SpD, 4 Spe). Neutral natures return `(None, None)`.
fn nature_delta(nature: &str) -> (Option<usize>, Option<usize>) {
    match nature.to_ascii_uppercase().as_str() {
        "LONELY" => (Some(0), Some(1)),
        "BRAVE" => (Some(0), Some(4)),
        "ADAMANT" => (Some(0), Some(2)),
        "NAUGHTY" => (Some(0), Some(3)),
        "BOLD" => (Some(1), Some(0)),
        "RELAXED" => (Some(1), Some(4)),
        "IMPISH" => (Some(1), Some(2)),
        "LAX" => (Some(1), Some(3)),
        "TIMID" => (Some(4), Some(0)),
        "HASTY" => (Some(4), Some(1)),
        "JOLLY" => (Some(4), Some(2)),
        "NAIVE" => (Some(4), Some(3)),
        "MODEST" => (Some(2), Some(0)),
        "MILD" => (Some(2), Some(1)),
        "QUIET" => (Some(2), Some(4)),
        "RASH" => (Some(2), Some(3)),
        "CALM" => (Some(3), Some(0)),
        "GENTLE" => (Some(3), Some(1)),
        "SASSY" => (Some(3), Some(4)),
        "CAREFUL" => (Some(3), Some(2)),
        _ => (None, None),
    }
}

/// Stats for a real custom spread (31 IVs): `(2*base + IV + EV/4) * level / 100`, then the
/// nature applied as a 10% boost (`*11/10`) or drop (`*9/10`), floored like the games do.
pub fn stats_for_spread(entry: &Entry, level: u8, nature: &str, evs: [u8; 6]) -> (i16, Stats) {
    let b = entry.base_stats;
    let hp_core = 2 * b[0] as i32 + DECLARED_IV + evs[0] as i32 / 4;
    let hp = (hp_core * level as i32 / 100 + level as i32 + 10) as i16;

    let (up, down) = nature_delta(nature);
    let stat = |index: usize, base: u8| -> i16 {
        let core = (2 * base as i32 + DECLARED_IV + evs[index] as i32 / 4) * level as i32 / 100 + 5;
        let scaled = if up == Some(index) {
            core * 11 / 10
        } else if down == Some(index) {
            core * 9 / 10
        } else {
            core
        };
        scaled as i16
    };

    (
        hp,
        Stats {
            attack: stat(0, b[1]),
            defense: stat(1, b[2]),
            special_attack: stat(2, b[3]),
            special_defense: stat(3, b[4]),
            speed: stat(4, b[5]),
        },
    )
}

/// Copies a table row's types into the owned contract type.
///
/// `TypePair` owns `String`s because a Terastallized Pokémon's typing can differ from the
/// species row, so the field cannot borrow from the static table.
fn type_pair(entry: &Entry) -> TypePair {
    TypePair {
        primary: entry.types[0].to_string(),
        secondary: entry.types[1].to_string(),
    }
}

/// Builds a serializable Pokémon from a species, the facts we observed, and an [`AssumedSet`].
///
/// Revealed facts win: a revealed item, ability, Tera type or move always replaces the assumed
/// one. Revealed moves occupy the first slots, in observation order, and assumed moves fill the
/// rest without duplicating them.
pub fn build_pokemon(species: &str, known: &Revealed, level: u8, assumed: &AssumedSet) -> Option<Pokemon> {
    let entry = lookup(species)?;
    let nature = assumed
        .nature
        .clone()
        .unwrap_or_else(|| "SERIOUS".to_string());
    let (max_hp, stats) = match assumed.evs {
        Some(evs) => stats_for_spread(&entry, level, &nature, evs),
        None => declared_stats(&entry, level),
    };

    // An unrevealed Pokémon is presumed healthy; that is the prior, not an observation.
    let hp_percent = known.hp_percent.unwrap_or(100).min(100) as i32;
    let hp = (max_hp as i32 * hp_percent / 100).clamp(0, max_hp as i32) as i16;

    let mut moves: Vec<MoveState> = Vec::with_capacity(4);
    for id in known.moves.iter().chain(assumed.moves.iter()) {
        if moves.len() >= 4 {
            break;
        }
        let id = crate::choice_id(id);
        if id.is_empty() || moves.iter().any(|m| m.id == id) {
            continue;
        }
        let revealed = known.moves.iter().any(|k| crate::choice_id(k) == id);
        moves.push(MoveState {
            id,
            pp: DECLARED_PP,
            disabled: false,
            revealed,
        });
    }
    while moves.len() < 4 {
        moves.push(MoveState {
            id: "NONE".to_string(),
            pp: 0,
            disabled: false,
            revealed: false,
        });
    }

    let ability_id = known
        .ability
        .as_deref()
        .map(crate::identifier_id)
        .filter(|id| !id.is_empty())
        .or_else(|| assumed.ability.clone())
        .unwrap_or_else(|| entry.ability.to_string());

    // `base_types` stays the species typing. `types` is the current typing: the species typing,
    // unless a Libero/Protean `typechange` was observed (recorded in `Revealed::types`). Tera
    // typing is still carried by the two Tera fields below, which poke-engine reads instead of
    // `types` for defense while keeping `types` for STAB.
    let base_types = type_pair(&entry);
    let current_types = known.types.clone().unwrap_or_else(|| base_types.clone());
    Some(Pokemon {
        species: entry.species.to_string(),
        nickname: None,
        level,
        types: current_types,
        base_types,
        hp,
        max_hp,
        ability: ability_id.clone(),
        base_ability: ability_id,
        item: known
            .item
            .clone()
            .or_else(|| assumed.item.clone())
            .unwrap_or_else(|| "NONE".to_string()),
        nature,
        evs: assumed.evs,
        stats,
        status: known.status.unwrap_or(Status::None),
        rest_turns: 0,
        sleep_turns: 0,
        weight_kg: entry.weight_kg,
        moves,
        mega_evolved: false,
        terastallized: known.tera_type.is_some(),
        tera_type: known
            .tera_type
            .clone()
            .or_else(|| assumed.tera_type.clone())
            .unwrap_or_else(|| entry.types[0].to_string()),
    })
}

/// Fills an unknown slot from its species. Returns false when no species is known.
///
/// Uses the species' most likely set from the usage table; a species without a usage row gets
/// the declared defaults instead, and the note says which happened.
pub fn fill_unknown(slot: &mut PokemonSlot, label: &str, notes: &mut Vec<String>) -> bool {
    let unknown: UnknownSlot = match slot {
        PokemonSlot::Known(_) => return true,
        PokemonSlot::Unknown(u) => u.clone(),
    };

    let Some(species) = unknown.species.clone() else {
        return false;
    };

    let level = DECLARED_LEVEL;
    let (assumed, policy) = match usage::mode(&species, &unknown.revealed) {
        Some(set) => (
            set,
            format!("usage-based most-likely set ({})", usage::source()),
        ),
        None => (
            AssumedSet::default(),
            format!(
                "declared defaults (species not in the usage table): {DECLARED_EV}-EV neutral spread, \
                 ability from the species table"
            ),
        ),
    };

    let Some(pokemon) = build_pokemon(&species, &unknown.revealed, level, &assumed) else {
        notes.push(format!("{label}: species '{species}' is not in the vendored table"));
        return false;
    };

    notes.push(format!(
        "{label} ({species}): {policy}; item {}, ability {}, nature {}, EVs {:?}, tera {}, {} move slot(s) assumed",
        pokemon.item,
        pokemon.ability,
        pokemon.nature,
        pokemon.evs.unwrap_or([0; 6]),
        pokemon.tera_type,
        4usize.saturating_sub(unknown.revealed.moves.len().min(4)),
    ));

    *slot = PokemonSlot::Known(pokemon);
    true
}
