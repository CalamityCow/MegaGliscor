"""Feature encoder: turns one BattleStateV1 into a fixed-length list of numbers.

This is the single definition of "what the neural net sees". Training encodes rows from
`data/decisions.jsonl`; live play must encode the same contract state with the same function so
the model sees the same numbers in both places. Add new features at the end of a section and
bump FEATURE_VERSION; never reorder or reuse an index.

Input: a BattleStateV1 dict (see `contract/README.md`). `sides.one` is always us and `sides.two`
is always the opponent, so the encoder never looks at `meta.perspective`.

Output: a Python list of numbers, length FEATURE_DIM (currently 907). The first NUMERIC_DIM
entries are scaled floats, mostly in [-1, 1]. The last CATEGORICAL_DIM entries are integer ids
(0 = none/empty). They are stored as floats in one list so the whole thing is one vector; cast
the tail to int (`split_features`) before using them as embedding indices.

Layout (in order):
  global        weather one-hot (5) + turns/8, terrain one-hot (5) + turns/8,
                trick room active + turns/8
  side one      us, SIDE_DIM values (see SIDE_CONDITION_FIELDS etc.)
  side two      opponent, same SIDE_DIM values
  slots         6 of ours then 6 of the opponent, SLOT_DIM values each
  matchup       turn/50, team_preview, active HP difference, active Speed difference,
                "our active is faster" flag
  categorical   12 slots x 8 ids: species, item, ability, tera type, 4 moves

Unknown slots: an opponent slot we have not fully seen is encoded from `revealed` only. The
known flag is 0, missing facts are zeros (types all-zero, status all-zero), and the ids cover
only the species and revealed item/ability/moves/tera type.

Categorical ids come from FNV-1a over the normalized id string, folded into 1..HASH_BUCKETS-1.
That makes them stable without a vocabulary file, and easy to reproduce in Kotlin or Rust later.
"""

from __future__ import annotations

import math
from typing import Any, Dict, List, Optional, Tuple

FEATURE_VERSION = 1
HASH_BUCKETS = 16384

TYPE_LIST = (
    "normal", "fire", "water", "electric", "grass", "ice", "fighting", "poison", "ground",
    "flying", "psychic", "bug", "rock", "ghost", "dragon", "dark", "steel", "fairy", "typeless",
)
STATUS_LIST = ("none", "burn", "sleep", "freeze", "paralyze", "poison", "toxic")
WEATHER_LIST = ("none", "sun", "rain", "sand", "snow")
TERRAIN_LIST = ("none", "electric", "grassy", "misty", "psychic")

# Exact copy of `POKE_VOLATILES` in `poke-engine-ffi/state-contract/src/lib.rs`, same order.
VOLATILE_LIST = (
    "BOUNCE", "CONFUSION", "CURSE", "DIG", "DIVE", "ELECTROSHOT", "ENCORE", "FLY",
    "FOCUSENERGY", "FREEZESHOCK", "GEOMANCY", "ICEBURN", "LEECHSEED", "LOCKEDMOVE",
    "METEORBEAM", "PARTIALLYTRAPPED", "PERISH1", "PERISH2", "PERISH3", "PERISH4",
    "PHANTOMFORCE", "PROTOSYNTHESISATK", "PROTOSYNTHESISDEF", "PROTOSYNTHESISSPA",
    "PROTOSYNTHESISSPD", "PROTOSYNTHESISSPE", "QUARKDRIVEATK", "QUARKDRIVEDEF",
    "QUARKDRIVESPA", "QUARKDRIVESPD", "QUARKDRIVESPE", "RAZORWIND", "SHADOWFORCE",
    "SKULLBASH", "SKYDROP", "SKYATTACK", "SLOWSTART", "SOLARBEAM", "SOLARBLADE",
    "SUBSTITUTE", "TAUNT", "TYPECHANGE", "YAWN",
)

