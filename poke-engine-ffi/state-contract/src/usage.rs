//! Usage-based fill policy and determinization sampling.
//!
//! `usage_gen9.rs` is a generated snapshot of Smogon's gen9 OU ladder statistics: for each
//! species, the most common items, abilities, EV spreads, moves and Tera types with their
//! frequencies. This module turns that table into the two things the contract needs:
//!
//! - [`mode`]: the most likely set for a species, used by `complete()` so an unknown slot is
//!   filled with a likely set instead of the uniform declared defaults;
//! - [`sample`]: a set drawn from the frequency tables, used by `sample_hypotheses()` to build
//!   the determinizations the search is averaged over.
//!
//! Both respect [`Revealed`] facts: a revealed move is never offered as an assumed move, so a
//! hypothesis cannot duplicate a move the opponent already showed.

use crate::dex::AssumedSet;
use crate::usage_gen9::{USAGE, USAGE_SOURCE};
use crate::Revealed;

/// One species' frequency tables, as generated into `usage_gen9.rs`.
///
/// Every list is sorted by descending weight. The weights are shares of that field's total for
/// the species, so they sum to about 1.0 per field, not per set. Item, ability and move ids are
/// upper-case (the contract's id alphabet); species ids are lower-case; Tera types keep
/// Showdown's type casing (`"Steel"`).
pub struct UsageSet {
    pub species: &'static str,
    pub items: &'static [(&'static str, f32)],
    pub abilities: &'static [(&'static str, f32)],
    /// `(nature, [hp, atk, def, spa, spd, spe] EVs, weight)`
    pub spreads: &'static [(&'static str, [u8; 6], f32)],
    pub moves: &'static [(&'static str, f32)],
    pub tera_types: &'static [(&'static str, f32)],
}

/// Human-readable origin of the table, written into the `degraded` notes.
pub fn source() -> &'static str {
    USAGE_SOURCE
}

/// Looks up one species' usage table, or `None` when the species never appeared on the ladder.
pub fn lookup(species: &str) -> Option<&'static UsageSet> {
    USAGE
        .binary_search_by(|row| row.species.cmp(species))
        .ok()
        .map(|index| &USAGE[index])
}

/// The most likely set for `species`: the top value of every field.
///
/// The four assumed moves are the four most common moves not already revealed. Returns `None`
/// when the species has no usage row, so the caller can fall back to the declared defaults.
pub fn mode(species: &str, revealed: &Revealed) -> Option<AssumedSet> {
    let set = lookup(species)?;
    Some(assemble(set, revealed, None))
}

/// A set sampled from the frequency tables. `rng` makes the draw reproducible for a given seed.
pub fn sample(species: &str, revealed: &Revealed, rng: &mut Rng) -> Option<AssumedSet> {
    let set = lookup(species)?;
    Some(assemble(set, revealed, Some(rng)))
}

/// Builds an [`AssumedSet`] with `rng = None` meaning "take the top entry of each field".
fn assemble(set: &UsageSet, revealed: &Revealed, mut rng: Option<&mut Rng>) -> AssumedSet {
    let item = pick(&set.items, &mut rng).map(|(id, _)| id.to_string());
    let ability = pick(&set.abilities, &mut rng).map(|(id, _)| id.to_string());
    let (nature, evs) = pick_spread(&set.spreads, &mut rng);
    let tera_type = pick(&set.tera_types, &mut rng).map(|(name, _)| name.to_string());
    let moves = pick_moves(&set.moves, &revealed.moves, &mut rng);

    AssumedSet {
        item,
        ability,
        nature: Some(nature),
        evs: Some(evs),
        moves,
        tera_type,
    }
}

/// Picks one weighted entry: the first for the mode, a weighted draw otherwise.
fn pick<'a>(values: &'a [(&'a str, f32)], rng: &mut Option<&mut Rng>) -> Option<(&'a str, f32)> {
    if values.is_empty() {
        return None;
    }
    let index = match rng {
        Some(rng) => weighted_index(values.iter().map(|(_, weight)| *weight), rng),
        None => 0,
    };
    values.get(index).copied()
}

/// Picks a nature/EV spread, or the neutral declared spread when the usage row has none.
fn pick_spread(
    values: &[(&'static str, [u8; 6], f32)],
    rng: &mut Option<&mut Rng>,
) -> (String, [u8; 6]) {
    if values.is_empty() {
        return ("SERIOUS".to_string(), [0; 6]);
    }
    let index = match rng {
        Some(rng) => weighted_index(values.iter().map(|(_, _, weight)| *weight), rng),
        None => 0,
    };
    let (nature, evs, _) = values[index];
    (nature.to_string(), evs)
}

/// Picks up to four distinct moves, weighted without replacement, never repeating a revealed one.
///
/// The mode takes the top `4 - revealed` moves in frequency order. A sample draws each move with
/// probability proportional to its usage among the moves still in the pool.
fn pick_moves(
    values: &[(&'static str, f32)],
    revealed: &[String],
    rng: &mut Option<&mut Rng>,
) -> Vec<String> {
    let mut pool: Vec<(&str, f32)> = values
        .iter()
        .filter(|(id, _)| !revealed.iter().any(|known| known.eq_ignore_ascii_case(id)))
        .copied()
        .collect();
    let wanted = 4usize.saturating_sub(revealed.len().min(4));
    let mut chosen = Vec::with_capacity(wanted);
    while chosen.len() < wanted && !pool.is_empty() {
        let index = match rng {
            Some(rng) => weighted_index(pool.iter().map(|(_, weight)| *weight), rng),
            None => 0,
        };
        let (id, _) = pool.remove(index);
        chosen.push(id.to_string());
    }
    chosen
}

/// Draws an index from `weights` (non-empty, non-negative). Every weight is normalized by the
/// running total, so the table's weights do not have to sum to exactly 1.
fn weighted_index(weights: impl Iterator<Item = f32>, rng: &mut Rng) -> usize {
    let weights: Vec<f32> = weights.map(|w| w.max(0.0)).collect();
    let total: f32 = weights.iter().sum();
    if total <= 0.0 {
        return 0;
    }
    let mut roll = rng.next_f32() * total;
    for (index, weight) in weights.iter().enumerate() {
        if roll < *weight {
            return index;
        }
        roll -= *weight;
    }
    weights.len().saturating_sub(1)
}

/// Small deterministic PRNG (xorshift64*) so a decision can be replayed from its seed.
///
/// Deliberately hand-rolled: the sampling needs a stream of uniforms, not the distribution
/// quality of a general-purpose crate, and this keeps the contract free of new dependencies.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        // The xor keeps a zero seed from collapsing the state to zero (xorshift's fixed point).
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform float in `[0, 1)`.
    fn next_f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u32 << 24) as f32
    }
}
