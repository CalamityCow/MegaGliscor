//! Showdown protocol -> [`BattleStateV1`] tracker.
//!
//! This is deliberately honest rather than complete: a line whose meaning we do not model is
//! recorded in `meta.unparsed` instead of being dropped or guessed at. `meta.unparsed` is the
//! state-loss metric the M1 tracker has to drive to zero.
//!
//! What it models: team preview rosters, switches/drags/replacements, moves, damage, healing,
//! status, boosts, weather, terrain, Trick Room, side conditions (including Court Change's
//! swap), Tera type, items, abilities, Substitute, Future Sight, faints and turn count. What it
//! does not (yet): most volatile statuses, Wish bookkeeping, and per-move PP for the opponent.

use crate::*;
use std::collections::BTreeMap;

/// Protocol commands that carry no state the contract models.
///
/// Kept as a separate list (rather than a `_ => {}` catch-all) so that a genuinely new command
/// lands in `unparsed` and becomes visible; only known-irrelevant commands are swallowed here.
const NOISE: &[&str] = &[
    "init",
    "win",
    "tie",
    "t:",
    "inactive",
    "inactiveoff",
    "title",
    "teampreview",
    "start",
    "upkeep",
    "request",
    "chat",
    "c",
    "j",
    "l",
    "n",
    "uhtml",
    "bigerror",
    "error",
    "debug",
    "-anim",
    "-crit",
    "-supereffective",
    "-resisted",
    "-immune",
    "-miss",
    "-fail",
    "-hint",
    "-ohko",
    "-hitcount",
    "-combine",
    "-waiting",
    "-message",
    "-notarget",
    "-nothing",
    "-asleep",
    "-not",
    "-center",
];

/// One team slot during replay. Everything is optional because the protocol reveals it lazily;
/// `None` means "not observed", never "zero".
#[derive(Debug, Clone)]
struct Slot {
    /// Species id from team preview or the first switch-in.
    species: Option<String>,
    /// Nickname used to match `p1a: Nick` targets; `None` until the slot is seen.
    nickname: Option<String>,
    /// Current HP in points, from a `|switch|`/`|-damage|` condition string.
    hp: Option<i16>,
    /// Maximum HP, only known once a condition string shows `cur/max`.
    max_hp: Option<i16>,
    /// Major status from the condition suffix or `|-status|`.
    status: Status,
    /// Item id once revealed; `NONE` after consumption.
    item: Option<String>,
    /// Ability id once revealed by `|-ability|`.
    ability: Option<String>,
    /// Tera type from `|-terastallize|`.
    tera_type: Option<String>,
    /// Revealed moves, in observation order, capped at four.
    moves: Vec<String>,
}

impl Default for Slot {
    fn default() -> Self {
        Slot {
            species: None,
            nickname: None,
            hp: None,
            max_hp: None,
            status: Status::None,
            item: None,
            ability: None,
            tera_type: None,
            moves: Vec::new(),
        }
    }
}

/// Mutable replay state for one seat. Converted to a [`SideState`] only at the end of
/// [`parse_log`], so intermediate steps can be sloppy about representation.
#[derive(Debug, Clone)]
struct SideTrack {
    /// `"p1"` or `"p2"`.
    player: String,
    /// Display name from `|player|`.
    name: String,
    /// Species in team-preview order; the index is the canonical slot number.
    roster: Vec<String>,
    /// Six slots, aligned with `roster` once team preview has been seen.
    slots: Vec<Slot>,
    /// Nickname -> slot index. BTreeMap only because it keeps debug output deterministic.
    nicks: BTreeMap<String, usize>,
    /// Index of the active slot.
    active: usize,
    /// Hazards/screens for this side.
    cond: SideConditions,
    /// Boosts for the active Pokémon; reset on switch-out.
    boosts: Boosts,
    /// Substitute HP for the active Pokémon.
    sub: i16,
    /// Volatile counters for the active Pokémon.
    durations: VolatileDurations,
    /// Last action by the active Pokémon.
    last: LastUsedMove,
    /// Pending Future Sight used by this side, counted the way poke-engine counts it.
    future_sight: FutureSight,
    /// Whether the current switch-in was a Baton Pass (boosts must survive).
    baton_passing: bool,
}

