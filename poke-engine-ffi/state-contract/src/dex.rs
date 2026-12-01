//! Species data and the declared fill policy.
//!
//! The client knows a Pokémon's species long before it knows its set, and it never knows
//! types or base stats. This module turns "species + observed facts" into a Pokémon the
//! simulator can use, and reports every value it had to assume.
//!
//! The assumptions are deliberately boring and uniform (level 100 when the protocol does not
//! say otherwise, an 85-EV neutral spread, the species' first ability), because the point of
//! M0/M1 is not to guess well — it is to stop guessing *silently*. Everything here ends up in
//! the degraded list that travels with the state.

use crate::dex_gen9::DEX;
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

/// Builds a serializable Pokémon from a species and the facts we observed.
pub fn build_pokemon(species: &str, known: &Revealed, level: u8, ability: Option<&str>) -> Option<Pokemon> {
    let entry = lookup(species)?;
    let (max_hp, stats) = declared_stats(&entry, level);

    // An unrevealed Pokémon is presumed healthy; that is the prior, not an observation.
    let hp_percent = known.hp_percent.unwrap_or(100).min(100) as i32;
    let hp = (max_hp as i32 * hp_percent / 100).clamp(0, max_hp as i32) as i16;

    let mut moves: Vec<MoveState> = known
        .moves
        .iter()
        .take(4)
        .map(|id| MoveState {
            id: id.clone(),
            pp: DECLARED_PP,
            disabled: false,
            revealed: true,
        })
        .collect();
    while moves.len() < 4 {
        moves.push(MoveState {
            id: "NONE".to_string(),
            pp: 0,
            disabled: false,
            revealed: false,
        });
    }

    let ability_id = ability
        .map(crate::identifier_id)
        .or_else(|| Some(entry.ability.to_string()))
        .unwrap_or_else(|| "NONE".to_string());

    Some(Pokemon {
        species: entry.species.to_string(),
        nickname: None,
        level,
        types: type_pair(&entry),
        base_types: type_pair(&entry),
        hp,
        max_hp,
        ability: ability_id.clone(),
        base_ability: ability_id,
        item: known
            .item
            .clone()
            .unwrap_or_else(|| "NONE".to_string()),
        nature: "SERIOUS".to_string(),
        evs: None,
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
            .unwrap_or_else(|| entry.types[0].to_string()),
    })
}

/// Fills an unknown slot from its species. Returns false when no species is known.
pub fn fill_unknown(slot: &mut PokemonSlot, label: &str, notes: &mut Vec<String>) -> bool {
    let unknown: UnknownSlot = match slot {
        PokemonSlot::Known(_) => return true,
        PokemonSlot::Unknown(u) => u.clone(),
    };

    let Some(species) = unknown.species.clone() else {
        return false;
    };

    let level = DECLARED_LEVEL;
    let Some(pokemon) = build_pokemon(&species, &unknown.revealed, level, None) else {
        notes.push(format!("{label}: species '{species}' is not in the vendored table"));
        return false;
    };

    notes.push(format!(
        "{label} ({species}): types/weight/base stats from the species table; level {level} \
         with a declared {DECLARED_EV}-EV neutral spread; ability {} assumed; {} move slot(s) assumed",
        pokemon.ability,
        4usize.saturating_sub(unknown.revealed.moves.len().min(4)),
    ));

    *slot = PokemonSlot::Known(pokemon);
    true
}
