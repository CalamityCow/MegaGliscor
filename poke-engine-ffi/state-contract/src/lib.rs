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

// ---------------------------------------------------------------------------
// Document
// ---------------------------------------------------------------------------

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
    pub turn: u32,
    pub team_preview: bool,
    /// Semantic protocol lines the producer could not interpret. Empty is the goal: it makes
    /// silent state loss visible instead of invisible.
    pub unparsed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sides {
    pub one: SideState,
    pub two: SideState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SideState {
    pub player: String,
    pub name: String,
    pub active_index: u8,
    /// Exactly six slots, in team-preview order.
    pub team: Vec<PokemonSlot>,
    pub conditions: SideConditions,
    pub volatile_durations: VolatileDurations,
    pub substitute_health: i16,
    pub boosts: Boosts,
    pub wish: Wish,
    pub future_sight: FutureSight,
    pub force_switch: bool,
    pub force_trapped: bool,
    pub baton_passing: bool,
    pub shed_tailing: bool,
    pub slow_uturn: bool,
    pub last_used_move: LastUsedMove,
}

/// A team slot is either fully known (serializable) or partially known (not serializable).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PokemonSlot {
    Known(Pokemon),
    Unknown(UnknownSlot),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnknownSlot {
    /// Normalized species id when the Pokémon has been seen, else `None`.
    pub species: Option<String>,
    pub nickname: Option<String>,
    pub revealed: Revealed,
}

/// The facts that are certain about an [`UnknownSlot`]. The belief layer conditions on these.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Revealed {
    pub hp_percent: Option<u8>,
    pub status: Option<Status>,
    pub moves: Vec<String>,
    pub item: Option<String>,
    pub ability: Option<String>,
    pub tera_type: Option<String>,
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
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pokemon {
    /// Normalized species id, lowercase alphanumeric (`gliscor`, `tinglu`, `slowkinggalar`).
    pub species: String,
    pub nickname: Option<String>,
    pub level: u8,
    pub types: TypePair,
    pub base_types: TypePair,
    pub hp: i16,
    pub max_hp: i16,
    /// Normalized ability id, `NONE` when unknown to the engine.
    pub ability: String,
    pub base_ability: String,
    pub item: String,
    pub nature: String,
    /// `None` means "use the engine default spread".
    pub evs: Option<[u8; 6]>,
    pub stats: Stats,
    pub status: Status,
    pub rest_turns: i8,
    pub sleep_turns: i8,
    pub weight_kg: f32,
    /// Always four entries; `id == "NONE"` for an empty slot.
    pub moves: Vec<MoveState>,
    pub mega_evolved: bool,
    pub terastallized: bool,
    pub tera_type: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypePair {
    pub primary: String,
    pub secondary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub attack: i16,
    pub defense: i16,
    pub special_attack: i16,
    pub special_defense: i16,
    pub speed: i16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoveState {
    /// Normalized choice id, uppercase alphanumeric (`PSYCHIC`, `HIDDENPOWERFIRE70`).
    pub id: String,
    pub pp: i8,
    pub disabled: bool,
    /// False for a move the opponent has not been seen using.
    pub revealed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    None,
    Burn,
    Sleep,
    Freeze,
    Paralyze,
    Poison,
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
pub struct SideConditions {
    pub aurora_veil: i8,
    pub crafty_shield: i8,
    pub healing_wish: i8,
    pub light_screen: i8,
    pub lucky_chant: i8,
    pub lunar_dance: i8,
    pub mat_block: i8,
    pub mist: i8,
    pub protect: i8,
    pub quick_guard: i8,
    pub reflect: i8,
    pub safeguard: i8,
    pub spikes: i8,
    pub stealth_rock: i8,
    pub sticky_web: i8,
    pub tailwind: i8,
    pub toxic_count: i8,
    pub toxic_spikes: i8,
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
pub struct VolatileDurations {
    pub confusion: i8,
    pub encore: i8,
    pub lockedmove: i8,
    pub slowstart: i8,
    pub taunt: i8,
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
    None,
    Move,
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
pub struct FieldState {
    pub weather: Weather,
    pub terrain: Terrain,
    pub trick_room: TrickRoom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeatherKind {
    None,
    Sun,
    Rain,
    Sand,
    Snow,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Weather {
    pub kind: WeatherKind,
    /// `-1` for an indefinite or inactive weather.
    pub turns: i8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerrainKind {
    None,
    Electric,
    Grassy,
    Misty,
    Psychic,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Terrain {
    pub kind: TerrainKind,
    pub turns: i8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    pub label: Option<String>,
    /// Determinization of the opponent's six slots, in team-preview order.
    pub team: Vec<PokemonSlot>,
}

// ---------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------

impl BattleStateV1 {
    pub fn from_json(text: &str) -> Result<Self, String> {
        serde_json::from_str(text).map_err(|e| format!("contract parse error: {e}"))
    }

    /// Validates and serializes to canonical JSON. Deterministic for a given state: the
    /// round-trip gate is `from_json(to_canonical_json(s)).to_canonical_json() == json`.
    pub fn to_canonical_json(&self) -> Result<String, Vec<String>> {
        self.validate()?;
        serde_json::to_string(self).map_err(|e| vec![format!("contract serialize error: {e}")])
    }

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
    pub fn our_side(&self) -> &SideState {
        if self.meta.perspective == "p1" {
            &self.sides.one
        } else {
            &self.sides.two
        }
    }

    /// The opponent's side.
    pub fn their_side(&self) -> &SideState {
        if self.meta.perspective == "p1" {
            &self.sides.two
        } else {
            &self.sides.one
        }
    }

    /// The side the state is written from, mutably.
    pub fn our_side_mut(&mut self) -> &mut SideState {
        if self.meta.perspective == "p1" {
            &mut self.sides.one
        } else {
            &mut self.sides.two
        }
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
    /// Tera type and revealed moves).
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
    // Revealed moves must occupy the same slots we observed them in.
    for (i, id) in r.moves.iter().enumerate().take(4) {
        if let Some(m) = p.moves.get_mut(i) {
            m.id = id.clone();
            m.revealed = true;
        }
    }
}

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
}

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
    match kind {
        TerrainKind::None => "NONE",
        TerrainKind::Electric => "ELECTRIC",
        TerrainKind::Grassy => "GRASSY",
        TerrainKind::Misty => "MISTY",
        TerrainKind::Psychic => "PSYCHIC",
    }
}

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
    // Volatile statuses are a colon-delimited bitset; empty until the tracker fills them.
    fields.push(String::new());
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