impl SideTrack {
    /// A side with six empty slots and default field state.
    fn new(player: &str) -> Self {
        SideTrack {
            player: player.to_string(),
            name: String::new(),
            roster: Vec::new(),
            slots: (0..6).map(|_| Slot::default()).collect(),
            nicks: BTreeMap::new(),
            active: 0,
            cond: SideConditions::default(),
            boosts: Boosts::default(),
            sub: 0,
            durations: VolatileDurations::default(),
            last: LastUsedMove::default(),
            future_sight: FutureSight::default(),
            baton_passing: false,
        }
    }

    /// Resolves a nickname to its team slot, preferring the team-preview order.
    fn slot_for(&mut self, nick: &str, species: &str) -> usize {
        if let Some(idx) = self.nicks.get(nick) {
            return *idx;
        }
        let idx = self
            .roster
            .iter()
            .position(|s| s == species)
            .filter(|i| self.slots.get(*i).is_some())
            .unwrap_or_else(|| {
                self.slots
                    .iter()
                    .position(|s| s.species.is_none())
                    .unwrap_or(0)
            });
        if let Some(slot) = self.slots.get_mut(idx) {
            slot.species = Some(species.to_string());
            slot.nickname = Some(nick.to_string());
        }
        self.nicks.insert(nick.to_string(), idx);
        idx
    }

    /// Clears the per-active-Pokémon state when the active Pokémon leaves the field.
    ///
    /// Boosts, Substitute and volatile counters do not follow a Pokémon to the bench, so
    /// carrying them over would make the next switch-in incorrectly strong. Baton Pass is the
    /// one exception and skips this call in [`Tracker::on_switch`].
    fn reset_on_switch_out(&mut self) {
        self.boosts = Boosts::default();
        self.sub = 0;
        self.durations = VolatileDurations::default();
    }
}

/// The replay machine: one instance per `parse_log` call, fed lines in order.
///
/// Both seats are tracked regardless of perspective, so the same log can be replayed from either
/// side without re-parsing; [`Tracker::finish`] does the final seat swap.
struct Tracker {
    /// Seat the resulting [`BattleStateV1`] will be written from.
    perspective: String,
    p1: SideTrack,
    p2: SideTrack,
    weather: Weather,
    terrain: Terrain,
    trick_room: TrickRoom,
    /// Latest `|turn|` value, monotonically replaced (never inferred).
    turn: u32,
    /// Lines that matched no handler. This is the state-loss metric, not a debug aid.
    unparsed: Vec<String>,
}

impl Tracker {
    /// Creates an empty tracker for `perspective` (`"p1"`/`"p2"`; anything else behaves as p1).
    fn new(perspective: &str) -> Self {
        Tracker {
            perspective: perspective.to_string(),
            p1: SideTrack::new("p1"),
            p2: SideTrack::new("p2"),
            weather: Weather {
                kind: WeatherKind::None,
                turns: -1,
            },
            terrain: Terrain {
                kind: TerrainKind::None,
                turns: 0,
            },
            trick_room: TrickRoom::default(),
            turn: 0,
            unparsed: Vec::new(),
        }
    }

    /// Resolves `"p1"`/`"p2"` to its side. `None` for any other token (spectator slots, malformed
    /// lines), which callers turn into an `unparsed` entry where it matters.
    fn side(&mut self, player: &str) -> Option<&mut SideTrack> {
        match player {
            "p1" => Some(&mut self.p1),
            "p2" => Some(&mut self.p2),
            _ => None,
        }
    }

