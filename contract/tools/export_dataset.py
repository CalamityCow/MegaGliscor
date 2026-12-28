"""Turns exported battle logs into training rows for the neural net.

Reads each `logs/<battle>.txt` plus its `<battle>.choices.txt`, replays every decision-bearing
`|request|` through the Rust state contract (`battle_state dump-requests`), and writes one JSON
line per decision to `data/decisions.jsonl`.

Each row has:
- `battle`, `turn`, `rqid`, `kind` (`move` / `force_switch` / `team_preview`);
- `choice` (the Showdown string the bot sent) and `action` (parsed form);
- `request` (the raw `|request|` JSON, authoritative for our side);
- `state` (the completed BattleStateV1 the engine searched), `poke_state` (the same state as
  the simulator string) and `degraded` (its assumptions);
- `outcome`: 1.0 win, 0.0 loss, 0.5 tie, null if the log has no result;
- `error`: pipeline error string, or null.

The JSONL is the single source for the feature encoder and training script; keep this schema
stable and add fields instead of renaming them.

Usage:
    .venv/bin/python contract/tools/export_dataset.py
    .venv/bin/python contract/tools/export_dataset.py --logs logs --out data/decisions.jsonl
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

ROOT = Path(__file__).resolve().parents[2]
CHOICE_RE = re.compile(r"^# turn (\d+) — sent: (.+) \(rqid=(\d+)\)$")


def find_binary(explicit: Optional[str]) -> Path:
    """Locates the `battle_state` CLI built by Cargo."""
    if explicit:
        path = Path(explicit)
        if not path.is_file():
            raise SystemExit("battle_state binary not found: %s" % explicit)
        return path
    for rel in ("poke-engine-ffi/target/debug/battle_state", "poke-engine-ffi/target/release/battle_state"):
        path = ROOT / rel
        if path.is_file():
            return path
    raise SystemExit("battle_state binary not found; build it with: cd poke-engine-ffi && cargo build -p state-contract")


def parse_choices(path: Path) -> Dict[int, Tuple[int, str]]:
    """Maps rqid -> (turn, choice string) from a `.choices.txt` file."""
    choices: Dict[int, Tuple[int, str]] = {}
    if not path.is_file():
        return choices
    for raw in path.read_text(encoding="utf-8").splitlines():
        match = CHOICE_RE.match(raw.strip())
        if match:
            choices[int(match.group(3))] = (int(match.group(1)), match.group(2).strip())
    return choices


def parse_action(choice: str) -> Optional[Dict[str, Any]]:
    """Splits a Showdown choice into a small structured action."""
    words = choice.split()
    if not words:
        return None
    if words[0] == "team":
        order = [int(c) for c in words[1]] if len(words) > 1 else []
        return {"type": "team", "order": order}
    if words[0] == "move" and len(words) >= 2 and words[1].isdigit():
        return {"type": "move", "slot": int(words[1]), "tera": "terastallize" in words[2:]}
    if words[0] == "switch" and len(words) >= 2 and words[1].isdigit():
        return {"type": "switch", "slot": int(words[1])}
    return None


def players_and_outcome(text: str, our_seat: Optional[str] = None) -> Tuple[Optional[str], Optional[float]]:
    """Returns (our player name, outcome) from a protocol log.

    `our_seat` is `side.id` from a request (`p1` or `p2`). If no request was seen, the name is
    None and the outcome falls back to whether a `|win|` line exists at all (which is null,
    because we cannot tell whose win it is).
    """
    names: Dict[str, str] = {}
    winner: Optional[str] = None
    tie = False
    for line in text.splitlines():
        if line.startswith("|player|"):
            parts = line.split("|")
            if len(parts) >= 4 and parts[2] in ("p1", "p2"):
                names[parts[2]] = parts[3]
        elif line.startswith("|win|"):
            winner = line[len("|win|"):].strip()
        elif line == "|tie" or line.startswith("|tie|"):
            tie = True
    our_name = names.get(our_seat) if our_seat else None
    if tie:
        return our_name, 0.5
    if winner is None:
        return our_name, None
    if our_name is None:
        return None, None
    return our_name, 1.0 if winner == our_name else 0.0


def dump_battle(log_path: Path, binary: Path) -> List[Dict[str, Any]]:
    """Runs the Rust recorder over one battle log and returns its records."""
    proc = subprocess.run(
        [str(binary), "dump-requests", str(log_path)],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError("dump-requests failed for %s: %s" % (log_path, proc.stderr.strip()))
    records = []
    for line in proc.stdout.splitlines():
        line = line.strip()
        if line:
            records.append(json.loads(line))
    return records


def export(logs_dir: Path, out_path: Path, binary: Path) -> Dict[str, int]:
    """Writes the dataset JSONL and returns counters for the summary."""
    battles = sorted(p for p in logs_dir.glob("*.txt") if not p.name.endswith(".choices.txt"))
    out_path.parent.mkdir(parents=True, exist_ok=True)

    stats = {"battles": 0, "decisions": 0, "errors": 0, "missing_choice": 0, "wins": 0, "losses": 0, "ties": 0, "unknown_outcome": 0}
    with out_path.open("w", encoding="utf-8") as out:
        for log_path in battles:
            text = log_path.read_text(encoding="utf-8")
            choices = parse_choices(log_path.with_suffix(".choices.txt"))
            try:
                records = dump_battle(log_path, binary)
            except RuntimeError as exc:
                print("skip %s: %s" % (log_path.name, exc), file=sys.stderr)
                continue
            stats["battles"] += 1
            seat = next((r.get("perspective") for r in records if r.get("perspective")), None)
            our_name, outcome = players_and_outcome(text, seat)
            if outcome == 1.0:
                stats["wins"] += 1
            elif outcome == 0.0:
                stats["losses"] += 1
            elif outcome == 0.5:
                stats["ties"] += 1
            else:
                stats["unknown_outcome"] += 1
            for record in records:
                rqid = record.get("rqid")
                if rqid is None or rqid not in choices:
                    stats["missing_choice"] += 1
                    continue
                if record.get("request_error"):
                    stats["missing_choice"] += 1
                    continue
                choice_turn, choice = choices[rqid]
                if record.get("error"):
                    stats["errors"] += 1
                row = {
                    "battle": log_path.stem,
                    "turn": choice_turn,
                    "rqid": rqid,
                    "kind": record.get("kind"),
                    "perspective": record.get("perspective"),
                    "choice": choice,
                    "action": parse_action(choice),
                    "request": record.get("request"),
                    "state": record.get("contract"),
                    "poke_state": record.get("poke_state"),
                    "degraded": record.get("degraded"),
                    "error": record.get("error"),
                    "our_name": our_name,
                    "outcome": outcome,
                }
                out.write(json.dumps(row, separators=(",", ":"), ensure_ascii=False) + "\n")
                stats["decisions"] += 1
    return stats


def main() -> int:
    parser = argparse.ArgumentParser(description="Export battle logs to neural-net training rows.")
    parser.add_argument("--logs", default=str(ROOT / "logs"), help="directory with battle logs (default: logs/)")
    parser.add_argument("--out", default=str(ROOT / "data" / "decisions.jsonl"), help="output JSONL path")
    parser.add_argument("--bin", default=None, help="path to the battle_state binary (default: auto)")
    args = parser.parse_args()

    stats = export(Path(args.logs), Path(args.out), find_binary(args.bin))
    print("wrote %s" % args.out)
    print("  battles: %d" % stats["battles"])
    print("  decisions: %d" % stats["decisions"])
    print("  pipeline errors: %d" % stats["errors"])
    print("  requests without matching choice: %d" % stats["missing_choice"])
    print(
        "  results: %d wins, %d losses, %d ties, %d unknown"
        % (stats["wins"], stats["losses"], stats["ties"], stats["unknown_outcome"])
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
