import io
import json
import runpy
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

script = runpy.run_path(str(Path(__file__).with_name("simulation_log.py")))
capture = script["capture"]


class SimulationLog(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.directory = Path(temp.name)

    def replay(self, suite, rows):
        lines = "".join(f"    {event} {json.dumps(value)}\n" for event, value in rows)
        with patch("sys.stdin", io.StringIO(lines)), redirect_stdout(io.StringIO()):
            capture(self.directory, suite, 100)

    def test_histories_are_preserved_on_failure(self):
        original = {"seed": 2**64 - 1, "full": True, "steps": ["Fire", "Reopen"], "require_paths": False}
        reduced = {**original, "steps": ["Fire"]}
        host = {"host": "disk", "steps": ["Perform"]}
        records = [("VOPR_ORIGINAL", original), ("VOPR_REDUCED", reduced), ("HEGEL_TRACE", host)]
        records.extend([("MEMORY_ORIGINAL", {"steps": ["Hold", "Deliver"]}), ("MEMORY_REDUCED", {"steps": ["Send"]})])
        with self.assertRaises(RuntimeError):
            self.replay("heavy", records)
        for index, (tag, trace) in enumerate(records, start=1):
            saved = self.directory / f"heavy-{index:03}-{tag}.json"
            self.assertEqual(json.loads(saved.read_text()), trace)
        with self.assertRaises(ValueError):
            self.replay("heavy", [("HEGEL_TRACE", {"host": "disk", "steps": []})])

    def test_nonreproducing_prefix_is_preserved_separately(self):
        prefix = {"host": "disk", "steps": ["Clock"]}
        with self.assertRaisesRegex(ValueError, "executed prefix"):
            self.replay("heavy", [("HEGEL_PREFIX", prefix)])
        self.assertEqual(json.loads((self.directory / "heavy-001-HEGEL_PREFIX.json").read_text()), prefix)
        self.assertFalse(any(self.directory.glob("*-HEGEL_TRACE.json")))

    def test_invalid_records_do_not_discard_later_evidence(self):
        lines = (
            'VOPR_ORIGINAL {"truncated":\n'
            'HEGEL_COVERAGE 42\n'
            'HEGEL_TRACE {"steps":[]}\n'
            'VOPR_REDUCED {"seed":0,"full":true,"steps":["Fire"],"require_paths":false}\n'
            'SQL_COVERAGE {"journal":"wal","crash":17,"io":17}\n'
            'end of log\n'
        )
        with patch("sys.stdin", io.StringIO(lines)), redirect_stdout(io.StringIO()), self.assertRaises(ValueError):
            capture(self.directory, "heavy", 7)
        self.assertTrue((self.directory / "heavy.log").read_text().endswith(lines))
        report = json.loads((self.directory / "heavy.json").read_text())
        self.assertEqual(len(report["errors"]), 3)
        self.assertEqual(report["traces"], 1)
        self.assertEqual(report["records"][0][1]["io"], 17)
        saved = self.directory / "heavy-001-VOPR_REDUCED.json"
        self.assertEqual(json.loads(saved.read_text())["steps"], ["Fire"])

    def test_lane_identity_binds_the_campaign(self):
        def lane(index, seed=100):
            return "VOPR_COVERAGE", {
                "campaign": seed, "lane": index, "distinct": 500,
                "report": {
                    "histories": 500, "journals": {"wal": 250, "delete": 250},
                    "long_histories": {"wal": 16, "delete": 16}, "longest": 384, "deepest": 170,
                },
            }

        rows = [lane(i) for i in reversed(range(4))]
        self.replay("vopr", rows)
        for change in ({"longest": 383}, {"deepest": 99}, {"journals": {"delete": 500}}, {"long_histories": {}}):
            with patch.dict(rows[0][1]["report"], change), self.assertRaises(RuntimeError):
                self.replay("vopr", rows)
        for invalid in [[], rows[1:], rows[1:] + [lane(1)], rows[1:] + [lane(3, 99)]]:
            with self.assertRaises(RuntimeError):
                self.replay("vopr", invalid)

    def test_in_memory_campaign_requires_diversity_depth_and_balanced_outcomes(self):
        hits = {
            "send": 2_500_000, "hold": 1_800_000, "deliver": 1_800_000, "retry": 900_000,
            "committed": 3_000_000, "pin": 500_000, "pin only": 25_000, "debit": 1_000_000,
            "credit": 700_000, "delayed commit": 500_000, "delayed refusal": 1_300_000,
            "retry committed": 600_000, "retry refused": 300_000, "reordered": 800_000,
        }
        report = {
            "campaign": 100, "distinct": 100_000, "steps": 7_000_000, "long": 3125, "sqlite": 64,
            "contested": 95_000, "depth": 101, "maxLag": 89, "hits": hits,
        }
        rows = [("MEMORY_COVERAGE", report)]
        self.replay("memory", rows)
        for invalid in [[], rows + rows, [("BYTE_COVERAGE", report)]]:
            with self.assertRaises(RuntimeError):
                self.replay("memory", invalid)
        for key, wrong in [
            ("campaign", 99), ("distinct", 99_999), ("steps", 6_999_999), ("long", 3124),
            ("sqlite", 63), ("contested", 74_999), ("depth", 47), ("maxLag", 15),
        ]:
            with patch.dict(report, {key: wrong}), self.assertRaises(RuntimeError):
                self.replay("memory", rows)
        for path, complement in (("reordered", None), ("delayed refusal", "delayed commit"), ("retry committed", "retry refused")):
            counters = {path: 1000}
            if complement:
                counters[complement] = hits[complement] + hits[path] - 1000
            with patch.dict(hits, counters), self.assertRaises(RuntimeError):
                self.replay("memory", rows)
        for path in hits:
            with patch.dict(hits, {path: 0}), self.assertRaises(RuntimeError):
                self.replay("memory", rows)
        for path in ("retry", "deliver", "hold", "committed", "debit", "delayed refusal", "retry committed"):
            with patch.dict(hits, {path: hits[path] + 1}), self.assertRaises(RuntimeError):
                self.replay("memory", rows)

    def test_workspace_requires_hosts_and_schedule_domains(self):
        hosts = [
            ("HEGEL_COVERAGE", {"host": name, "cases": 2000, "transitions": 4000, "rejected": 0, "maxDepth": 22})
            for name in sorted(script["HOSTS"])
        ]
        domains = [
            ("DPOR_COVERAGE", {"domain": d, "counts": {"programs": n, "total_traces": n, "naive": n * 2}})
            for d, n in script["PROGRAMS"].items()
        ]
        cuts = [("SQL_COVERAGE", {"journal": mode, "crash": 32, "io": 32}) for mode in ("wal", "delete")]
        byte_report = {
            "histories": 2000, "steps": 42000, "longest": 73, "deepest": 28, "statements": list(range(8)),
            "journals": {"wal": 1000, "delete": 1000}, "long_histories": {"wal": 245, "delete": 251},
            "hits": {label: 1 for label in script["BYTE_PATHS"]},
        }
        fuzz = [("BYTE_COVERAGE", {"report": byte_report, "distinctLong": 470})]
        controls = [
            (tag, {"mutant": name, "reachable": 2, "observed": 1, "law": "detected", "steps": 2, "seeds": [0, 1]})
            for tag, names in script["MUTANTS"].items() for name in sorted(names)
        ]
        rows = hosts + domains + cuts + fuzz + controls
        self.replay("heavy", rows)
        self.replay("historical", hosts)
        for i in range(len(rows)):
            missing = rows[:i] + rows[i + 1:]
            for invalid in [missing, missing + [rows[i - 1]], rows + [rows[i]]]:
                with self.assertRaises(RuntimeError):
                    self.replay("heavy", invalid)
        for change in ({"host": "unknown"}, {"cases": 1999}, {"rejected": 1}, {"transitions": 0}, {"maxDepth": 15}):
            with self.assertRaises(RuntimeError):
                self.replay("historical", hosts[1:] + [(hosts[0][0], {**hosts[0][1], **change})])
        control = dict(controls)
        for record, change in (
            (control["DPOR_MUTANT_COVERAGE"], {"observed": 0}),
            (control["DPOR_MUTANT_COVERAGE"], {"observed": 2}),
            (control["HOST_MUTANT_COVERAGE"], {"steps": 0}),
            (control["HOST_MUTANT_COVERAGE"], {"law": ""}),
            (control["VOPR_MUTANT_COVERAGE"], {"seeds": [0, 0]}),
            (domains[0][1]["counts"], {"programs": 0}),
            (domains[1][1]["counts"], {"total_traces": 0}),
            (cuts[0][1], {"crash": 31}),
            (cuts[1][1], {"crash": 0, "io": 0}),
            (fuzz[0][1], {"distinctLong": 127}),
            (fuzz[0][1], {"distinctLong": 497}),
            (byte_report, {"histories": 1999}),
            (byte_report, {"steps": 2000}),
            (byte_report, {"deepest": 15}),
            (byte_report, {"longest": 63}),
            (byte_report, {"statements": [3] * 8}),
            (byte_report, {"journals": {"wal": 2000}}),
            (byte_report["long_histories"], {"delete": 63}),
            (byte_report["hits"], {"crash": 0}),
        ):
            with patch.dict(record, change), self.assertRaises(RuntimeError):
                self.replay("heavy", rows)


if __name__ == "__main__":
    unittest.main()