    /// Consumes one protocol line.
    ///
    /// The dispatch table is intentionally one flat `match` on the command token: it is the
    /// complete list of what the tracker models, and anything absent from it falls through to
    /// `unparsed` (via [NOISE] for known-irrelevant commands). Adding a case here is the whole
    /// process for teaching the tracker a new mechanic.
    fn line(&mut self, raw: &str) {
        let raw = raw.trim_end_matches('\r');
        if raw.trim().is_empty() {
            return;
        }
        let parts: Vec<&str> = raw.split('|').collect();
        if parts.len() < 2 {
            self.unparsed.push(raw.to_string());
            return;
        }

        match parts[1] {
            "player" => {
                if let Some(side) = parts.get(2).and_then(|p| self.side(p)) {
                    side.name = parts.get(3).unwrap_or(&"").to_string();
                }
            }
            "poke" => {
                // Team preview tells us the whole roster, by species, before anything appears.
                // Record it against the slot so an as-yet-unseen Pokémon is still identifiable
                // instead of being a nameless slot the contract cannot complete.
                if let (Some(player), Some(details)) = (parts.get(2), parts.get(3)) {
                    let species = species_id(species_of(details));
                    if let Some(side) = self.side(player) {
                        if !side.roster.contains(&species) {
                            let index = side.roster.len();
                            side.roster.push(species.clone());
                            if let Some(slot) = side.slots.get_mut(index) {
                                slot.species = Some(species);
                            }
                        }
                    }
                }
            }
            "switch" | "drag" | "replace" => self.on_switch(&parts, raw),
            "move" => self.on_move(&parts, raw),
            "faint" => {
                if let Some((player, nick)) = parts.get(2).and_then(|t| target(t)) {
                    if let Some(side) = self.side(player) {
                        let dummy = String::new();
                        let idx = side.slot_for(nick, &dummy);
                        if let Some(slot) = side.slots.get_mut(idx) {
                            slot.hp = Some(0);
                        }
                    }
                }
            }
            "turn" => {
                self.turn = parts.get(2).and_then(|t| t.parse().ok()).unwrap_or(self.turn);
                self.tick_future_sight();
            }
            "-damage" | "-heal" | "-sethp" => self.on_hp(&parts, raw),
            "-status" => self.on_status(&parts, raw),
            "-curestatus" => self.on_curestatus(&parts),
            "-boost" | "-unboost" | "-setboost" | "-clearboost" => self.on_boost(&parts, raw),
            "-weather" => self.on_weather(&parts),
            "-fieldstart" | "-fieldend" => self.on_field(&parts, raw),
            "-sidestart" | "-sideend" => self.on_side_condition(&parts, raw),
            "-swapsideconditions" => self.on_swap_side_conditions(),
            "-terastallize" => self.on_tera(&parts),
            "-item" | "-enditem" => self.on_item(&parts),
            "-ability" => self.on_ability(&parts),
            "-start" | "-end" => self.on_volatile(&parts),
            _ if NOISE.contains(&parts[1]) => {}
            _ => self.unparsed.push(raw.to_string()),
        }
    }

    /// Freezes the replay into a contract document, swapping the seats so `sides.one` is always
    /// the perspective seat. `team_preview` is left false here; the request overlay sets it from
    /// the authoritative request.
    fn finish(self) -> BattleStateV1 {
        let (mine, theirs) = if self.perspective == "p2" {
            (&self.p2, &self.p1)
        } else {
            (&self.p1, &self.p2)
        };

        BattleStateV1 {
            meta: Meta {
                format: CONTRACT_FORMAT.to_string(),
                version: CONTRACT_VERSION,
                generator: "state-contract/protocol".to_string(),
                perspective: if self.perspective == "p2" {
                    "p2".to_string()
                } else {
                    "p1".to_string()
                },
                turn: self.turn,
                team_preview: false,
                unparsed: self.unparsed,
            },
            sides: Sides {
                one: side_state(mine),
                two: side_state(theirs),
            },
            field: FieldState {
                weather: self.weather,
                terrain: self.terrain,
                trick_room: self.trick_room,
            },
            belief: Belief::default(),
        }
    }
}

/// Replays a Showdown protocol log into a contract state from `perspective`'s seat.
pub fn parse_log(log: &str, perspective: &str) -> BattleStateV1 {
    let mut tracker = Tracker::new(perspective);
    for line in log.lines() {
        tracker.line(line);
    }
    tracker.finish()
}

/// Converts a replayed side into its contract form.
///
/// Every slot is emitted as [`PokemonSlot::Unknown`]: replay alone never justifies claiming a
/// full set, so the belief/`complete` layer must fill it before serialization. Facts observed
/// are carried in [`Revealed`].
fn side_state(side: &SideTrack) -> SideState {
    let team = side
        .slots
        .iter()
        .map(|slot| {
            PokemonSlot::Unknown(UnknownSlot {
                species: slot.species.clone(),
                nickname: slot.nickname.clone(),
                revealed: Revealed {
                    hp_percent: match (slot.hp, slot.max_hp) {
                        (Some(hp), Some(max)) if max > 0 => {
                            Some((((hp as i32) * 100) / (max as i32)).clamp(0, 100) as u8)
                        }
                        _ => None,
                    },
                    status: if slot.status == Status::None {
                        None
                    } else {
                        Some(slot.status)
                    },
                    moves: slot.moves.clone(),
                    item: slot.item.clone(),
                    ability: slot.ability.clone(),
                    tera_type: slot.tera_type.clone(),
                },
            })
        })
        .collect();

    SideState {
        player: side.player.clone(),
        name: side.name.clone(),
        active_index: side.active as u8,
        team,
        conditions: side.cond.clone(),
        volatile_durations: side.durations.clone(),
        substitute_health: side.sub,
        boosts: side.boosts.clone(),
        wish: Wish::default(),
        future_sight: side.future_sight.clone(),
        force_switch: false,
        force_trapped: false,
        baton_passing: side.baton_passing,
        shed_tailing: false,
        slow_uturn: false,
        last_used_move: side.last.clone(),
    }
}