# (field name in SideConditions, divisor) — hazards are layers, screens/tailwind are turns.
SIDE_CONDITION_FIELDS = (
    ("spikes", 3.0), ("toxic_spikes", 2.0), ("stealth_rock", 1.0), ("sticky_web", 1.0),
    ("reflect", 5.0), ("light_screen", 5.0), ("aurora_veil", 5.0), ("tailwind", 4.0),
    ("safeguard", 5.0), ("mist", 5.0), ("lucky_chant", 5.0), ("crafty_shield", 1.0),
    ("quick_guard", 1.0), ("wide_guard", 1.0), ("protect", 1.0),
    ("healing_wish", 1.0), ("lunar_dance", 1.0), ("mat_block", 1.0), ("toxic_count", 15.0),
)
BOOST_FIELDS = ("attack", "defense", "special_attack", "special_defense", "speed", "accuracy", "evasion")
VOLATILE_DURATION_FIELDS = ("confusion", "encore", "lockedmove", "slowstart", "taunt", "yawn")

GLOBAL_DIM = len(WEATHER_LIST) + 1 + len(TERRAIN_LIST) + 1 + 2
SIDE_DIM = 2 + 6 + len(SIDE_CONDITION_FIELDS) + len(BOOST_FIELDS) + len(VOLATILE_DURATION_FIELDS) + len(VOLATILE_LIST) + 1 + 2 + 2 + 5 + 3 + 6
SLOT_DIM = 1 + 1 + 1 + len(STATUS_LIST) + 1 + 2 * len(TYPE_LIST)
SLOT_ID_DIM = 8  # species, item, ability, tera type, 4 moves
MATCHUP_DIM = 5

NUMERIC_DIM = GLOBAL_DIM + 2 * SIDE_DIM + 12 * SLOT_DIM + MATCHUP_DIM
CATEGORICAL_DIM = 12 * SLOT_ID_DIM
FEATURE_DIM = NUMERIC_DIM + CATEGORICAL_DIM

# (start index, length) of every section in the flat vector.
SECTION_OFFSETS: Dict[str, Tuple[int, int]] = {}
_offset = 0
for _name, _dim in (
    ("global", GLOBAL_DIM),
    ("side_one", SIDE_DIM),
    ("side_two", SIDE_DIM),
    ("slots", 12 * SLOT_DIM),
    ("matchup", MATCHUP_DIM),
    ("categorical", CATEGORICAL_DIM),
):
    SECTION_OFFSETS[_name] = (_offset, _dim)
    _offset += _dim


def _norm_key(value: Any) -> str:
    """Folds a name to lowercase letters and digits: `"Ice Beam"` -> `"icebeam"`."""
    return "".join(ch for ch in str(value).lower() if ch.isalnum())


TYPE_INDEX = {_norm_key(name): i for i, name in enumerate(TYPE_LIST)}
STATUS_INDEX = {_norm_key(name): i for i, name in enumerate(STATUS_LIST)}
WEATHER_INDEX = {_norm_key(name): i for i, name in enumerate(WEATHER_LIST)}
TERRAIN_INDEX = {_norm_key(name): i for i, name in enumerate(TERRAIN_LIST)}
LAST_USED_KIND_INDEX = {"none": 0, "move": 1, "switch": 2}


def _num(value: Any, default: float = 0.0) -> float:
    """Reads a number safely: missing, non-numeric, NaN and infinity become `default`."""
    if isinstance(value, bool) or value is None:
        return default
    try:
        out = float(value)
    except (TypeError, ValueError):
        return default
    if math.isnan(out) or math.isinf(out):
        return default
    return out


def _clamp(value: float, low: float, high: float) -> float:
    return low if value < low else high if value > high else value


def _int_or_none(value: Any) -> Optional[int]:
    if isinstance(value, bool) or value is None:
        return None
    try:
        return int(value)
    except (TypeError, ValueError):
        return None


def _onehot(size: int, index: Optional[int]) -> List[float]:
    out = [0.0] * size
    if index is not None and 0 <= index < size:
        out[index] = 1.0
    return out


def _index(table: Dict[str, int], name: Any) -> Optional[int]:
    if name is None:
        return None
    return table.get(_norm_key(name))


def hash_id(text: Any) -> int:
    """Stable categorical id for an id string: 0 for empty/`NONE`, else 1..HASH_BUCKETS-1."""
    if text is None:
        return 0
    norm = _norm_key(text)
    if not norm or norm == "none":
        return 0
    value = 2166136261
    for byte in norm.encode("ascii", "ignore"):
        value ^= byte
        value = (value * 16777619) & 0xFFFFFFFF
    return 1 + value % (HASH_BUCKETS - 1)


def _slot_known(slot: Dict[str, Any]) -> bool:
    return slot.get("kind") == "known"


