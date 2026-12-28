//! # BattleStateV1 — the MegaGliscor state contract
//!
//! One versioned representation of a Pokémon battle, shared by the Kotlin client (producer),
//! the Rust engine (consumer / simulator input) and the Python training pipeline.
//!
//! The contract has three properties that the old ad-hoc state string did not:
//!
//! 1. **Unknown state is representable.** An opponent Pokémon you have not fully seen is a
//!    [`PokemonSlot::Unknown`], carrying only the facts that are certain. Nothing is silently
//!    filled with placeholder values.
//! 2. **Determinization is explicit.** [`BattleStateV1::to_poke_engine_state`] refuses to
//!    serialize a state that still contains unknowns; you must [`BattleStateV1::determinize`]
//!    it against a concrete opponent hypothesis first. That is the seam where the belief
//!    layer plugs in.
//! 3. **Canonical JSON.** [`BattleStateV1::to_canonical_json`] is byte-deterministic for a
//!    given state, so "did the state survive a round trip" is a string comparison, not a
//!    judgement call.
//!
//! See `contract/README.md` for the versioning rules and the M0 gates.

use serde::{Deserialize, Serialize};

/// Identifier written into every document so a consumer can reject the wrong kind of file.
pub const CONTRACT_FORMAT: &str = "megagliscor.battle_state";

/// Bumped only for breaking changes. Additive changes extend this version in place.
pub const CONTRACT_VERSION: u32 = 1;

pub mod dex;
pub mod dex_gen9;
pub mod protocol;
pub mod request;
pub mod sample;
pub mod usage;
mod usage_gen9;

// ---------------------------------------------------------------------------
// Document
// ---------------------------------------------------------------------------

/// One complete battle snapshot, in the contract's version-1 shape.
///
/// This is the unit that is serialized to JSON, passed across the FFI boundary, replayed by the
/// gates, and (after [`BattleStateV1::complete`] or [`BattleStateV1::determinize`]) converted to a
/// simulator string. `sides.one` is always the perspective seat, not necessarily `p1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BattleStateV1 {
    pub meta: Meta,
    pub sides: Sides,
    pub field: FieldState,
    pub belief: Belief,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    /// Always [`CONTRACT_FORMAT`].
    pub format: String,
    /// Always [`CONTRACT_VERSION`].
    pub version: u32,
    /// Free-form producer tag, e.g. `kotlin-client` or `protocol-parser`.
    pub generator: String,
    /// Which Showdown player seat the state is written from; `sides.one` is this seat.
    pub perspective: String,
    /// Last `|turn|N` seen, `0` during team preview and before the first turn starts.
    pub turn: u32,
    /// True while the state describes a team-preview request rather than an ongoing battle.
    pub team_preview: bool,
    /// Semantic protocol lines the producer could not interpret. Empty is the goal: it makes
    /// silent state loss visible instead of invisible.
    pub unparsed: Vec<String>,
}

/// Both seats. `one` is always the perspective seat (see [`BattleStateV1::our_side`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sides {
    pub one: SideState,
    pub two: SideState,
}

/// Everything the contract tracks about one seat.
///
/// Boosts, Substitute and the volatile durations belong to the *active* Pokémon only, matching
/// poke-engine's model; switching out resets them (see `protocol::SideTrack`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SideState {
    /// Seat id, `"p1"` or `"p2"`.
    pub player: String,
    /// Showdown display name; empty until `|player|` is seen.
    pub name: String,
    /// Index into `team` of the Pokémon currently in play.
    pub active_index: u8,
    /// Exactly six slots, in team-preview order.
    pub team: Vec<PokemonSlot>,
    /// Hazards and screens on this side of the field.
    pub conditions: SideConditions,
    /// Turns remaining on volatile statuses that expire (Taunt, Encore, ...).
    pub volatile_durations: VolatileDurations,
    /// Volatile statuses on the active Pokémon, in poke-engine's spelling (`"SUBSTITUTE"`,
    /// `"CONFUSION"`, `"QUARKDRIVESPA"`, ...). Written into the engine's side record as its
    /// `:`-delimited bitset so the search models the effect instead of ignoring it.
    #[serde(default)]
    pub volatile_statuses: Vec<String>,
    /// Remaining Substitute HP; `0` when there is no Substitute.
    pub substitute_health: i16,
    /// Stat stages for the active Pokémon, `-6..=6`.
    pub boosts: Boosts,
    /// Pending Wish, if any (parsed by the tracker but currently dropped on serialization).
    pub wish: Wish,
    /// Pending Future Sight, if any (parsed but currently dropped on serialization).
    pub future_sight: FutureSight,
    /// The server is asking this side to replace a fainted Pokémon.
    pub force_switch: bool,
    /// This side's active Pokémon cannot switch (trapping ability or move).
    pub force_trapped: bool,
    /// The incoming Pokémon arrived via Baton Pass, so boosts/Substitute must survive.
    pub baton_passing: bool,
    /// The incoming Pokémon arrived via Shed Tail (Substitute transferred).
    pub shed_tailing: bool,
    /// A slow U-turn is pending: the switch happens after the opponent's move.
    pub slow_uturn: bool,
    /// What the active Pokémon did last, used for Encore/Sleep Talk-style inference.
    pub last_used_move: LastUsedMove,
}

/// A team slot is either fully known (serializable) or partially known (not serializable).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PokemonSlot {
    /// Fully known: every field is observed, so the slot can be serialized.
    Known(Pokemon),
    /// Partially known: only [`Revealed`] facts are certain. Cannot be serialized.
    Unknown(UnknownSlot),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnknownSlot {
    /// Normalized species id when the Pokémon has been seen, else `None`.
    pub species: Option<String>,
    /// Showdown nickname, kept for protocol matching; `None` for a slot never seen at all.
    pub nickname: Option<String>,
    /// The facts we are certain about. Everything else is for the belief layer to fill.
    pub revealed: Revealed,
}