// --- field parsing helpers -------------------------------------------------

/// `p1a: Gliscor` -> `("p1", "Gliscor")`.
fn target(field: &str) -> Option<(&str, &str)> {
    let player = field.get(0..2)?;
    if player != "p1" && player != "p2" {
        return None;
    }
    let nick = field.split_once(": ").map(|(_, n)| n).unwrap_or("");
    Some((player, nick.trim()))
}

/// `p2: calamitycow` -> `p2`.
fn side_player(field: &str) -> Option<&str> {
    let player = field.get(0..2)?;
    if player == "p1" || player == "p2" {
        Some(player)
    } else {
        None
    }
}

/// `Gliscor, L50, M` -> `Gliscor`.
fn species_of(details: &str) -> &str {
    details.split(',').next().unwrap_or(details).trim()
}

/// Maps Showdown's three-letter status token to the contract enum. Unknown tokens (including
/// the empty string) return `None` so the caller can leave the previous status untouched.
fn status_from_token(token: &str) -> Option<Status> {
    match token {
        "brn" => Some(Status::Burn),
        "par" => Some(Status::Paralyze),
        "slp" => Some(Status::Sleep),
        "frz" => Some(Status::Freeze),
        "psn" => Some(Status::Poison),
        "tox" => Some(Status::Toxic),
        _ => None,
    }
}

/// Applies a Showdown condition string (`"120/353 brn"`, `"0 fnt"`, `"45/100 tox"`) to a slot.
///
/// HP and status are independent parts: a condition may carry either, both, or neither. Parse
/// failures are ignored rather than clearing known values, because a partial update is better
/// than losing information.
fn apply_condition(slot: &mut Slot, condition: &str) {
    let mut tokens = condition.split_whitespace();
    if let Some(hp_part) = tokens.next() {
        if hp_part == "0" || hp_part == "fnt" {
            slot.hp = Some(0);
        } else if let Some((hp, max)) = hp_part.split_once('/') {
            slot.hp = hp.parse().ok();
            slot.max_hp = max.parse().ok();
        }
    }
    for token in tokens {
        if let Some(status) = status_from_token(token) {
            slot.status = status;
        }
    }
}

/// `move: Stealth Rock` -> `Stealth Rock`.
fn strip_move_prefix(field: &str) -> &str {
    field.trim().strip_prefix("move: ").unwrap_or(field.trim())
}

/// Maps a protocol stat token (`atk`, `spa`, `accuracy`, ...) to its field.
///
/// Returning a reference lets the caller do `*field = (current + amount).clamp(-6, 6)` without a
/// second match; an unrecognised token yields `None` and is reported as unparsed.
fn boost_field<'a>(boosts: &'a mut Boosts, stat: &str) -> Option<&'a mut i8> {
    match stat {
        "atk" => Some(&mut boosts.attack),
        "def" => Some(&mut boosts.defense),
        "spa" => Some(&mut boosts.special_attack),
        "spd" => Some(&mut boosts.special_defense),
        "spe" => Some(&mut boosts.speed),
        "accuracy" => Some(&mut boosts.accuracy),
        "evasion" => Some(&mut boosts.evasion),
        _ => None,
    }
}

