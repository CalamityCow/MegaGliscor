//! Applies a Pokémon Showdown `|request|` to a contract state.
//!
//! The request is the one place the client is told the truth about its own team: exact HP,
//! final stats, PP, disabled moves, ability, item and the active boosts. Everything here is
//! authoritative, so it overwrites whatever the protocol log inferred for our side.
//!
//! The request says nothing about the opponent — Showdown's `opponent` block carries only a
//! name and an id — which is why the opponent side keeps coming from the protocol log.

use crate::dex;
use crate::*;
use serde_json::Value;

/// Which seat the request describes (`side.id`), so the log can be replayed from that seat.
pub fn perspective_of(request_json: &str) -> String {
    let Ok(root) = serde_json::from_str::<Value>(request_json) else {
        return "p1".to_string();
    };
    root.get("side")
        .and_then(|s| s.get("id"))
        .and_then(Value::as_str)
        .filter(|id| *id == "p1" || *id == "p2")
        .unwrap_or("p1")
        .to_string()
}

/// Overlays the authoritative request onto our side of `state`.
///
/// The request is the only trustworthy source for our team, so this *replaces* the tracked side
/// rather than merging into it: request HP, stats, moves, PP, item, ability and boosts all win
/// over anything inferred from the log. The opponent's side is left untouched.
///
/// Errors are collected as strings so the caller can report every malformed field at once, and
/// a request with no `side.pokemon` is rejected outright (it would otherwise look like a
/// six-Pokémon team of unknowns).
pub fn apply_request(state: &mut BattleStateV1, request_json: &str) -> Result<(), Vec<String>> {
    let root: Value =
        serde_json::from_str(request_json).map_err(|e| vec![format!("request json: {e}")])?;

    let side = root
        .get("side")
        .ok_or_else(|| vec!["request has no `side` block".to_string()])?;
    let pokemon = side
        .get("pokemon")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if pokemon.is_empty() {
        return Err(vec!["request side.pokemon is empty".to_string()]);
    }

    let active = root
        .get("active")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let active_entry = active.first();

    let mut team = Vec::with_capacity(6);
    let mut active_index = 0u8;
    for (index, mon) in pokemon.iter().enumerate() {
        let is_active = mon.get("active").and_then(Value::as_bool) == Some(true);
        if is_active {
            active_index = index as u8;
        }
        team.push(build_slot(mon, if is_active { active_entry } else { None }));
    }
    while team.len() < 6 {
        team.push(PokemonSlot::Unknown(UnknownSlot {
            species: None,
            nickname: None,
            revealed: Revealed::default(),
        }));
    }

    let boosts = active_entry
        .and_then(|a| a.get("boosts"))
        .map(parse_boosts)
        .unwrap_or_default();
    let force_switch = root
        .get("forceSwitch")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let team_preview = root
        .get("teamPreview")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    state.meta.perspective = perspective_of(request_json);
    state.meta.team_preview = team_preview;

    // The request lists our team in its own order, which usually differs from team-preview
    // order. A pending Future Sight remembers its user by team-slot index, so find that
    // Pokémon by species and translate the index to the request's order.
    let pending_species = if state.our_side().future_sight.turns > 0 {
        let pending = state.our_side().future_sight.clone();
        state
            .our_side()
            .team
            .get(pending.user_index as usize)
            .and_then(|slot| match slot {
                PokemonSlot::Known(p) => Some(p.species.clone()),
                PokemonSlot::Unknown(u) => u.species.clone(),
            })
    } else {
        None
    };

    // The request never carries the current typing after a Libero/Protean `typechange`, so the
    // protocol-tracked typing of the same species is carried over onto the request-built slot.
    let current_types: Vec<(String, TypePair)> = state
        .our_side()
        .team
        .iter()
        .filter_map(|slot| match slot {
            PokemonSlot::Unknown(u) => u
                .species
                .clone()
                .zip(u.revealed.types.clone()),
            _ => None,
        })
        .collect();

    let target = state.our_side_mut();
    target.team = team;
    for slot in target.team.iter_mut() {
        if let PokemonSlot::Known(p) = slot {
            if let Some((_, types)) = current_types.iter().find(|(species, _)| *species == p.species) {
                p.types = types.clone();
            }
        }
    }
    target.active_index = active_index.min(5);
    target.boosts = boosts;
    target.force_switch = force_switch;
    if let Some(species) = pending_species {
        if let Some(new_index) = target.team.iter().position(|slot| match slot {
            PokemonSlot::Known(p) => p.species == species,
            PokemonSlot::Unknown(u) => u.species.as_deref() == Some(species.as_str()),
        }) {
            target.future_sight.user_index = new_index as u8;
        }
    }

    Ok(())
}