/// The facts that are certain about an [`UnknownSlot`]. The belief layer conditions on these.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Revealed {
    /// Remaining HP as a percentage, `None` if the Pokémon has never been on screen.
    pub hp_percent: Option<u8>,
    /// Visible status, `None` when healthy or unknown.
    pub status: Option<Status>,
    /// Move ids in the order they were observed, at most four.
    pub moves: Vec<String>,
    /// Item id once revealed (by `-item`, or by the request for our own side).
    pub item: Option<String>,
    /// Ability id once revealed by `-ability`.
    pub ability: Option<String>,
    /// Tera type once `-terastallize` is seen; also implies the Tera has been used.
    pub tera_type: Option<String>,
    /// Current typing when an ability changed it (`Libero`/`Protean` `typechange`); `None`
    /// while the Pokémon still has its species typing.
    #[serde(default)]
    pub types: Option<TypePair>,
}

impl Default for Revealed {
    fn default() -> Self {
        Revealed {
            hp_percent: None,
            status: None,
            moves: Vec::new(),
            item: None,
            ability: None,
            tera_type: None,
            types: None,
        }
    }
}

/// A fully known Pokémon: enough to be handed to the simulator.
///
/// Field names mirror poke-engine's state layout, because [`BattleStateV1::to_poke_engine_state`]
/// writes them positionally. Types and species ids are lower-case here and upper-cased only at
/// serialization time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pokemon {
    /// Normalized species id, lowercase alphanumeric (`gliscor`, `tinglu`, `slowkinggalar`).
    pub species: String,
    /// Showdown nickname for logs; the simulator identifies the Pokémon by [`Pokemon::species`].
    pub nickname: Option<String>,
    /// Level, `1..=100`. Formats without explicit levels use 100.
    pub level: u8,
    /// Current (possibly Tera-modified) typing.
    pub types: TypePair,
    /// Original typing before Terastallization, needed to reverse it.
    pub base_types: TypePair,
    /// Current HP in absolute points, `0..=max_hp`.
    pub hp: i16,
    /// Maximum HP computed from the spread, or taken from the request for our side.
    pub max_hp: i16,
    /// Normalized ability id, `NONE` when unknown to the engine.
    pub ability: String,
    /// Ability before any in-battle change (e.g. Skill Swap); same as `ability` for now.
    pub base_ability: String,
    /// Normalized item id, `NONE` when none or consumed.
    pub item: String,
    /// Nature name, upper-case (`SERIOUS` when the spread is only declared).
    pub nature: String,
    /// `None` means "use the engine default spread".
    pub evs: Option<[u8; 6]>,
    /// Final stat values the simulator uses for damage and speed.
    pub stats: Stats,
    /// Major status condition; `Status::None` when healthy.
    pub status: Status,
    /// Sleep counter, `0` when awake. Kept for the simulator's sleep handling.
    pub rest_turns: i8,
    /// Sleep counter for a Pokémon put to sleep by Rest; `0` otherwise.
    pub sleep_turns: i8,
    /// Weight in kilograms, used by Low Kick and Heavy Slam.
    pub weight_kg: f32,
    /// Always four entries; `id == "NONE"` for an empty slot.
    pub moves: Vec<MoveState>,
    /// Mega Evolution flag (gen 6/7); always false in gen 9.
    pub mega_evolved: bool,
    /// Whether this Pokémon has Terastallized.
    pub terastallized: bool,
    /// Tera type; the primary type when never Terastallized.
    pub tera_type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// A Pokémon's two type slots. `secondary` is the literal `"Typeless"` for mono-type species,