impl Tracker {
    /// Handles `switch`, `drag` and `replace`.
    ///
    /// Three details are load-bearing:
    /// - Baton Pass preserves boosts/Substitute, so the reset is skipped when the raw line says so
    ///   (Showdown does not add a separate marker);
    /// - the condition string on the switch line is the first reliable HP/max-HP for that slot;
    /// - `last_used_move` is recorded as a switch for Encore-style inference.
    fn on_switch(&mut self, parts: &[&str], raw: &str) {
        let Some((player, nick)) = parts.get(2).and_then(|t| target(t)) else {
            self.unparsed.push(raw.to_string());
            return;
        };
        let Some(details) = parts.get(3) else {
            self.unparsed.push(raw.to_string());
            return;
        };
        let species = species_id(species_of(details));
        let condition = parts.get(4).copied().unwrap_or("");
        let baton = raw.contains("Baton Pass");

        let Some(side) = self.side(player) else {
            return;
        };
        if !baton {
            side.reset_on_switch_out();
        }
        let idx = side.slot_for(nick, &species);
        if let Some(slot) = side.slots.get_mut(idx) {
            apply_condition(slot, condition);
        }
        side.active = idx;
        side.baton_passing = baton;
        side.last = LastUsedMove {
            kind: LastUsedMoveKind::Switch,
            index: Some(idx as u8),
        };
    }

    /// Handles `|move|`: records the move on the user's slot and updates `last_used_move`.
    ///
    /// The move index is the position in the revealed-move list, which is the best available
    /// stand-in for the real move slot: Showdown never tells us the true slot order, and the
    /// simulator only needs the index for Encore/last-move mechanics. Moves beyond the fourth
    /// distinct one are ignored (a Pokémon cannot legally have five).
    fn on_move(&mut self, parts: &[&str], raw: &str) {
        let Some((player, nick)) = parts.get(2).and_then(|t| target(t)) else {
            self.unparsed.push(raw.to_string());
            return;
        };
        let Some(name) = parts.get(3) else {
            self.unparsed.push(raw.to_string());
            return;
        };
        let id = choice_id(name);

        let Some(side) = self.side(player) else {
            return;
        };
        let idx = side.nicks.get(nick).copied().unwrap_or(side.active);
        let mut move_index = 0usize;
        if let Some(slot) = side.slots.get_mut(idx) {
            if !slot.moves.contains(&id) && slot.moves.len() < 4 {
                slot.moves.push(id.clone());
            }
            move_index = slot.moves.iter().position(|m| *m == id).unwrap_or(0).min(3);
        }
        if idx == side.active {
            side.last = LastUsedMove {
                kind: LastUsedMoveKind::Move,
                index: Some(move_index as u8),
            };
        }
    }

    /// Handles `-damage`, `-heal` and `-sethp`. All three carry a condition string; only the
    /// resulting HP/status matters, not the cause, so they share one path.
    fn on_hp(&mut self, parts: &[&str], raw: &str) {
        let Some((player, nick)) = parts.get(2).and_then(|t| target(t)) else {
            self.unparsed.push(raw.to_string());
            return;
        };
        let condition = parts.get(3).copied().unwrap_or("");
        let Some(side) = self.side(player) else {
            return;
        };
        let idx = side.nicks.get(nick).copied().unwrap_or(side.active);
        if let Some(slot) = side.slots.get_mut(idx) {
            apply_condition(slot, condition);
        }
    }

    /// Handles `|-status|`: sets a major status. Unrecognised tokens are recorded as unparsed
    /// rather than silently discarded, so new statuses become visible in `meta.unparsed`.
    fn on_status(&mut self, parts: &[&str], raw: &str) {
        let Some((player, nick)) = parts.get(2).and_then(|t| target(t)) else {
            self.unparsed.push(raw.to_string());
            return;
        };
        let Some(status) = parts.get(3).and_then(|t| status_from_token(t)) else {
            self.unparsed.push(raw.to_string());
            return;
        };
        let Some(side) = self.side(player) else {
            return;
        };
        let idx = side.nicks.get(nick).copied().unwrap_or(side.active);
        if let Some(slot) = side.slots.get_mut(idx) {
            slot.status = status;
        }
    }

    /// Handles `|-curestatus|`: clears the status. The cure *reason* (move, ability, item) is not
    /// needed by the simulator, so it is ignored.
    fn on_curestatus(&mut self, parts: &[&str]) {
        let Some((player, nick)) = parts.get(2).and_then(|t| target(t)) else {
            return;
        };
        let Some(side) = self.side(player) else {
            return;
        };
        let idx = side.nicks.get(nick).copied().unwrap_or(side.active);
        if let Some(slot) = side.slots.get_mut(idx) {
            slot.status = Status::None;
        }
    }