def _revealed(slot: Dict[str, Any]) -> Dict[str, Any]:
    return slot.get("revealed") or {}


def _slot_hp_fraction(slot: Dict[str, Any]) -> float:
    if _slot_known(slot):
        max_hp = _num(slot.get("max_hp"))
        if max_hp <= 0:
            return 0.0
        return _clamp(_num(slot.get("hp")) / max_hp, 0.0, 1.0)
    pct = _revealed(slot).get("hp_percent")
    return 0.0 if pct is None else _clamp(_num(pct) / 100.0, 0.0, 1.0)


def _slot_fainted(slot: Dict[str, Any]) -> bool:
    if _slot_known(slot):
        return _num(slot.get("hp")) <= 0
    pct = _revealed(slot).get("hp_percent")
    return pct is not None and _num(pct) <= 0


def _active_slot(side: Dict[str, Any]) -> Optional[Dict[str, Any]]:
    team = side.get("team") or []
    index = _int_or_none(side.get("active_index"))
    if index is None or not (0 <= index < len(team)):
        return None
    return team[index]


def _active_max_hp(slot: Optional[Dict[str, Any]]) -> float:
    if slot is None or not _slot_known(slot):
        return 0.0
    return max(_num(slot.get("max_hp")), 0.0)


def _active_speed(slot: Optional[Dict[str, Any]]) -> Optional[float]:
    if slot is None or not _slot_known(slot):
        return None
    return _num((slot.get("stats") or {}).get("speed"))


def _encode_side(side: Dict[str, Any], out: List[float]) -> None:
    team = side.get("team") or []
    slots = [team[i] if i < len(team) else {} for i in range(6)]
    alive = sum(1 for slot in slots if slot and not _slot_fainted(slot))
    out.append(alive / 6.0)
    out.append(sum(_slot_hp_fraction(slot) for slot in slots if slot) / 6.0)
    out.extend(_onehot(6, _int_or_none(side.get("active_index"))))

    conditions = side.get("conditions") or {}
    for field, scale in SIDE_CONDITION_FIELDS:
        out.append(_clamp(_num(conditions.get(field)) / scale, 0.0, 1.0))

    boosts = side.get("boosts") or {}
    for field in BOOST_FIELDS:
        out.append(_clamp(_num(boosts.get(field)) / 6.0, -1.0, 1.0))

    durations = side.get("volatile_durations") or {}
    for field in VOLATILE_DURATION_FIELDS:
        out.append(_clamp(_num(durations.get(field)) / 5.0, 0.0, 1.0))

    active_volatiles = {str(name) for name in (side.get("volatile_statuses") or [])}
    out.extend(1.0 if name in active_volatiles else 0.0 for name in VOLATILE_LIST)

    active = _active_slot(side)
    max_hp = _active_max_hp(active)
    substitute = _num(side.get("substitute_health"))
    out.append(_clamp(substitute / max_hp, 0.0, 1.0) if max_hp > 0 else 0.0)

    wish = side.get("wish") or {}
    out.append(_clamp(_num(wish.get("turns")) / 5.0, 0.0, 1.0))
    out.append(_clamp(_num(wish.get("hp")) / max_hp, 0.0, 1.0) if max_hp > 0 else 0.0)

    future = side.get("future_sight") or {}
    out.append(_clamp(_num(future.get("turns")) / 5.0, 0.0, 1.0))
    out.append(1.0 if _num(future.get("turns")) > 0 else 0.0)

    for flag in ("force_switch", "force_trapped", "baton_passing", "shed_tailing", "slow_uturn"):
        out.append(1.0 if side.get(flag) else 0.0)

    last = side.get("last_used_move") or {}
    kind = str(last.get("kind") or "none").lower()
    out.extend(_onehot(3, LAST_USED_KIND_INDEX.get(kind)))
    out.extend(_onehot(6, _int_or_none(last.get("index"))))