/// Builds one of our team slots from a `side.pokemon` entry.
///
/// `active_entry` is the matching `active[0]` object, which carries the per-battle move list
/// (with PP/disabled flags) and is preferred over `mon.moves`. Species we cannot look up stay
/// [`PokemonSlot::Unknown`] but keep their species name, so `complete()` reports the gap by name
/// instead of inventing a Pokémon.
///
/// The packed `condition` string is the exact HP source; `stats` (when present) are the real
/// final stats, and only the missing ones fall back to the declared 85-EV spread.
fn build_slot(mon: &Value, active_entry: Option<&Value>) -> PokemonSlot {
    let details = mon.get("details").and_then(Value::as_str).unwrap_or("");
    let species = species_id(species_of(details));
    let level = level_of(details);
    let condition = mon.get("condition").and_then(Value::as_str).unwrap_or("");
    let (hp, max_hp) = hp_of(condition);
    let status = status_of(mon.get("status").and_then(Value::as_str).unwrap_or(""));
    let item = mon
        .get("item")
        .and_then(Value::as_str)
        .map(identifier_id)
        .filter(|id| !id.is_empty());
    let ability = mon
        .get("ability")
        .and_then(Value::as_str)
        .map(identifier_id)
        .filter(|id| !id.is_empty());
    let moves = parse_moves(mon, active_entry);
    // Kept as Showdown spells it (`"Water"`), the same casing as `types` and the
    // `|-terastallize|` log line: this is a type name, not an identifier to normalize.
    let declare_terastallize = mon
        .get("teraType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string);
    let is_terastallized = mon
        .get("terastallized")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string);

    let revealed = Revealed {
        hp_percent: if max_hp > 0 {
            Some((hp as i32 * 100 / max_hp as i32).clamp(0, 100) as u8)
        } else {
            None
        },
        status: if status == Status::None {
            None
        } else {
            Some(status)
        },
        moves: moves
            .iter()
            .filter(|m| m.revealed && m.id != "NONE")
            .map(|m| m.id.clone())
            .collect(),
        item: item.clone(),
        ability: ability.clone(),
        tera_type: is_terastallized.clone(),
        types: None,
    };

    if species.is_empty() {
        return PokemonSlot::Unknown(UnknownSlot {
            species: None,
            nickname: None,
            revealed,
        });
    }

    let Some(entry) = dex::lookup(&species) else {
        // Leave it unknown but named: `complete()` will report the gap instead of inventing one.
        return PokemonSlot::Unknown(UnknownSlot {
            species: Some(species),
            nickname: None,
            revealed,
        });
    };

    let (declared_max_hp, declared_stats) = dex::declared_stats(&entry, level);
    let max_hp = if max_hp > 0 { max_hp } else { declared_max_hp };
    let hp = hp.clamp(0, max_hp);
    let stats = parse_stats(mon, &declared_stats);
    // The typing *before* Tera, which is what poke-engine wants in `types` even after the Tera
    // has been used: `stab_modifier` keeps STAB on these types and `get_defending_types`
    // substitutes `tera_type` itself, so collapsing this to the Tera type would turn a new Tera
    // type into a bogus 2x STAB and delete the real one.
    let types = TypePair {
        primary: entry.types[0].to_string(),
        secondary: entry.types[1].to_string(),
    };
    // Declared Tera type (`teraType`), falling back to the primary type if the request omits it.
    let species_tera = declare_terastallize
        .clone()
        .unwrap_or_else(|| entry.types[0].to_string());
    let ability_id = ability.unwrap_or_else(|| entry.ability.to_string());

    PokemonSlot::Known(Pokemon {
        species: entry.species.to_string(),
        nickname: None,
        level,
        types: types.clone(),
        base_types: types,
        hp,
        max_hp,
        ability: ability_id.clone(),
        base_ability: ability_id,
        item: item.unwrap_or_else(|| "NONE".to_string()),
        nature: "SERIOUS".to_string(),
        evs: None,
        stats,
        status,
        rest_turns: 0,
        sleep_turns: 0,
        weight_kg: entry.weight_kg,
        moves,
        mega_evolved: false,
        terastallized: is_terastallized.is_some(),
        tera_type: species_tera,
    })
}

/// `"Gliscor, L50, M"` -> `"Gliscor"` (the species is everything before the first comma).
fn species_of(details: &str) -> &str {
    details.split(',').next().unwrap_or(details).trim()
}

