"""Test that missing, mixed or incomplete route evidence cannot pass."""

import importlib.util
from pathlib import Path
import unittest

SCRIPT = Path(__file__).resolve().parents[2] / "scripts/check-layout-selected.py"
spec = importlib.util.spec_from_file_location("check_layout_selected", SCRIPT)
gate = importlib.util.module_from_spec(spec)
spec.loader.exec_module(gate)

NG = "[layout-selected] engine=ng reason=default"
LEGACY = "[layout-selected] engine=legacy reason=forced"
PHASES = ["geometry", "paint"]


def phase(name, *events):
    return [f"[layout-gate] begin {name}", *events, f"[layout-gate] end {name}"]


class LayoutSelectedGateTests(unittest.TestCase):
    def test_positive_ng_and_forced_legacy(self):
        for row, engine, reason in [(NG, "ng", "default"), (LEGACY, "legacy", "forced")]:
            counts = gate.check(phase("geometry", row) + phase("paint", row, row),
                                PHASES, engine, reason)
            self.assertEqual(counts, {"geometry": 1, "paint": 2})

    def test_missing_trace_or_admission_only_is_not_a_pass(self):
        for rows in [[], phase("geometry", "[layout-ng] ng") + phase("paint", NG),
                     phase("geometry", NG), phase("geometry", NG) + phase("paint")]:
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                gate.check(rows, PHASES, "ng", "default")

    def test_selected_fallback_is_a_failure_even_after_ng_admission(self):
        rows = phase("geometry", NG) + phase("paint", "[layout-ng] ng",
                                             "[layout-selected] engine=legacy reason=fallback")
        with self.assertRaisesRegex(ValueError, "unexpected selected layout"):
            gate.check(rows, PHASES, "ng", "default")

    def test_duplicate_unscoped_reordered_or_incomplete_phases_fail(self):
        correct = phase("geometry", NG) + phase("paint", NG)
        for rows in [correct + phase("paint", NG), [NG] + correct,
                     phase("paint", NG) + phase("geometry", NG), correct[:-1]]:
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                gate.check(rows, PHASES, "ng", "default")


if __name__ == "__main__":
    unittest.main()
