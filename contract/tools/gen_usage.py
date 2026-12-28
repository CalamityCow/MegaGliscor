#!/usr/bin/env python3
"""Generates the vendored usage table (most-likely set per species) for the state contract.

The opponent's team is only known by species at team preview. This table records, for every
species seen in a month of gen9 OU ladder play, the most common item, ability, nature/EV
spread, moves and Tera type, with their frequencies, so the contract can fill an unknown slot
with a *likely* set instead of the uniform declared defaults.

    curl -sS -o /tmp/gen9ou-chaos.json https://www.smogon.com/stats/2026-11/chaos/gen9ou-1500.json
    python3 contract/tools/gen_usage.py /tmp/gen9ou-chaos.json

Writes poke-engine-ffi/state-contract/src/usage_gen9.rs. Regenerate when a new month's stats
are published and update USAGE_SOURCE in the output (it is taken from the file path's month).
"""

import json
import re
import sys
from pathlib import Path

# Repository root, resolved from this file (``contract/tools/gen_usage.py``).
ROOT = Path(__file__).resolve().parents[2]
# Generated file; never edited by hand, and never imported by Python.
OUT = ROOT / "poke-engine-ffi" / "state-contract" / "src" / "usage_gen9.rs"
DEX = ROOT / "poke-engine-ffi" / "state-contract" / "src" / "dex_gen9.rs"

# How many candidates to keep per field. Enough to sample varied sets without bloating the table.
MAX_ITEMS = 4
MAX_ABILITIES = 2
MAX_SPREADS = 4
MAX_MOVES = 8
MAX_TERA = 3
# Fields below this share of the total are dropped, except where a floor keeps 1/4 entries.
MIN_SHARE = 0.01


def identifier(name: str) -> str:
    """Folds a display name to the contract's choice/ability id alphabet (``"Heavy-Duty Boots"`` -> ``"HEAVYDUTYBOOTS"``).

    Must stay identical to ``choice_id`` / ``identifier_id`` in ``state-contract/src/lib.rs``.
    """
    return "".join(c for c in name if c.isalnum()).upper()


def species_id(name: str) -> str:
    """Folds a Showdown display name to the dex key (``"Great Tusk"`` -> ``"greattusk"``)."""
    return "".join(c for c in name if c.isalnum()).lower()


def type_name(token: str) -> str:
    """``"steel"`` -> ``"Steel"``: Tera types are stored as Showdown spells them, not as ids."""
    return token.strip().capitalize()


def top_weighted(counts: dict, limit: int, minimum: float, floor: int, transform=lambda k: k):
    """Returns ``[(transform(key), share)]`` for the most common entries of one field.

    ``share`` is the entry's fraction of the field's total weight, rounded to four decimals.
    Entries below ``minimum`` are dropped, but at least ``floor`` entries are kept so that a
    field with one dominant value still has a candidate list.
    """
    counts = {key: value for key, value in counts.items() if str(key).strip()}
    total = sum(counts.values())
    if total <= 0:
        return []
    ranked = sorted(counts.items(), key=lambda kv: (-kv[1], kv[0]))
    out = []
    for key, value in ranked[:limit]:
        share = value / total
        if len(out) >= floor and share < minimum:
            break
        out.append((transform(key), round(share, 4)))
    return out


def parse_spread(text: str):
    """``"Jolly:0/252/4/0/0/252"`` -> ``("JOLLY", [0, 252, 4, 0, 0, 252])``, or ``None``."""
    match = re.fullmatch(r"([A-Za-z]+):(\d+)/(\d+)/(\d+)/(\d+)/(\d+)/(\d+)", text.strip())
    if not match:
        return None
    nature = match.group(1).upper()
    evs = [int(match.group(i)) for i in range(2, 8)]
    if any(ev > 252 for ev in evs):
        return None
    return nature, evs