/// matching Showdown's internal representation rather than an empty string.
pub struct TypePair {
    pub primary: String,
    pub secondary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Final (post-EV/nature/level) stat values, not base stats. HP is separate on [`Pokemon`].
pub struct Stats {
    pub attack: i16,
    pub defense: i16,
    pub special_attack: i16,
    pub special_defense: i16,
    pub speed: i16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// One of the four move slots.
///
/// The simulator requires exactly four entries; a slot we know nothing about is represented by
/// `id: "NONE"`, `pp: 0` rather than by omitting the entry.
pub struct MoveState {
    /// Normalized choice id, uppercase alphanumeric (`PSYCHIC`, `HIDDENPOWERFIRE70`).
    pub id: String,
    /// Remaining PP. The opponent's PP is never observable, so 16 is declared for them.
    pub pp: i8,
    /// Whether the move is currently disabled (Disable, Torment, Choice lock).
    pub disabled: bool,
    /// False for a move the opponent has not been seen using.
    pub revealed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Healthy.
    None,
    /// Burned: halved Attack, chip damage each turn.
    Burn,
    /// Asleep: cannot move until the sleep counter expires.
    Sleep,
    /// Frozen: cannot move until thawed.
    Freeze,
    /// Paralyzed: halved Speed and a chance to lose the turn.
    Paralyze,
    /// Regular poison.
    Poison,
    /// Badly poisoned: damage escalates with `toxic_count`.
    Toxic,
}

impl Status {
    /// poke-engine's spelling of the status. Its canonical form is uppercase; this was
    /// established empirically by Gate B, not from the crate's docs.
    pub fn poke_token(self) -> &'static str {
        match self {
            Status::None => "NONE",
            Status::Burn => "BURN",
            Status::Sleep => "SLEEP",
            Status::Freeze => "FREEZE",
            Status::Paralyze => "PARALYZE",
            Status::Poison => "POISON",
            Status::Toxic => "TOXIC",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Stat stages, each clamped to `-6..=6`. Only meaningful for the active Pokémon.
pub struct Boosts {
    pub attack: i8,
    pub defense: i8,
    pub special_attack: i8,
    pub special_defense: i8,
    pub speed: i8,
    pub accuracy: i8,
    pub evasion: i8,
}

impl Default for Boosts {
    fn default() -> Self {
        Boosts {
            attack: 0,
            defense: 0,
            special_attack: 0,
            special_defense: 0,
            speed: 0,
            accuracy: 0,
            evasion: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Hazards and screens on one side.
///
/// The unit is not uniform, which is why every field is documented: hazards count *layers*
/// (Spikes 0-3, Toxic Spikes 0-2), timed effects count *turns remaining* (screens 5, Tailwind 4),
/// simple flags are 0/1, and `toxic_count` counts how many times a badly-poisoned Pokémon on this
/// side has been on the field. Serialization writes them in this exact order.
pub struct SideConditions {
    /// Turns of Aurora Veil remaining.
    pub aurora_veil: i8,
    /// Turns of Crafty Shield remaining.
    pub crafty_shield: i8,
    /// Turns until a Healing Wish takes effect.
    pub healing_wish: i8,
    /// Turns of Light Screen remaining.
    pub light_screen: i8,
    /// Turns of Lucky Chant remaining.
    pub lucky_chant: i8,
    /// Turns of Lunar Dance remaining.
    pub lunar_dance: i8,
    /// Turns of Mat Block remaining.
    pub mat_block: i8,
    /// Turns of Mist remaining.
    pub mist: i8,
    /// Turns of Protect remaining (only meaningful immediately after use).
    pub protect: i8,
    /// Turns of Quick Guard remaining.
    pub quick_guard: i8,
    /// Turns of Reflect remaining.
    pub reflect: i8,
    /// Turns of Safeguard remaining.
    pub safeguard: i8,
    /// Spikes layers, 0-3.
    pub spikes: i8,
    /// Stealth Rock present (0/1).
    pub stealth_rock: i8,
    /// Sticky Web present (0/1).
    pub sticky_web: i8,
    /// Turns of Tailwind remaining.
    pub tailwind: i8,
    /// Badly-poisoned turn counter for this side.
    pub toxic_count: i8,
    /// Toxic Spikes layers, 0-2.
    pub toxic_spikes: i8,
    /// Turns of Wide Guard remaining.
    pub wide_guard: i8,
}

impl Default for SideConditions {
    fn default() -> Self {
        SideConditions {
            aurora_veil: 0,
            crafty_shield: 0,
            healing_wish: 0,
            light_screen: 0,
            lucky_chant: 0,
            lunar_dance: 0,
            mat_block: 0,
            mist: 0,
            protect: 0,
            quick_guard: 0,
            reflect: 0,
            safeguard: 0,
            spikes: 0,
            stealth_rock: 0,
            sticky_web: 0,
            tailwind: 0,
            toxic_count: 0,
            toxic_spikes: 0,
            wide_guard: 0,
        }
    }
}

impl SideConditions {
    /// Semicolon-joins the fields in poke-engine's expected order.
    ///
    /// The order is positional, not named, so it must stay in lockstep with the field order in
    /// the engine's own `SideConditions`; Gate A's 29-field check catches a reorder.
    fn poke_serialize(&self) -> String {
        format!(
            "{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{};{}",
            self.aurora_veil,
            self.crafty_shield,
            self.healing_wish,
            self.light_screen,
            self.lucky_chant,
            self.lunar_dance,
            self.mat_block,
            self.mist,
            self.protect,
            self.quick_guard,
            self.reflect,
            self.safeguard,
            self.spikes,
            self.stealth_rock,
            self.sticky_web,
            self.tailwind,
            self.toxic_count,
            self.toxic_spikes,
            self.wide_guard,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Turns remaining on the volatile statuses the engine models explicitly.
///
/// Most volatile statuses are not tracked yet (see the protocol module's honest limitation
/// list); these are the ones the simulator needs a countdown for.
pub struct VolatileDurations {
    /// Turns of confusion remaining.
    pub confusion: i8,
    /// Turns of Encore remaining.
    pub encore: i8,
    /// Turns of a locked move (Outrage, Petal Dance) remaining.
    pub lockedmove: i8,
    /// Turns of Slow Start remaining.
    pub slowstart: i8,
    /// Turns of Taunt remaining.
    pub taunt: i8,
    /// Turns until Yawn puts the target to sleep.
    pub yawn: i8,
}

impl Default for VolatileDurations {
    fn default() -> Self {
        VolatileDurations {
            confusion: 0,
            encore: 0,
            lockedmove: 0,
            slowstart: 0,
            taunt: 0,
            yawn: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LastUsedMoveKind {
    /// Nothing used yet (start of battle, or the information was not tracked).
    None,
    /// Last action was a move; `index` is the move slot.
    Move,
    /// Last action was a switch; `index` is the team slot.
    Switch,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LastUsedMove {
    pub kind: LastUsedMoveKind,
    /// Move slot 0..=3 for `kind: move`, team slot 0..=5 for `kind: switch`.
    pub index: Option<u8>,
}

impl Default for LastUsedMove {
    fn default() -> Self {
        LastUsedMove {
            kind: LastUsedMoveKind::None,
            index: None,
        }
    }
}

impl LastUsedMove {
    /// Formats the field as `move:N` / `switch:N` / `move:none`.
    ///
    /// The index is validated rather than clamped: a `Move` entry with no index is a tracker bug
    /// that would otherwise become a silent `move:0` in the simulator and change the search.
    fn poke_serialize(&self) -> Result<String, String> {
        match (self.kind, self.index) {
            (LastUsedMoveKind::None, _) => Ok("move:none".to_string()),
            (LastUsedMoveKind::Move, Some(i)) if i < 4 => Ok(format!("move:{i}")),
            (LastUsedMoveKind::Switch, Some(i)) if i < 6 => Ok(format!("switch:{i}")),
            (LastUsedMoveKind::Move, _) => Err("last_used_move: move index must be 0..=3".into()),
            (LastUsedMoveKind::Switch, _) => Err("last_used_move: switch index must be 0..=5".into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// A pending Wish. `turns` counts down to the heal; `hp` is the amount that will be restored.
pub struct Wish {
    pub turns: i8,
    pub hp: i16,
}

impl Default for Wish {
    fn default() -> Self {
        Wish { turns: 0, hp: 0 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// A pending Future Sight. `user_index` is the team slot of the Pokémon that used it, because
/// the damage is calculated from that Pokémon's stats, not the current active's.
pub struct FutureSight {
    pub turns: i8,
    pub user_index: u8,
}

impl Default for FutureSight {
    fn default() -> Self {
        FutureSight {
            turns: 0,
            user_index: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Global field conditions shared by both sides.
pub struct FieldState {
    pub weather: Weather,
    pub terrain: Terrain,
    pub trick_room: TrickRoom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeatherKind {
    /// No weather.
    None,
    /// Harsh sunlight.
    Sun,
    /// Rain.
    Rain,
    /// Sandstorm.
    Sand,
    /// Snow (gen 9's replacement for hail).
    Snow,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Current weather and its remaining duration.
pub struct Weather {
    pub kind: WeatherKind,
    /// `-1` for an indefinite or inactive weather.
    pub turns: i8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerrainKind {
    /// No terrain.
    None,
    /// Electric Terrain: grounded Pokémon cannot sleep, Electric moves boosted.
    Electric,
    /// Grassy Terrain: healing and Grass-move boost.
    Grassy,
    /// Misty Terrain: status prevention for grounded Pokémon.
    Misty,
    /// Psychic Terrain: priority blocking and Psychic-move boost.
    Psychic,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Current terrain and its remaining duration (0 when there is none).
pub struct Terrain {
    pub kind: TerrainKind,
    pub turns: i8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
/// Trick Room state. `active` is redundant with `turns > 0` but is kept because the protocol
/// distinguishes an explicit end from a countdown reaching zero.
pub struct TrickRoom {
    pub active: bool,
    pub turns: i8,
}

impl Default for TrickRoom {
    fn default() -> Self {
        TrickRoom {
            active: false,
            turns: 0,
        }
    }
}

/// Weighted opponent hypotheses. Empty when the opponent's team is fully known to us.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Belief {
    /// Opponent hypotheses, weighted. Empty means "no belief yet" — the current live client
    /// always sends this, so the search runs on a single declared set.
    pub hypotheses: Vec<Hypothesis>,
}

impl Default for Belief {
    fn default() -> Self {
        Belief {
            hypotheses: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hypothesis {
    /// Probability mass, in `0.0..=1.0`; the set must sum to 1 when non-empty.
    pub weight: f32,
    /// Human-readable source of the hypothesis (`"smogon-usage-2025-11"`, `"revealed-only"`).
    pub label: Option<String>,
    /// Determinization of the opponent's six slots, in team-preview order.
    pub team: Vec<PokemonSlot>,
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

impl BattleStateV1 {
    /// Parses a contract document from JSON.
    ///
    /// Only checks that the shape matches this version's Rust types; semantic checks
    /// ([`BattleStateV1::validate`]) are separate so a caller can parse first and report all
    /// problems at once instead of failing on the first bad field.
    pub fn from_json(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| format!("contract parse error: {e}"))
    }

    /// Validates and serializes to canonical JSON. Deterministic for a given state: the
    /// round-trip gate is `from_json(to_canonical_json(s)).to_canonical_json() == json`.
    pub fn to_canonical_json(&self) -> Result<String, Vec<String>> {
        self.validate()?;
        serde_json::to_string(self).map_err(|e| vec![format!("contract serialize error: {e}")])
    }

    /// Checks every invariant the contract relies on, accumulating all violations.
    ///
    /// Returning the whole list (rather than the first error) is deliberate: a tracking bug
    /// usually shows up in several fields at once, and one run should identify all of them. It
    /// also underpins the gates, which assert that a derived state validates.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errs = Vec::new();

        if self.meta.format != CONTRACT_FORMAT {
            errs.push(format!(
                "meta.format must be {CONTRACT_FORMAT}, got {}",
                self.meta.format
            ));
        }
        if self.meta.version != CONTRACT_VERSION {
            errs.push(format!(
                "meta.version must be {CONTRACT_VERSION}, got {}",
                self.meta.version
            ));
        }
        if self.meta.perspective != "p1" && self.meta.perspective != "p2" {
            errs.push(format!(
                "meta.perspective must be p1 or p2, got {}",
                self.meta.perspective
            ));
        }

        validate_side("sides.one", &self.sides.one, &mut errs);
        validate_side("sides.two", &self.sides.two, &mut errs);

        let w = &self.field.weather;
        if !(-1..=8).contains(&w.turns) {
            errs.push(format!("field.weather.turns out of range: {}", w.turns));
        }
        if !(-1..=8).contains(&self.field.terrain.turns) {
            errs.push(format!(
                "field.terrain.turns out of range: {}",
                self.field.terrain.turns
            ));
        }
        if !(-1..=8).contains(&self.field.trick_room.turns) {
            errs.push(format!(
                "field.trick_room.turns out of range: {}",
                self.field.trick_room.turns
            ));
        }

        let mut weight_sum = 0.0f32;
        for (i, h) in self.belief.hypotheses.iter().enumerate() {
            if !h.weight.is_finite() || !(0.0..=1.0).contains(&h.weight) {
                errs.push(format!("belief.hypotheses[{i}].weight out of range"));
            }
            weight_sum += h.weight;
            if h.team.len() > 6 {
                errs.push(format!("belief.hypotheses[{i}].team has more than 6 slots"));
            }
            for (j, slot) in h.team.iter().enumerate() {
                if let PokemonSlot::Known(p) = slot {
                    validate_pokemon(&format!("belief.hypotheses[{i}].team[{j}]"), p, &mut errs);
                }
            }
        }
        if !self.belief.hypotheses.is_empty() && (weight_sum - 1.0).abs() > 1e-3 {
            errs.push(format!(
                "belief hypothesis weights must sum to 1.0, got {weight_sum}"
            ));
        }

        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs)
        }
    }

    /// The side the state is written from.
    ///
    /// `sides.one` is always the perspective seat, whichever player label that seat has: the
    /// protocol tracker and the request overlay both write it there. So this must not switch on
    /// `meta.perspective`; doing so put our team on the opponent's side whenever we were `p2`.
    pub fn our_side(&self) -> &SideState {
        &self.sides.one
    }

    /// The opponent's side.
    pub fn their_side(&self) -> &SideState {
        &self.sides.two
    }

    /// The side the state is written from, mutably.
    pub fn our_side_mut(&mut self) -> &mut SideState {
        &mut self.sides.one
    }

    /// Fills every unknown slot that has a known species, using the vendored species table.
    ///
    /// Returns the completed state plus one note per slot describing what had to be assumed.
    /// Fails when a slot has no species at all — that is a tracking gap, not something the
    /// contract should paper over.
    pub fn complete(&self) -> Result<(BattleStateV1, Vec<String>), Vec<String>> {
        let mut out = self.clone();
        let mut notes = Vec::new();
        let mut unresolved = Vec::new();

        for (label, side) in [
            ("sides.one", &mut out.sides.one),
            ("sides.two", &mut out.sides.two),
        ] {
            for index in 0..side.team.len() {
                let slot_label = format!("{label}.team[{index}]");
                let species = match &side.team[index] {
                    PokemonSlot::Known(_) => continue,
                    PokemonSlot::Unknown(u) => u.species.clone(),
                };
                if !dex::fill_unknown(&mut side.team[index], &slot_label, &mut notes) {
                    unresolved.push(format!(
                        "{slot_label} has no usable species ({}) — the tracker has not seen it",
                        species.unwrap_or_else(|| "unseen".to_string())
                    ));
                }
            }
        }

        if unresolved.is_empty() {
            Ok((out, notes))
        } else {
            Err(unresolved)
        }
    }

    /// Replaces every [`PokemonSlot::Unknown`] with the matching slot of `hypothesis`,
    /// then re-applies everything we know for certain (revealed HP%, status, item, ability,
    /// Tera type, changed typing and revealed moves).
    ///
    /// Returns a state that is serializable for the simulator, or the list of slots that
    /// could not be filled.
    pub fn determinize(&self, hypothesis: &Hypothesis) -> Result<BattleStateV1, Vec<String>> {
        let mut out = self.clone();
        let mut errs = Vec::new();

        for (side_label, side) in [("sides.one", &mut out.sides.one), ("sides.two", &mut out.sides.two)] {
            for (i, slot) in side.team.iter_mut().enumerate() {
                let unknown = match slot {
                    PokemonSlot::Known(_) => continue,
                    PokemonSlot::Unknown(u) => u.clone(),
                };

                match hypothesis.team.get(i) {
                    Some(PokemonSlot::Known(p)) => {
                        let mut filled = p.clone();
                        apply_revealed(&mut filled, &unknown.revealed);
                        *slot = PokemonSlot::Known(filled);
                    }
                    _ => errs.push(format!(
                        "{side_label}.team[{i}] unresolved: hypothesis has no known Pokémon at that slot"
                    )),
                }
            }
        }

        if errs.is_empty() {
            Ok(out)
        } else {
            Err(errs)
        }
    }

    /// Builds `count` weighted hypotheses for the unknown (species-known) slots.
    ///
    /// Hypothesis 0 is the usage mode (the same set [`BattleStateV1::complete`] would fill),
    /// and the rest are drawn from the usage frequency tables with `seed`. Every hypothesis
    /// covers all six team slots so [`BattleStateV1::determinize`] can resolve both sides:
    /// unknown slots get a concrete Pokémon, known slots are skipped by `determinize` and
    /// carry no weight. Duplicate samples are kept as separate, equally weighted worlds.
    ///
    /// Fails when an unknown slot has no species yet, two sides want different species at the
    /// same index, or a species is not in the vendored table. A species without a usage row gets
    /// the declared defaults, the same fallback [`BattleStateV1::complete`] uses.
    pub fn sample_hypotheses(&self, count: usize, seed: u64) -> Result<Vec<Hypothesis>, Vec<String>> {
        if count == 0 {
            return Err(vec!["determinization count must be at least 1".to_string()]);
        }

        // One entry per team index: the species and revealed facts the hypothesis must cover.
        let mut wanted: Vec<Option<(String, Revealed)>> = vec![None; 6];
        for (side_label, side) in [("sides.one", &self.sides.one), ("sides.two", &self.sides.two)] {
            for (index, slot) in side.team.iter().enumerate() {
                let PokemonSlot::Unknown(unknown) = slot else {
                    continue;
                };
                let Some(species) = unknown.species.clone() else {
                    return Err(vec![format!(
                        "{side_label}.team[{index}] has no species yet; cannot determinize"
                    )]);
                };
                match &wanted[index] {
                    Some((existing, _)) if *existing != species => {
                        return Err(vec![format!(
                            "team slot {index} is '{existing}' on one side and '{species}' on the other; \
                             one hypothesis team cannot cover both"
                        )]);
                    }
                    Some(_) => {}
                    None => wanted[index] = Some((species, unknown.revealed.clone())),
                }
            }
        }

        let mut rng = usage::Rng::new(seed);
        let mut hypotheses = Vec::with_capacity(count);
        for world in 0..count {
            let mut team = Vec::with_capacity(6);
            for slot in &wanted {
                match slot {
                    Some((species, revealed)) => {
                        // A species without a usage row (a rare or low-ladder pick) gets the declared
                        // defaults instead of failing the whole determinization: one missing row
                        // must not drop the battle back to a single assumed set.
                        let assumed = if world == 0 {
                            usage::mode(species, revealed)
                        } else {
                            usage::sample(species, revealed, &mut rng)
                        }
                        .unwrap_or_default();
                        let Some(pokemon) =
                            dex::build_pokemon(species, revealed, dex::DECLARED_LEVEL, &assumed)
                        else {
                            return Err(vec![format!(
                                "species '{species}' is not in the vendored table"
                            )]);
                        };
                        team.push(PokemonSlot::Known(pokemon));
                    }
                    None => team.push(PokemonSlot::Unknown(UnknownSlot {
                        species: None,
                        nickname: None,
                        revealed: Revealed::default(),
                    })),
                }
            }
            hypotheses.push(Hypothesis {
                weight: 1.0 / count as f32,
                label: Some(if world == 0 {
                    "usage-most-likely".to_string()
                } else {
                    format!("usage-sample-{world}")
                }),
                team,
            });
        }
        Ok(hypotheses)
    }

    /// Serializes to poke-engine's state string.
    ///
    /// Fails, with an explanation per slot, when the state still contains unknowns. That is
    /// deliberate: the old pipeline emitted placeholder values here and the search silently
    /// optimized a battle that did not exist.
    pub fn to_poke_engine_state(&self) -> Result<String, Vec<String>> {
        let mut errs = self.validate().err().unwrap_or_default();

        for (label, side) in [("sides.one", &self.sides.one), ("sides.two", &self.sides.two)] {
            for (i, slot) in side.team.iter().enumerate() {
                if let PokemonSlot::Unknown(u) = slot {
                    errs.push(format!(
                        "{label}.team[{i}] is unknown ({}); determinize before serializing",
                        u.species.as_deref().unwrap_or("unseen")
                    ));
                }
            }
        }

        if !errs.is_empty() {
            return Err(errs);
        }

        let mut parts = Vec::with_capacity(6);
        parts.push(poke_side(&self.sides.one)?);
        parts.push(poke_side(&self.sides.two)?);
        parts.push(format!(
            "{};{}",
            poke_weather_token(self.field.weather.kind),
            self.field.weather.turns
        ));
        parts.push(format!(
            "{};{}",
            poke_terrain_token(self.field.terrain.kind),
            self.field.terrain.turns
        ));
        parts.push(format!(
            "{};{}",
            self.field.trick_room.active, self.field.trick_room.turns
        ));
        parts.push(self.meta.team_preview.to_string());

        Ok(parts.join("/"))
    }
}

/// Overwrites a hypothesized Pokémon with the facts we actually observed.
///
/// Used by [`BattleStateV1::determinize`]: the hypothesis supplies the unobservable parts (EVs,
/// nature, unrevealed moves), while HP%, status, item, ability, Tera and revealed moves must come
/// from the battle. Revealed moves are written into their observed slots so the engine's move
/// indices keep matching `last_used_move`.
fn apply_revealed(p: &mut Pokemon, r: &Revealed) {
    if let Some(pct) = r.hp_percent {
        let pct = pct.min(100) as i32;
        let scaled = ((p.max_hp as i32) * pct / 100).clamp(0, p.max_hp as i32);
        p.hp = scaled as i16;
    }
    if let Some(status) = r.status {
        p.status = status;
    }
    if let Some(item) = &r.item {
        p.item = item.clone();
    }
    if let Some(ability) = &r.ability {
        p.ability = ability.clone();
    }
    if let Some(tera) = &r.tera_type {
        p.tera_type = tera.clone();
        p.terastallized = true;
    }
    if let Some(types) = &r.types {
        p.types = types.clone();
    }
    // Revealed moves must occupy the same slots we observed them in.
    for (i, id) in r.moves.iter().enumerate().take(4) {
        if let Some(m) = p.moves.get_mut(i) {
            m.id = id.clone();
            m.revealed = true;
        }
    }
}

/// Validates one side's structure: team size, active index, boost ranges, hazard counts and the
/// per-Pokémon invariants. `label` prefixes every message with a path like `sides.one.team[2]`,
/// so a caller can point at the offending slot.
fn validate_side(label: &str, side: &SideState, errs: &mut Vec<String>) {
    if side.team.len() != 6 {
        errs.push(format!("{label}.team must have exactly 6 slots, got {}", side.team.len()));
    }
    if side.active_index >= 6 {
        errs.push(format!("{label}.active_index out of range: {}", side.active_index));
    }
    if side.substitute_health < 0 {
        errs.push(format!("{label}.substitute_health is negative"));
    }
    for (name, v) in [
        ("attack", side.boosts.attack),
        ("defense", side.boosts.defense),
        ("special_attack", side.boosts.special_attack),
        ("special_defense", side.boosts.special_defense),
        ("speed", side.boosts.speed),
        ("accuracy", side.boosts.accuracy),
        ("evasion", side.boosts.evasion),
    ] {
        if !(-6..=6).contains(&v) {
            errs.push(format!("{label}.boosts.{name} out of range: {v}"));
        }
    }
    for (name, v) in side.conditions.as_pairs() {
        if v < 0 {
            errs.push(format!("{label}.conditions.{name} is negative: {v}"));
        }
    }
    if side.conditions.spikes > 3 {
        errs.push(format!("{label}.conditions.spikes: {} layers", side.conditions.spikes));
    }
    if side.conditions.toxic_spikes > 2 {
        errs.push(format!(
            "{label}.conditions.toxic_spikes: {} layers",
            side.conditions.toxic_spikes
        ));
    }
    for (i, slot) in side.team.iter().enumerate() {
        match slot {
            PokemonSlot::Known(p) => validate_pokemon(&format!("{label}.team[{i}]"), p, errs),
            PokemonSlot::Unknown(u) => {
                if let Some(pct) = u.revealed.hp_percent {
                    if pct > 100 {
                        errs.push(format!("{label}.team[{i}].revealed.hp_percent > 100"));
                    }
                }
            }
        }
    }
    if let Err(e) = side.last_used_move.poke_serialize() {
        errs.push(format!("{label}.{e}"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for name in &side.volatile_statuses {
        if !POKE_VOLATILES.contains(&name.as_str()) {
            errs.push(format!(
                "{label}.volatile_statuses has a name poke-engine does not know: {name}"
            ));
        }
        if !seen.insert(name) {
            errs.push(format!("{label}.volatile_statuses lists {name} twice"));
        }
    }
}

/// Validates the fields of a known Pokémon that the simulator will trust.
///
/// The checks are the ones whose violation produces a *silently different search* rather than a
/// crash: HP outside `0..=max_hp`, stats that are zero, a move list that is not four long, PP
/// outside the engine's range, or EVs above 252.
fn validate_pokemon(label: &str, p: &Pokemon, errs: &mut Vec<String>) {
    if p.species.is_empty() {
        errs.push(format!("{label}.species is empty"));
    }
    if !(1..=100).contains(&p.level) {
        errs.push(format!("{label}.level out of range: {}", p.level));
    }
    if p.max_hp <= 0 {
        errs.push(format!("{label}.max_hp must be positive"));
    }
    if p.hp < 0 || p.hp > p.max_hp {
        errs.push(format!("{label}.hp {} out of 0..={}", p.hp, p.max_hp));
    }
    if !p.weight_kg.is_finite() || p.weight_kg < 0.0 {
        errs.push(format!("{label}.weight_kg invalid: {}", p.weight_kg));
    }
    if p.moves.len() != 4 {
        errs.push(format!("{label}.moves must have exactly 4 entries"));
    }
    for m in &p.moves {
        if m.id.is_empty() {
            errs.push(format!("{label} has an empty move id"));
        }
        if !(0..=64).contains(&m.pp) {
            errs.push(format!("{label} move {} has pp {}", m.id, m.pp));
        }
    }
    if let Some(evs) = p.evs {
        if evs.iter().any(|e| *e > 252) {
            errs.push(format!("{label}.evs exceed 252"));
        }
    }
    if p.types.primary.is_empty() || p.base_types.primary.is_empty() {
        errs.push(format!("{label} is missing types"));
    }
}

impl SideConditions {
    /// Field name/value pairs, used only to produce readable validation errors.
    fn as_pairs(&self) -> Vec<(&'static str, i8)> {
        vec![
            ("aurora_veil", self.aurora_veil),
            ("crafty_shield", self.crafty_shield),
            ("healing_wish", self.healing_wish),
            ("light_screen", self.light_screen),
            ("lucky_chant", self.lucky_chant),
            ("lunar_dance", self.lunar_dance),
            ("mat_block", self.mat_block),
            ("mist", self.mist),
            ("protect", self.protect),
            ("quick_guard", self.quick_guard),
            ("reflect", self.reflect),
            ("safeguard", self.safeguard),
            ("spikes", self.spikes),
            ("stealth_rock", self.stealth_rock),
            ("sticky_web", self.sticky_web),
            ("tailwind", self.tailwind),
            ("toxic_count", self.toxic_count),
            ("toxic_spikes", self.toxic_spikes),
            ("wide_guard", self.wide_guard),
        ]
    }
}

// ---------------------------------------------------------------------------
// poke-engine serialization
// ---------------------------------------------------------------------------

/// poke-engine's canonical tokens are uppercase (verified by Gate B).
fn poke_weather_token(kind: WeatherKind) -> &'static str {
    match kind {
        WeatherKind::None => "NONE",
        WeatherKind::Sun => "SUN",
        WeatherKind::Rain => "RAIN",
        WeatherKind::Sand => "SAND",
        WeatherKind::Snow => "SNOW",
    }
}

fn poke_terrain_token(kind: TerrainKind) -> &'static str {
    // poke-engine's `Terrain` variant names are the full words; a bare `GRASSY` makes
    // `State::deserialize` panic (confirmed against the crate, issue found by `eval_state`).
    match kind {
        TerrainKind::None => "NONE",
        TerrainKind::Electric => "ELECTRICTERRAIN",
        TerrainKind::Grassy => "GRASSYTERRAIN",
        TerrainKind::Misty => "MISTYTERRAIN",
        TerrainKind::Psychic => "PSYCHICTERRAIN",
    }
}

/// Serializes one side into poke-engine's `=`-delimited side record.
///
/// Layout: six Pokémon records, then active index, side conditions, a volatile bitset (always
/// empty today), volatile durations, Substitute HP, seven boosts, Wish, Future Sight, the four
/// switch flags, last-used move and the slow-U-turn flag. Field count is asserted by Gate A.
fn poke_side(side: &SideState) -> Result<String, Vec<String>> {
    let mut fields: Vec<String> = Vec::with_capacity(29);

    for slot in &side.team {
        match slot {
            PokemonSlot::Known(p) => fields.push(poke_pokemon(p)),
            PokemonSlot::Unknown(u) => {
                return Err(vec![format!(
                    "unknown slot in {} cannot be serialized ({})",
                    side.player,
                    u.species.as_deref().unwrap_or("unseen")
                )]);
            }
        }
    }

    fields.push(side.active_index.to_string());
    fields.push(side.conditions.poke_serialize());
    fields.push(poke_volatiles(&side.volatile_statuses));
    fields.push(format!(
        "{};{};{};{};{};{}",
        side.volatile_durations.confusion,
        side.volatile_durations.encore,
        side.volatile_durations.lockedmove,
        side.volatile_durations.slowstart,
        side.volatile_durations.taunt,
        side.volatile_durations.yawn,
    ));
    fields.push(side.substitute_health.to_string());
    fields.push(side.boosts.attack.to_string());
    fields.push(side.boosts.defense.to_string());
    fields.push(side.boosts.special_attack.to_string());
    fields.push(side.boosts.special_defense.to_string());
    fields.push(side.boosts.speed.to_string());
    fields.push(side.boosts.accuracy.to_string());
    fields.push(side.boosts.evasion.to_string());
    fields.push(side.wish.turns.to_string());
    fields.push(side.wish.hp.to_string());
    fields.push(side.future_sight.turns.to_string());
    fields.push(side.future_sight.user_index.to_string());
    fields.push(side.force_switch.to_string());
    fields.push("NONE".to_string()); // switch_out_move_second_saved_move
    fields.push(side.baton_passing.to_string());
    fields.push(side.shed_tailing.to_string());
    fields.push(side.force_trapped.to_string());
    fields.push(
        side.last_used_move
            .poke_serialize()
            .map_err(|e| vec![e])?,
    );
    fields.push(side.slow_uturn.to_string());

    Ok(fields.join("="))
}

/// Formats the volatile-status bitset the way poke-engine's own `serialize` does: engine names
/// separated by `:`. Sorted and de-duplicated so the output is deterministic.
fn poke_volatiles(names: &[String]) -> String {
    if names.is_empty() {
        return String::new();
    }
    let mut sorted: Vec<&str> = names.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out = String::new();
    for name in sorted {
        out.push_str(name);
        out.push(':');
    }
    out
}

/// Every volatile-status name this contract may write into poke-engine's bitset.
///
/// Must stay a subset of poke-engine's `PokemonVolatileStatus` variants: the engine panics on a
/// name it does not know, so `validate()` rejects anything outside this list before serialization.
pub const POKE_VOLATILES: &[&str] = &[
    "BOUNCE",
    "CONFUSION",
    "CURSE",
    "DIG",
    "DIVE",
    "ELECTROSHOT",
    "ENCORE",
    "FLY",
    "FOCUSENERGY",
    "FREEZESHOCK",
    "GEOMANCY",
    "ICEBURN",
    "LEECHSEED",
    "LOCKEDMOVE",
    "METEORBEAM",
    "PARTIALLYTRAPPED",
    "PERISH1",
    "PERISH2",
    "PERISH3",
    "PERISH4",
    "PHANTOMFORCE",
    "PROTOSYNTHESISATK",
    "PROTOSYNTHESISDEF",
    "PROTOSYNTHESISSPA",
    "PROTOSYNTHESISSPD",
    "PROTOSYNTHESISSPE",
    "QUARKDRIVEATK",
    "QUARKDRIVEDEF",
    "QUARKDRIVESPA",
    "QUARKDRIVESPD",
    "QUARKDRIVESPE",
    "RAZORWIND",
    "SHADOWFORCE",
    "SKULLBASH",
    "SKYDROP",
    "SKYATTACK",
    "SLOWSTART",
    "SOLARBEAM",
    "SOLARBLADE",
    "SUBSTITUTE",
    "TAUNT",
    "TYPECHANGE",
    "YAWN",
];

/// Serializes one Pokémon into poke-engine's `,`-delimited record.
///
/// Two normalizations matter: ids are upper-cased (the engine's canonical spelling) and a `None`
/// EV spread is materialized as the engine's own 85-everywhere default, so our output is
/// byte-identical to what `State::deserialize(...).serialize()` would produce.
fn poke_pokemon(p: &Pokemon) -> String {
    // `None` means "the engine's default spread". poke-engine expands that to an explicit
    // 85-in-every-stat spread when it normalizes, so we materialize the same values here and
    // the serialized form is canonical rather than merely equivalent.
    let evs = match p.evs {
        Some(evs) => evs
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(";"),
        None => "85;85;85;85;85;85".to_string(),
    };

    let moves = (0..4)
        .map(|i| match p.moves.get(i) {
            Some(m) => format!("{};{};{}", m.id, m.disabled, m.pp),
            None => "NONE;false;0".to_string(),
        })
        .collect::<Vec<_>>()
        .join(",");

    let fields: Vec<String> = vec![
        p.species.to_ascii_uppercase(),
        p.level.to_string(),
        p.types.primary.to_ascii_uppercase(),
        p.types.secondary.to_ascii_uppercase(),
        p.base_types.primary.to_ascii_uppercase(),
        p.base_types.secondary.to_ascii_uppercase(),
        p.hp.to_string(),
        p.max_hp.to_string(),
        p.ability.clone(),
        p.base_ability.clone(),
        p.item.clone(),
        p.nature.clone(),
        evs,
        p.stats.attack.to_string(),
        p.stats.defense.to_string(),
        p.stats.special_attack.to_string(),
        p.stats.special_defense.to_string(),
        p.stats.speed.to_string(),
        p.status.poke_token().to_string(),
        p.rest_turns.to_string(),
        p.sleep_turns.to_string(),
        p.weight_kg.to_string(),
        moves,
        p.mega_evolved.to_string(),
        p.terastallized.to_string(),
        p.tera_type.to_ascii_uppercase(),
    ];

    fields.join(",")
}

// ---------------------------------------------------------------------------
// Normalization helpers, shared with the protocol parser
// ---------------------------------------------------------------------------

/// `Ting-Lu` -> `tinglu`, `Slowking-Galar` -> `slowkinggalar`.
pub fn species_id(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

/// `Stealth Rock` -> `STEALTHROCK`, `Hidden Power Fire 70` -> `HIDDENPOWERFIRE70`.
pub fn choice_id(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_uppercase()
}

/// `Sand Stream` -> `SANDSTREAM`, `Life Orb` -> `LIFEORB`.
pub fn identifier_id(name: &str) -> String {
    choice_id(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn species_and_choice_normalization() {
        assert_eq!(species_id("Ting-Lu"), "tinglu");
        assert_eq!(species_id("Slowking-Galar"), "slowkinggalar");
        assert_eq!(choice_id("Hidden Power Fire 70"), "HIDDENPOWERFIRE70");
        assert_eq!(identifier_id("Vessel of Ruin"), "VESSELOFRUIN");
    }

    #[test]
    fn unknown_slots_block_serialization_with_a_reason() {
        let state = sample::sample_state_with_unknowns();
        let errs = state.to_poke_engine_state().unwrap_err();
        assert!(
            errs.iter().any(|e| e.contains("determinize before serializing")),
            "expected a determinization hint, got {errs:?}"
        );
    }
}