    /// Handles `-boost`, `-unboost`, `-setboost` and `-clearboost`.
    ///
    /// Boosts for a benched Pokémon are reported as unparsed: the contract stores boosts per side
    /// (for the active Pokémon only), so writing them would attach them to the wrong Pokémon.
    /// This is a known modelling gap, not an oversight.
    fn on_boost(&mut self, parts: &[&str], raw: &str) {
        let Some((player, nick)) = parts.get(2).and_then(|t| target(t)) else {
            self.unparsed.push(raw.to_string());
            return;
        };
        let cmd = parts.get(1).copied().unwrap_or("");
        let stat = parts.get(3).copied();
        let amount: i8 = match cmd {
            "-boost" => parts.get(4).and_then(|v| v.parse().ok()).unwrap_or(1),
            "-unboost" => -parts.get(4).and_then(|v| v.parse().ok()).unwrap_or(1),
            "-setboost" => parts.get(4).and_then(|v| v.parse().ok()).unwrap_or(0),
            _ => 0,
        };

        let mut unhandled = false;
        if let Some(side) = self.side(player) {
            let idx = side.nicks.get(nick).copied().unwrap_or(side.active);
            if idx != side.active {
                // Boosts only exist for the active Pokémon in the engine's model.
                unhandled = true;
            } else if cmd == "-clearboost" {
                side.boosts = Boosts::default();
            } else if let Some(stat) = stat {
                if let Some(field) = boost_field(&mut side.boosts, stat) {
                    let current = if cmd == "-setboost" { 0 } else { *field };
                    *field = (current + amount).clamp(-6, 6);
                } else {
                    unhandled = true;
                }
            } else {
                unhandled = true;
            }
        }

        if unhandled {
            self.unparsed.push(raw.to_string());
        }
    }

    /// Handles `|-weather|`. Weather set by an ability (`ability:` marker) is indefinite, which
    /// is encoded as `turns: -1`; weather from a move is assumed to be the standard five turns.
    /// The engine's own turn countdown takes over from there.
    fn on_weather(&mut self, parts: &[&str]) {
        let Some(name) = parts.get(2) else { return };
        let from_ability = parts.iter().skip(3).any(|p| p.contains("ability:"));
        let id = choice_id(name);
        let (kind, turns) = match id.as_str() {
            "NONE" => (WeatherKind::None, -1),
            "SANDSTORM" => (WeatherKind::Sand, if from_ability { -1 } else { 5 }),
            "RAINDANCE" => (WeatherKind::Rain, if from_ability { -1 } else { 5 }),
            "SUNNYDAY" => (WeatherKind::Sun, if from_ability { -1 } else { 5 }),
            "SNOWSCAPE" | "HAIL" => (WeatherKind::Snow, if from_ability { -1 } else { 5 }),
            _ => {
                self.unparsed.push(parts.join("|"));
                return;
            }
        };
        self.weather = Weather { kind, turns };
    }

    /// Handles `|-fieldstart|`/`|-fieldend|` for Trick Room and the four terrains.
    ///
    /// Terrain durations ignore Terrain Extender, so a 5-turn default is declared; the engine's
    /// countdown then drifts by three turns for extender sets. Weather abilities have an
    /// equivalent gap. Anything else on the field falls through to `unparsed`.
    fn on_field(&mut self, parts: &[&str], raw: &str) {
        let Some(field) = parts.get(2) else {
            self.unparsed.push(raw.to_string());
            return;
        };
        let start = parts[1] == "-fieldstart";
        let id = choice_id(strip_move_prefix(field));

        match id.as_str() {
            "TRICKROOM" => {
                self.trick_room = TrickRoom {
                    active: start,
                    turns: if start { 5 } else { 0 },
                };
            }
            "ELECTRICTERRAIN" | "GRASSYTERRAIN" | "MISTYTERRAIN" | "PSYCHICTERRAIN" => {
                let kind = match id.as_str() {
                    "ELECTRICTERRAIN" => TerrainKind::Electric,
                    "GRASSYTERRAIN" => TerrainKind::Grassy,
                    "MISTYTERRAIN" => TerrainKind::Misty,
                    _ => TerrainKind::Psychic,
                };
                self.terrain = Terrain {
                    kind: if start { kind } else { TerrainKind::None },
                    turns: if start { 5 } else { 0 },
                };
            }
            _ => self.unparsed.push(raw.to_string()),
        }
    }

