import io
import json
import runpy
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest.mock import patch

capture = runpy.run_path(str(Path(__file__).with_name("simulation_log.py")))["capture"]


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
        with self.assertRaises(RuntimeError):
            self.replay("heavy", records)
        for index, (tag, trace) in enumerate(records, start=1):
            saved = self.directory / f"heavy-{index:03}-{tag}.json"
            self.assertEqual(json.loads(saved.read_text()), trace)
        with self.assertRaises(ValueError):
            self.replay("heavy", [("HEGEL_TRACE", {"host": "disk", "steps": []})])

    def test_lane_identity_binds_the_campaign(self):
        def lane(index, seed=100):
            return "VOPR_COVERAGE", {
                "campaign": seed, "lane": index, "distinct": 500, "report": {"histories": 500},
            }

        rows = [lane(i) for i in reversed(range(4))]
        self.replay("vopr", rows)
        for invalid in [[], rows[1:], rows[1:] + [lane(1)], rows[1:] + [lane(3, 99)]]:
            with self.assertRaises(RuntimeError):
                self.replay("vopr", invalid)

    def test_workspace_requires_hosts_and_schedule_domains(self):
        hosts = [("HEGEL_COVERAGE", {"host": str(i), "cases": 2000}) for i in range(11)]
        domains = [("DPOR_COVERAGE", {"domain": d}) for d in ("curated", "four-actors", "asymmetric")]
        self.replay("heavy", hosts + domains)
        self.replay("historical", hosts)
        for invalid in [hosts[1:] + domains, hosts + domains[1:], hosts[1:] + [hosts[1]] + domains]:
            with self.assertRaises(RuntimeError):
                self.replay("heavy", invalid)
        hosts[-1][1]["cases"] = 1999
        with self.assertRaises(RuntimeError):
            self.replay("historical", hosts)


if __name__ == "__main__":
    unittest.main()