/// Extracts the level from a details string, defaulting to [`dex::DECLARED_LEVEL`] when absent.
///
/// The `L` prefix is required by the protocol; a malformed or out-of-range value is clamped
/// rather than rejected, because a wrong level is less harmful than dropping the whole slot.
fn level_of(details: &str) -> u8 {
    for part in details.split(',') {
        let part = part.trim();
        if let Some(rest) = part.strip_prefix('L') {
            if let Ok(level) = rest.trim().parse::<u8>() {
                return level.clamp(1, 100);
            }
        }
    }
    dex::DECLARED_LEVEL
}

/// Parses a condition string into `(hp, max_hp)`.
///
/// `"120/353"` -> `(120, 353)`; `"0 fnt"` -> `(0, 0)`; anything else -> `(0, 0)`, which the
/// caller treats as "no HP information" and replaces with the declared maximum.
fn hp_of(condition: &str) -> (i16, i16) {
    let head = condition.split_whitespace().next().unwrap_or("");
    if head == "0" || head == "fnt" {
        return (0, 0);
    }
    match head.split_once('/') {
        Some((hp, max)) => (
            hp.parse().unwrap_or(0),
            max.parse().unwrap_or(0),
        ),
        None => (0, 0),
    }
}

/// Maps a request status token to the contract enum. An empty or unknown token means healthy:
/// the request only includes `status` when there is one.
fn status_of(token: &str) -> Status {
    match token {
        "brn" => Status::Burn,
        "par" => Status::Paralyze,
        "slp" => Status::Sleep,
        "frz" => Status::Freeze,
        "psn" => Status::Poison,
        "tox" => Status::Toxic,
        _ => Status::None,
    }
}

/// Reads final stats from a request Pokémon, falling back per-field to `fallback`.
///
/// Per-field rather than all-or-nothing: climbing ladder formats sometimes omit one stat, and
/// filling only that one from the declared spread keeps the rest exact.
fn parse_stats(mon: &Value, fallback: &Stats) -> Stats {
    let Some(stats) = mon.get("stats") else {
        return fallback.clone();
    };
    let read = |key: &str, default: i16| {
        stats
            .get(key)
            .and_then(Value::as_i64)
            .map(|v| v as i16)
            .unwrap_or(default)
    };
    Stats {
        attack: read("atk", fallback.attack),
        defense: read("def", fallback.defense),
        special_attack: read("spa", fallback.special_attack),
        special_defense: read("spd", fallback.special_defense),
        speed: read("spe", fallback.speed),
    }
}

/// Reads the active Pokémon's stat stages, clamping each to the legal `-6..=6`.
///
/// Missing keys default to 0, which is correct: a stat with no boost is simply absent from the
/// request's `boosts` object rather than present as zero.
fn parse_boosts(boosts: &Value) -> Boosts {
    let read = |key: &str| {
        boosts
            .get(key)
            .and_then(Value::as_i64)
            .map(|v| v.clamp(-6, 6) as i8)
            .unwrap_or(0)
    };
    Boosts {
        attack: read("atk"),
        defense: read("def"),
        special_attack: read("spa"),
        special_defense: read("spd"),
        speed: read("spe"),
        accuracy: read("accuracy"),
        evasion: read("evasion"),
    }
}

/// Builds the four move slots for one of our Pokémon.
///
/// Prefers `active_entry.moves` (objects with `pp`/`disabled`) over `mon.moves` (bare strings),
/// because only the active list carries PP. Missing slots are padded with `NONE`, which is how
/// the simulator represents an empty slot; `dialga`-style four-move validation still passes.
fn parse_moves(mon: &Value, active_entry: Option<&Value>) -> Vec<MoveState> {
    let source = active_entry
        .and_then(|a| a.get("moves"))
        .or_else(|| mon.get("moves"));

    let mut out: Vec<MoveState> = Vec::new();
    if let Some(items) = source.and_then(Value::as_array) {
        for item in items.iter().take(4) {
            if let Some(name) = item.as_str() {
                out.push(MoveState {
                    id: choice_id(name),
                    pp: dex::DECLARED_PP,
                    disabled: false,
                    revealed: true,
                });
            } else if item.is_object() {
                let id = item
                    .get("move")
                    .or_else(|| item.get("id"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                let pp = item
                    .get("pp")
                    .and_then(Value::as_i64)
                    .unwrap_or(dex::DECLARED_PP as i64);
                out.push(MoveState {
                    id: choice_id(id),
                    pp: pp.clamp(0, 64) as i8,
                    disabled: item.get("disabled").and_then(Value::as_bool).unwrap_or(false),
                    revealed: true,
                });
            }
        }
    }

    while out.len() < 4 {
        out.push(MoveState {
            id: "NONE".to_string(),
            pp: 0,
            disabled: false,
            revealed: false,
        });
    }

    out
}