    /// Handles `|-sidestart|`/`|-sideend|`: hazards and screens.
    ///
    /// Layer counters are incremented rather than set, because Showdown sends one line per
    /// layer of Spikes/Toxic Spikes. `apply_side_condition` returns false for anything it does
    /// not model, which keeps that line visible in `unparsed`.
    fn on_side_condition(&mut self, parts: &[&str], raw: &str) {
        let (Some(side_field), Some(move_field)) = (parts.get(2), parts.get(3)) else {
            self.unparsed.push(raw.to_string());
            return;
        };
        let Some(player) = side_player(side_field) else {
            self.unparsed.push(raw.to_string());
            return;
        };
        let id = choice_id(strip_move_prefix(move_field));
        let start = parts[1] == "-sidestart";

        let mut unhandled = false;
        if let Some(side) = self.side(player) {
            if !apply_side_condition(&mut side.cond, &id, start) {
                unhandled = true;
            }
        }
        if unhandled {
            self.unparsed.push(raw.to_string());
        }
    }

    /// Handles `|-swapsideconditions`: Court Change exchanges the hazards and screens of the two
    /// sides.
    ///
    /// Showdown sends this single line with no arguments and no accompanying `-sideend` or
    /// `-sidestart` lines. Without this handler the tracker kept the pre-Court-Change layout, so
    /// the engine believed the hazards were still on the side they had just left; a second Court
    /// Change then looked useful and swapped them straight back. The swapped fields are the same
    /// eight that poke-engine's own Court Change effect moves.
    fn on_swap_side_conditions(&mut self) {
        let (one, two) = (&mut self.p1.cond, &mut self.p2.cond);
        std::mem::swap(&mut one.stealth_rock, &mut two.stealth_rock);
        std::mem::swap(&mut one.spikes, &mut two.spikes);
        std::mem::swap(&mut one.toxic_spikes, &mut two.toxic_spikes);
        std::mem::swap(&mut one.sticky_web, &mut two.sticky_web);
        std::mem::swap(&mut one.reflect, &mut two.reflect);
        std::mem::swap(&mut one.light_screen, &mut two.light_screen);
        std::mem::swap(&mut one.aurora_veil, &mut two.aurora_veil);
        std::mem::swap(&mut one.tailwind, &mut two.tailwind);
    }

    /// Handles `|-terastallize|`: records the Tera type. The `terastallized` flag itself is
    /// derived from this being `Some` when the slot is built.
    fn on_tera(&mut self, parts: &[&str]) {
        let (Some(target_field), Some(tera)) = (parts.get(2), parts.get(3)) else {
            return;
        };
        let Some((player, nick)) = target(target_field) else {
            return;
        };
        let Some(side) = self.side(player) else {
            return;
        };
        let idx = side.nicks.get(nick).copied().unwrap_or(side.active);
        if let Some(slot) = side.slots.get_mut(idx) {
            slot.tera_type = Some(tera.trim().to_string());
        }
    }

    /// Handles `|-item|` (revealed) and `|-enditem|` (consumed/removed). A consumed item becomes
    /// `NONE`, which distinguishes "no item" from "not yet known" (`None`).
    fn on_item(&mut self, parts: &[&str]) {
        let (Some(target_field), Some(item)) = (parts.get(2), parts.get(3)) else {
            return;
        };
        let Some((player, nick)) = target(target_field) else {
            return;
        };
        let consumed = parts[1] == "-enditem";
        let Some(side) = self.side(player) else {
            return;
        };
        let idx = side.nicks.get(nick).copied().unwrap_or(side.active);
        if let Some(slot) = side.slots.get_mut(idx) {
            slot.item = Some(if consumed {
                "NONE".to_string()
            } else {
                identifier_id(item)
            });
        }
    }

    /// Handles `|-ability|`: records a revealed ability (including one changed mid-battle, such
    /// as by Skill Swap; the contract has no separate base-ability tracking yet).
    fn on_ability(&mut self, parts: &[&str]) {
        let (Some(target_field), Some(ability)) = (parts.get(2), parts.get(3)) else {
            return;
        };
        let Some((player, nick)) = target(target_field) else {
            return;
        };
        let Some(side) = self.side(player) else {
            return;
        };
        let idx = side.nicks.get(nick).copied().unwrap_or(side.active);
        if let Some(slot) = side.slots.get_mut(idx) {
            slot.ability = Some(identifier_id(ability));
        }
    }

