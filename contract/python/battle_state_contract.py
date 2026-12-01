"""Reader for the MegaGliscor battle-state contract (version 1).

The contract is defined in Rust (`poke-engine-ffi/state-contract`) and documented in
`contract/README.md`. Python only needs to *read* it, so this module validates the envelope
and gives the training pipeline structured access to the parts it consumes.

Deliberately dependency-free: the training pipeline will grow its own tensor encoding, but
the JSON on disk stays the single source of truth.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any, Dict, List

CONTRACT_FORMAT = "megagliscor.battle_state"
CONTRACT_VERSION = 1


class ContractError(ValueError):
    """Raised when a document is not a valid BattleStateV1."""


def load(path: "str | Path") -> Dict[str, Any]:
    """Loads and validates a contract document."""
    with open(path, "r", encoding="utf-8") as handle:
        document = json.load(handle)
    validate(document)
    return document


def validate(document: Dict[str, Any]) -> None:
    """Checks the contract envelope that Python consumers depend on.

    This is deliberately weaker than the Rust ``validate``: it verifies identity, version,
    perspective, the three top-level blocks, six slots per side and belief weight totals, so a
    stale or hand-edited file fails here with a clear message. Per-field ranges stay in Rust,
    which owns the schema; duplicating them would let the two definitions drift.

    Raises:
        ContractError: on the first violated invariant.
    """
    meta = document.get("meta")
    if not isinstance(meta, dict):
        raise ContractError("missing meta block")

    if meta.get("format") != CONTRACT_FORMAT:
        raise ContractError(
            "meta.format must be %r, got %r" % (CONTRACT_FORMAT, meta.get("format"))
        )
    if meta.get("version") != CONTRACT_VERSION:
        raise ContractError(
            "meta.version must be %r, got %r" % (CONTRACT_VERSION, meta.get("version"))
        )
    if meta.get("perspective") not in ("p1", "p2"):
        raise ContractError("meta.perspective must be 'p1' or 'p2'")

    for key in ("sides", "field", "belief"):
        if key not in document:
            raise ContractError("missing %r block" % key)

    for side_key in ("one", "two"):
        side = document["sides"].get(side_key)
        if not isinstance(side, dict):
            raise ContractError("missing sides.%s" % side_key)
        team = side.get("team")
        if not isinstance(team, list) or len(team) != 6:
            raise ContractError(
                "sides.%s.team must have exactly 6 slots, got %r"
                % (side_key, len(team) if isinstance(team, list) else team)
            )
        for index, slot in enumerate(team):
            if slot.get("kind") not in ("known", "unknown"):
                raise ContractError(
                    "sides.%s.team[%d].kind must be 'known' or 'unknown'" % (side_key, index)
                )

    hypotheses = document["belief"].get("hypotheses", [])
    if hypotheses:
        total = sum(float(h.get("weight", 0.0)) for h in hypotheses)
        if abs(total - 1.0) > 1e-3:
            raise ContractError("belief hypothesis weights must sum to 1.0, got %r" % total)


def known_species(side: Dict[str, Any]) -> List[str]:
    """Species ids we are certain about, in team-preview order.

    Both variants contribute: a known slot always has a species, and an unknown slot has one
    once team preview (or a switch-in) named it. A slot seen only as "something in the back" is
    omitted rather than represented by a placeholder.
    """
    out = []
    for slot in side["team"]:
        if slot["kind"] == "known":
            out.append(slot["species"])
        elif slot.get("species"):
            out.append(slot["species"])
    return out


def revealed_moves(side: Dict[str, Any]) -> List[Dict[str, Any]]:
    """Every (species, move) pair observed on this side, with HP% and status if known.

    Returns one flat record per move rather than per Pokémon because that is the shape the
    training pipeline consumes: move usage is keyed by observation, not by team slot. The
    ``slot`` field keeps the team-preview index for callers that need to regroup.
    """
    out = []
    for index, slot in enumerate(side["team"]):
        if slot["kind"] == "known":
            moves = [m["id"] for m in slot["moves"] if m.get("revealed")]
            hp = None if slot["max_hp"] <= 0 else round(100 * slot["hp"] / slot["max_hp"])
            status = slot["status"]
        else:
            revealed = slot["revealed"]
            moves = list(revealed["moves"])
            hp = revealed["hp_percent"]
            status = revealed["status"]
        for move in moves:
            out.append(
                {
                    "slot": index,
                    "species": slot.get("species"),
                    "move": move,
                    "hp_percent": hp,
                    "status": status,
                }
            )
    return out


def canonical_dump(document: Dict[str, Any]) -> str:
    """Compact re-serialization; round-trips to an equal structure.

    This is *not* byte-identical to Rust's canonical JSON (key order and float formatting are
    Python's), so it is only used for structural comparisons such as the round-trip test.
    """
    return json.dumps(document, separators=(",", ":"), ensure_ascii=False)