def _encode_slot(slot: Dict[str, Any], out: List[float], ids: List[int]) -> None:
    known = _slot_known(slot)
    if known:
        types = slot.get("types") or {}
        status = slot.get("status")
        tera_type = slot.get("tera_type")
        tera_used = bool(slot.get("terastallized"))
        species = slot.get("species")
        item = slot.get("item")
        ability = slot.get("ability")
        moves = [move.get("id") for move in (slot.get("moves") or []) if isinstance(move, dict)]
    else:
        rev = _revealed(slot)
        types = rev.get("types") or {}
        status = rev.get("status")
        tera_type = rev.get("tera_type")
        tera_used = tera_type is not None
        species = slot.get("species")
        item = rev.get("item")
        ability = rev.get("ability")
        moves = list(rev.get("moves") or [])

    out.append(1.0 if known else 0.0)
    out.append(_slot_hp_fraction(slot))
    out.append(1.0 if _slot_fainted(slot) else 0.0)
    if status is None and known:
        status_index: Optional[int] = 0
    else:
        status_index = _index(STATUS_INDEX, status)
    out.extend(_onehot(len(STATUS_LIST), status_index))
    out.append(1.0 if tera_used else 0.0)
    out.extend(_onehot(len(TYPE_LIST), _index(TYPE_INDEX, types.get("primary"))))
    out.extend(_onehot(len(TYPE_LIST), _index(TYPE_INDEX, types.get("secondary"))))

    ids.append(hash_id(species))
    ids.append(hash_id(item))
    ids.append(hash_id(ability))
    ids.append(hash_id(tera_type))
    padded = [str(move) for move in moves[:4]] + [None] * max(0, 4 - len(moves[:4]))
    for move in padded:
        ids.append(hash_id(move))


def encode_state(state: Dict[str, Any]) -> List[float]:
    """Encodes one BattleStateV1 document into its fixed FEATURE_DIM vector."""
    field = state.get("field") or {}
    sides = state.get("sides") or {}
    meta = state.get("meta") or {}
    out: List[float] = []

    weather = field.get("weather") or {}
    out.extend(_onehot(len(WEATHER_LIST), _index(WEATHER_INDEX, weather.get("kind"))))
    weather_turns = _num(weather.get("turns"))
    out.append(_clamp(weather_turns / 8.0, 0.0, 1.0) if weather_turns > 0 else 0.0)

    terrain = field.get("terrain") or {}
    out.extend(_onehot(len(TERRAIN_LIST), _index(TERRAIN_INDEX, terrain.get("kind"))))
    terrain_turns = _num(terrain.get("turns"))
    out.append(_clamp(terrain_turns / 8.0, 0.0, 1.0) if terrain_turns > 0 else 0.0)

    trick_room = field.get("trick_room") or {}
    out.append(1.0 if trick_room.get("active") else 0.0)
    out.append(_clamp(_num(trick_room.get("turns")) / 5.0, 0.0, 1.0))

    our = sides.get("one") or {}
    their = sides.get("two") or {}
    _encode_side(our, out)
    _encode_side(their, out)

    ids: List[int] = []
    for side in (our, their):
        team = side.get("team") or []
        for index in range(6):
            _encode_slot(team[index] if index < len(team) else {}, out, ids)

    # Active matchup: the facts a human checks first.
    out.append(_clamp(_num(meta.get("turn")) / 50.0, 0.0, 1.0))
    out.append(1.0 if meta.get("team_preview") else 0.0)
    our_active = _active_slot(our)
    their_active = _active_slot(their)
    our_hp = _slot_hp_fraction(our_active) if our_active else 0.0
    their_hp = _slot_hp_fraction(their_active) if their_active else 0.0
    out.append(our_hp - their_hp)
    our_speed = _active_speed(our_active)
    their_speed = _active_speed(their_active)
    if our_speed is not None and their_speed is not None:
        out.append(_clamp((our_speed - their_speed) / 300.0, -1.0, 1.0))
        out.append(1.0 if our_speed > their_speed else 0.0)
    else:
        out.append(0.0)
        out.append(0.0)

    return out + [float(value) for value in ids]


def encode_row(row: Dict[str, Any]) -> List[float]:
    """Encodes one row from `data/decisions.jsonl` (uses its `state` field)."""
    state = row.get("state")
    if not isinstance(state, dict):
        raise ValueError("row has no state: %r" % (row.get("battle"),))
    return encode_state(state)


def split_features(vector: List[float]) -> Tuple[List[float], List[int]]:
    """Splits a vector into (numeric features, categorical ids for embeddings)."""
    if len(vector) != FEATURE_DIM:
        raise ValueError("expected %d features, got %d" % (FEATURE_DIM, len(vector)))
    return list(vector[:NUMERIC_DIM]), [int(value) for value in vector[NUMERIC_DIM:]]