    /// Handles `-start`/`-end` for Substitute and Future Sight.
    ///
    /// All other volatiles are ignored *without* being marked unparsed: Showdown emits them for
    /// many incidental effects, and treating all of them as state loss would drown the metric.
    /// Substitute's HP is estimated as a quarter of max HP, the gen-9 value.
    ///
    /// Future Sight is sent as `|-start|<user>|move: Future Sight` when it is used, and as
    /// `|-end|<hit target>|move: Future Sight` when the hit resolves at the end of a later turn.
    /// The pending move belongs to the user's side, so `-end` clears the side opposite the
    /// target. The count starts at 3 and is ticked down once per `|turn|` line, matching
    /// poke-engine: it deals damage at the end of the turn where the count is 1 and the state
    /// then reports 0, so the search knows a second Future Sight will fail while one is pending.
    fn on_volatile(&mut self, parts: &[&str]) {
        let (Some(target_field), Some(volatile)) = (parts.get(2), parts.get(3)) else {
            return;
        };
        let id = choice_id(strip_move_prefix(volatile));
        let starting = parts[1] == "-start";
        match id.as_str() {
            "SUBSTITUTE" => {
                let Some((player, nick)) = target(target_field) else {
                    return;
                };
                let Some(side) = self.side(player) else {
                    return;
                };
                let idx = side.nicks.get(nick).copied().unwrap_or(side.active);
                let quarter = side
                    .slots
                    .get(idx)
                    .and_then(|s| s.max_hp)
                    .map(|m| m / 4)
                    .unwrap_or(0);
                side.sub = if starting { quarter } else { 0 };
            }
            "FUTURESIGHT" => {
                let Some((player, nick)) = target(target_field) else {
                    return;
                };
                if starting {
                    let Some(side) = self.side(player) else {
                        return;
                    };
                    let idx = side.nicks.get(nick).copied().unwrap_or(side.active);
                    side.future_sight = FutureSight {
                        turns: 3,
                        user_index: idx as u8,
                    };
                } else {
                    let user_player = if player == "p1" { "p2" } else { "p1" };
                    if let Some(side) = self.side(user_player) {
                        side.future_sight = FutureSight::default();
                    }
                }
            }
            _ => {}
        }
    }

    /// Ticks pending Future Sight down once, as poke-engine does at the end of each turn.
    ///
    /// Called on each `|turn|` line, which Showdown emits after end-of-turn effects and before
    /// the next request, so the stored count equals the engine's at the moment of a request.
    /// A count that reaches zero clears the user index as well.
    fn tick_future_sight(&mut self) {
        for side in [&mut self.p1, &mut self.p2] {
            if side.future_sight.turns > 0 {
                side.future_sight.turns -= 1;
                if side.future_sight.turns == 0 {
                    side.future_sight.user_index = 0;
                }
            }
        }
    }
}

/// Applies one side-condition line, returning false when the condition is not modelled.
///
/// Durations are the standard ones (screens/Safeguard/Mist 5, Tailwind 4); Light Clay and
/// similar extenders are not detected, so those cases count down too fast. Hazard layers are
/// capped at their legal maximum.
fn apply_side_condition(cond: &mut SideConditions, id: &str, start: bool) -> bool {
    match id {
        "STEALTHROCK" => cond.stealth_rock = i8::from(start),
        "SPIKES" => cond.spikes = if start { (cond.spikes + 1).min(3) } else { 0 },
        "TOXICSPIKES" => cond.toxic_spikes = if start { (cond.toxic_spikes + 1).min(2) } else { 0 },
        "STICKYWEB" => cond.sticky_web = i8::from(start),
        "REFLECT" => cond.reflect = if start { 5 } else { 0 },
        "LIGHTSCREEN" => cond.light_screen = if start { 5 } else { 0 },
        "AURORAVEIL" => cond.aurora_veil = if start { 5 } else { 0 },
        "TAILWIND" => cond.tailwind = if start { 4 } else { 0 },
        "SAFEGUARD" => cond.safeguard = if start { 5 } else { 0 },
        "MIST" => cond.mist = if start { 5 } else { 0 },
        "LUCKYCHANT" => cond.lucky_chant = if start { 5 } else { 0 },
        _ => return false,
    }
    true
}
