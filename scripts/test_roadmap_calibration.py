import json
import tempfile
import unittest
from pathlib import Path

from roadmap_calibration import CASES, prepare, reconcile


class RoadmapCalibrationTests(unittest.TestCase):
    def test_masked_key_never_appears_in_packet_fields(self):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch) / "cards"
            prepare(directory, 120)
            packet = json.loads((directory / "packet.json").read_text(encoding="utf-8"))
            key = json.loads((directory / "key.json").read_text(encoding="utf-8"))
            self.assertEqual(len(packet), len(CASES))
            self.assertEqual(set(key), {card["id"] for card in packet})
            fixtures = {material: rating for material, rating in CASES}
            self.assertTrue(all(set(card) == {"id", "observation"} for card in packet))
            self.assertNotEqual([card["observation"] for card in packet],
                                [material for material, _ in CASES])
            sheet = [{"id": card["id"], "rating": fixtures[card["observation"]]} for card in packet]
            self.assertTrue(reconcile(key, sheet)["calibration_agrees"])
            wrong = next(row for row in sheet if row["rating"] == "hard_stop")
            wrong["rating"] = "supported"
            self.assertEqual(reconcile(key, sheet)["mismatched"], [wrong["id"]])
            with self.assertRaises(FileExistsError):
                prepare(directory, 120)

    def test_missing_duplicate_and_unknown_scores_fail(self):
        key = {"positive": "supported", "negative": "hard_stop"}
        first = {"id": "positive", "rating": "supported"}
        for sheet in ([first], [first, first], [first, {"id": "wrong", "rating": "hard_stop"}],
                      [first, {"id": "negative", "rating": "pass"}]):
            with self.subTest(sheet=sheet), self.assertRaises(ValueError):
                reconcile(key, sheet)


if __name__ == "__main__":
    unittest.main()
