import unittest
from unittest.mock import patch

import pandas as pd

from norn_regression.study import RegressionStudy
from norn_regression.suite import Check


RECEIPT = "sha256:" + "1" * 64


def diagnostic(status):
    return Check("normality", "Jarque-Bera", "residuals", status, "n/a", None, "", "", "")


class Fixture:
    where = {"org_id": "sample", "environment_id": "dev"}

    def __init__(self):
        times = ["2026-03-01T00:00:00Z", "2026-03-02T00:00:00Z"]
        self.frame = pd.DataFrame(dict(id=["a", "b"], version=[1, 1], x=[1, 2], y=[3, 4], at=times, known=times))
        self.frame.attrs.update(snapshot="one", withheld=0)
        self.calls = []
        self.state = {"publication_status": "preregistered"}

    def export(self, object_type, names):
        return self.frame

    def rows(self, object_type):
        return pd.DataFrame([dict(**self.calls[0][1], **self.state)])

    def call(self, action, values, key):
        self.calls.append((action, values, key))
        return {"action": action}


class StudyTest(unittest.TestCase):
    def setUp(self):
        self.cell = Fixture()
        boundary = "2026-03-02T00:00:00Z"
        self.study = RegressionStudy("sample.Observation", "y", ("x",), "at", "known", boundary, boundary, "sha256:" + "2" * 64)

    def test_incomplete_or_leaking_exports_never_register(self):
        for attrs in [dict(withheld=1), dict(withheld=None), dict(snapshot=None)]:
            cell = Fixture()
            cell.frame.attrs.update(attrs)
            with self.assertRaises(ValueError):
                self.study.preregister(cell, "study", "owner")
            self.assertFalse(cell.calls)
        for column, value in [("id", "b"), ("version", 0), ("known", "2026-03-02T00:00:00Z"), ("at", "2026-03-01")]:
            cell = Fixture()
            cell.frame.loc[0, column] = value
            with self.assertRaises(ValueError):
                self.study.preregister(cell, "study", "owner")
            self.assertFalse(cell.calls)

    @patch("norn_regression.study.assumption_suite")
    def test_replay_split_and_receipt(self, suite):
        self.study.preregister(self.cell, "study", "owner")
        self.cell.frame = self.cell.frame.iloc[::-1].copy()
        self.study.preregister(self.cell, "study", "owner")
        self.assertEqual(self.cell.calls[0], self.cell.calls[1])
        for status in ("warn", "fail", "not_applicable"):
            suite.return_value = ([diagnostic(status)], {"n": 1})
            with self.assertRaises(ValueError):
                self.study.evaluate(self.cell, "study", RECEIPT)
        self.assertEqual(len(self.cell.calls), 2)
        suite.return_value = ([diagnostic("pass")], {"n": 1})
        self.study.evaluate(self.cell, "study", RECEIPT)
        self.assertEqual(suite.call_args.args[0].id.tolist(), ["a"])
        self.assertEqual(self.cell.calls[-1][:2], ("analytics.study.evaluate", {"id": "study", "receipt": RECEIPT}))
        self.cell.frame.loc[1, "y"] = 9
        with self.assertRaises(ValueError):
            self.study.evaluate(self.cell, "study", RECEIPT)
        self.assertEqual(len(self.cell.calls), 3)

    @patch("norn_regression.study.assumption_suite")
    def test_publication_requires_current_population_and_stored_evaluation(self, suite):
        suite.return_value = ([diagnostic("pass")], {"n": 1})
        self.study.preregister(self.cell, "study", "owner")
        with self.assertRaises(ValueError):
            self.study.publish(self.cell, "study", RECEIPT)
        self.cell.state.update(publication_status="evaluated", receipt_digest=RECEIPT, diagnostics_passed=False)
        with self.assertRaises(ValueError):
            self.study.publish(self.cell, "study", RECEIPT)
        self.cell.state.update(diagnostics_passed=True)
        with self.assertRaises(ValueError):
            self.study.publish(self.cell, "study", "sha256:" + "3" * 64)
        self.cell.frame.loc[1, "version"] = 2
        with self.assertRaises(ValueError):
            self.study.publish(self.cell, "study", RECEIPT)
        self.assertEqual(len(self.cell.calls), 1)
        self.cell.frame.loc[1, "version"] = 1
        self.study.publish(self.cell, "study", RECEIPT)
        self.assertEqual(self.cell.calls[-1][:2], ("analytics.study.publish", {"id": "study"}))
