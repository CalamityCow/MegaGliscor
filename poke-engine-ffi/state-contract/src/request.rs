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

    let target = state.our_side_mut();
    target.team = team;
    target.active_index = active_index.min(5);
    target.boosts = boosts;
    target.force_switch = force_switch;

    Ok(())
}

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
        tera_type: None,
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
    let types = TypePair {
        primary: entry.types[0].to_string(),
        secondary: entry.types[1].to_string(),
    };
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
        terastallized: false,
        tera_type: entry.types[0].to_string(),
    })
}

fn species_of(details: &str) -> &str {
    details.split(',').next().unwrap_or(details).trim()
}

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

/// `120/353` -> `(120, 353)`; `0 fnt` -> `(0, 0)`.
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
