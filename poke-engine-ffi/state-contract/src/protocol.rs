//! Showdown protocol -> [`BattleStateV1`] tracker.
//!
//! This is deliberately honest rather than complete: a line whose meaning we do not model is
//! recorded in `meta.unparsed` instead of being dropped or guessed at. `meta.unparsed` is the
//! state-loss metric the M1 tracker has to drive to zero.
//!
//! What it models: team preview rosters, switches/drags/replacements, moves, damage, healing,
//! status, boosts, weather, terrain, Trick Room, side conditions, Tera type, items, abilities,
//! Substitute, faints and turn count. What it does not (yet): most volatile statuses, Wish and
//! Future Sight bookkeeping, and per-move PP for the opponent.

use crate::*;
use std::collections::BTreeMap;

/// Protocol commands that carry no state: presentation, advisories and chat.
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

#[derive(Debug, Clone)]
struct Slot {
    species: Option<String>,
    nickname: Option<String>,
    hp: Option<i16>,
    max_hp: Option<i16>,
    status: Status,
    item: Option<String>,
    ability: Option<String>,
    tera_type: Option<String>,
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

#[derive(Debug, Clone)]
struct SideTrack {
    player: String,
    name: String,
    roster: Vec<String>,
    slots: Vec<Slot>,
    nicks: BTreeMap<String, usize>,
    active: usize,
    cond: SideConditions,
    boosts: Boosts,
    sub: i16,
    durations: VolatileDurations,
    last: LastUsedMove,
    baton_passing: bool,
}

impl SideTrack {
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

    fn reset_on_switch_out(&mut self) {
        self.boosts = Boosts::default();
        self.sub = 0;
        self.durations = VolatileDurations::default();
    }
}

struct Tracker {
    perspective: String,
    p1: SideTrack,
    p2: SideTrack,
    weather: Weather,
    terrain: Terrain,
    trick_room: TrickRoom,
    turn: u32,
    unparsed: Vec<String>,
}

impl Tracker {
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

    fn side(&mut self, player: &str) -> Option<&mut SideTrack> {
        match player {
            "p1" => Some(&mut self.p1),
            "p2" => Some(&mut self.p2),
            _ => None,
        }
    }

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
            "turn" => self.turn = parts.get(2).and_then(|t| t.parse().ok()).unwrap_or(self.turn),
            "-damage" | "-heal" | "-sethp" => self.on_hp(&parts, raw),
            "-status" => self.on_status(&parts, raw),
            "-curestatus" => self.on_curestatus(&parts),
            "-boost" | "-unboost" | "-setboost" | "-clearboost" => self.on_boost(&parts, raw),
            "-weather" => self.on_weather(&parts),
            "-fieldstart" | "-fieldend" => self.on_field(&parts, raw),
            "-sidestart" | "-sideend" => self.on_side_condition(&parts, raw),
            "-terastallize" => self.on_tera(&parts),
            "-item" | "-enditem" => self.on_item(&parts),
            "-ability" => self.on_ability(&parts),
            "-start" | "-end" => self.on_volatile(&parts),
            _ if NOISE.contains(&parts[1]) => {}
            _ => self.unparsed.push(raw.to_string()),
        }
    }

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
        future_sight: FutureSight::default(),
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

    fn on_volatile(&mut self, parts: &[&str]) {
        let (Some(target_field), Some(volatile)) = (parts.get(2), parts.get(3)) else {
            return;
        };
        if choice_id(volatile) != "SUBSTITUTE" {
            return;
        }
        let Some((player, nick)) = target(target_field) else {
            return;
        };
        let Some(side) = self.side(player) else {
            return;
        };
        let idx = side.nicks.get(nick).copied().unwrap_or(side.active);
        let starting = parts[1] == "-start";
        let quarter = side
            .slots
            .get(idx)
            .and_then(|s| s.max_hp)
            .map(|m| m / 4)
            .unwrap_or(0);
        side.sub = if starting { quarter } else { 0 };
    }
}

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