def main() -> int:
    """Reads a Smogon chaos JSON and rewrites ``usage_gen9.rs``.

    Abilities, items and moves are written as upper-case ids (the form the protocol tracker and
    the request overlay already use). Species that are not in ``dex_gen9.rs`` are skipped: the
    contract could not build them anyway.

    Returns 0 on success, 2 when invoked without exactly one path argument.
    """
    if len(sys.argv) != 2:
        print(__doc__)
        return 2

    with open(sys.argv[1], "r", encoding="utf-8") as handle:
        chaos = json.load(handle)

    info = chaos.get("info", {})
    month = re.search(r"(\d{4}-\d{2})", str(sys.argv[1]))
    source = f"smogon {info.get('metagame', 'gen9ou')}-{info.get('cutoff', 1500)}" + (
        f" {month.group(1)}" if month else ""
    )

    dex_ids = set(re.findall(r'^    \("([a-z0-9]+)"', DEX.read_text(encoding="utf-8"), re.M))

    rows = []
    for display, entry in chaos.get("data", {}).items():
        species = species_id(display)
        if species not in dex_ids:
            continue
        items = top_weighted(entry.get("Items", {}), MAX_ITEMS, MIN_SHARE, 1, identifier)
        abilities = top_weighted(entry.get("Abilities", {}), MAX_ABILITIES, MIN_SHARE, 1, identifier)
        moves = top_weighted(entry.get("Moves", {}), MAX_MOVES, 0.005, 4, identifier)
        tera = top_weighted(entry.get("Tera Types", {}), MAX_TERA, 0.02, 0, type_name)

        raw_spreads = spreads_in(entry)
        total = sum(value for _, value in raw_spreads)
        spreads = []
        if total > 0:
            for (nature, evs), value in sorted(raw_spreads, key=lambda pv: (-pv[1], pv[0][0])):
                if len(spreads) >= MAX_SPREADS:
                    break
                share = value / total
                # Keep at least one spread; drop the tail once it is negligible.
                if spreads and share < MIN_SHARE:
                    break
                spreads.append((nature, evs, round(share, 4)))

        rows.append((species, items, abilities, spreads, moves, tera))

    rows.sort(key=lambda row: row[0])

    lines = [
        "// @generated by contract/tools/gen_usage.py — do not edit by hand.",
        f"// Source: https://www.smogon.com/stats/ — {source} chaos statistics.",
        "//",
        "// Per-species frequency tables used to fill an unknown slot with a likely set and to",
        "// sample determinization hypotheses. IDs are upper-case (the contract's id alphabet),",
        "// species and Tera types are stored as shown.",
        "",
        "use crate::usage::UsageSet;",
        "",
        f'pub const USAGE_SOURCE: &str = "{source}";',
        "",
        "pub static USAGE: &[UsageSet] = &[",
    ]
    for species, items, abilities, spreads, moves, tera in rows:
        lines.append("    UsageSet {")
        lines.append(f'        species: "{species}",')

        def pairs(values):
            return ", ".join(f'("{k}", {w})' for k, w in values)

        lines.append(f"        items: &[{pairs(items)}],")
        lines.append(f"        abilities: &[{pairs(abilities)}],")
        spread_text = ", ".join(
            f'("{nature}", {evs}, {w})' for nature, evs, w in spreads
        )
        lines.append(f"        spreads: &[{spread_text}],")
        lines.append(f"        moves: &[{pairs(moves)}],")
        lines.append(f"        tera_types: &[{pairs(tera)}],")
        lines.append("    },")
    lines.append("];")
    lines.append("")

    OUT.write_text("\n".join(lines), encoding="utf-8")
    print(f"wrote {len(rows)} species to {OUT} ({OUT.stat().st_size} bytes)")
    return 0


def spreads_in(entry: dict):
    """Returns ``[(("JOLLY", evs), raw_value)]`` for the well-formed spreads of one entry."""
    out = []
    for text, value in entry.get("Spreads", {}).items():
        parsed = parse_spread(text)
        if parsed:
            out.append((parsed, value))
    return out


if __name__ == "__main__":
    raise SystemExit(main())
