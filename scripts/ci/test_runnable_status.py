#!/usr/bin/env python3
import os
import runpy
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from xml.etree import ElementTree

SCRIPT = Path(__file__).with_name("runnable_status.py")
ROWS = runpy.run_path(str(SCRIPT))["status_rows"]()


class RunnableStatusTests(unittest.TestCase):
    def setUp(self):
        self.report = ElementTree.Element("testsuites")
        suites = {}
        for package, target, test in ROWS:
            binary = f"{package}::{target}" if target else package
            if binary not in suites:
                suites[binary] = ElementTree.SubElement(self.report, "testsuite", name=binary)
            self.case = ElementTree.SubElement(suites[binary], "testcase", name=test, classname=binary)
            self.suite = suites[binary]
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.path = Path(self.temp.name) / "junit.xml"

    def run_check(self, *, environment=False, write_report=True):
        if write_report:
            ElementTree.ElementTree(self.report).write(self.path, encoding="utf-8")
        env = os.environ.copy()
        env.pop("NORN_NEXTEST_JUNIT", None)
        args = [sys.executable, "-I", "-B", str(SCRIPT)]
        if environment:
            env["NORN_NEXTEST_JUNIT"] = str(self.path)
        else:
            args.extend(["--junit", str(self.path)])
        return subprocess.run(args, env=env, capture_output=True, text=True, timeout=10, check=False)

    def test_all_eight_pass(self):
        for environment in (False, True):
            with self.subTest(environment=environment):
                run = self.run_check(environment=environment)
                self.assertEqual(run.returncode, 0, run.stderr)

    def test_full_workspace_report_can_include_the_same_test_in_another_package(self):
        suite = ElementTree.SubElement(self.report, "testsuite", name="norn-api")
        ElementTree.SubElement(suite, "testcase", name=self.case.attrib["name"])
        run = self.run_check()
        self.assertEqual(run.returncode, 0, run.stderr)

    def test_same_test_under_wrong_target_is_missing(self):
        self.suite.remove(self.case)
        wrong_suite = ElementTree.SubElement(self.report, "testsuite", name="norn-cell::suites")
        wrong_suite.append(self.case)
        run = self.run_check()
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("found 0", run.stderr)

    def test_duplicate_test_fails(self):
        self.suite.append(self.case)
        run = self.run_check()
        self.assertNotEqual(run.returncode, 0)
        self.assertIn("found 2", run.stderr)

    def test_skipped_test_fails(self):
        ElementTree.SubElement(self.case, "skipped")
        run = self.run_check()
        self.assertNotEqual(run.returncode, 0)
        self.assertIn(": skipped", run.stderr)

    def test_failed_or_errored_test_fails(self):
        for outcome in ("failure", "error"):
            with self.subTest(outcome=outcome):
                self.case[:] = [ElementTree.Element(outcome)]
                run = self.run_check()
                self.assertNotEqual(run.returncode, 0)
                self.assertIn(f": {outcome}", run.stderr)

    def test_explicit_missing_report_fails(self):
        run = self.run_check(write_report=False)
        self.assertNotEqual(run.returncode, 0)
        self.assertIn(str(self.path), run.stderr)


if __name__ == "__main__":
    unittest.main()
