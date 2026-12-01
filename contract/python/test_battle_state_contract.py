"""Python side of the M0 gate.

Run from `contract/python`:  python3 -m unittest -v test_battle_state_contract
"""

import json
import unittest
from pathlib import Path

import battle_state_contract as contract

FIXTURES = Path(__file__).resolve().parents[1] / "fixtures"


class ContractTest(unittest.TestCase):
    def setUp(self):
        self.derived = FIXTURES / "derived_state.v1.json"
        if not self.derived.exists():
            self.skipTest(
                "derived_state.v1.json missing — generate it with: "
                "cargo run -p state-contract --bin battle_state -- derive "
                "../contract/fixtures/protocol-gen9ou.txt p1"
            )

    def test_loads_and_validates(self):
        document = contract.load(self.derived)
        self.assertEqual(document["meta"]["version"], contract.CONTRACT_VERSION)
        self.assertEqual(document["meta"]["generator"], "state-contract/protocol")

    def test_replay_facts_survive_the_json_boundary(self):
        document = contract.load(self.derived)

        self.assertEqual(document["meta"]["turn"], 10)
        self.assertEqual(document["meta"]["unparsed"], [])

        ours = document["sides"]["one"]
        self.assertEqual(ours["name"], "MegaGliscor")
        self.assertEqual(ours["active_index"], 4)
        self.assertEqual(ours["conditions"]["stealth_rock"], 1)

        self.assertEqual(document["sides"]["two"]["conditions"]["spikes"], 2)
        self.assertEqual(document["field"]["weather"]["kind"], "sand")
        self.assertEqual(document["field"]["weather"]["turns"], -1)

        species = contract.known_species(ours)
        self.assertEqual(species[0], "gliscor")
        self.assertEqual(species[-1], "tyranitar")
        self.assertNotIn("cinderace", species)

    def test_revealed_moves_are_readable(self):
        document = contract.load(self.derived)
        moves = contract.revealed_moves(document["sides"]["two"])
        observed = {entry["move"] for entry in moves}
        self.assertIn("KOWTOWCLEAVE", observed)
        self.assertIn("SWORDSDANCE", observed)

    def test_canonical_dump_round_trips(self):
        document = contract.load(self.derived)
        dumped = contract.canonical_dump(document)
        self.assertEqual(json.loads(dumped), document)

    def test_rejects_wrong_version(self):
        document = json.loads(self.derived.read_text(encoding="utf-8"))
        document["meta"]["version"] = 99
        with self.assertRaises(contract.ContractError):
            contract.validate(document)


if __name__ == "__main__":
    unittest.main()
