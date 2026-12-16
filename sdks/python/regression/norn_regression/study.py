from __future__ import annotations

import hashlib
from dataclasses import dataclass
from numbers import Integral
from typing import TYPE_CHECKING

import pandas as pd

from .receipt import _require_digest, canonical_json, encode_dataset_snapshot
from .suite import Check, assumption_suite, environment

if TYPE_CHECKING:
    from .cell import Cell


def _utc(value: object) -> pd.Timestamp:
    if not isinstance(value, (str, pd.Timestamp)):
        raise ValueError("expected an absolute UTC timestamp")
    parsed = pd.Timestamp(value)
    if pd.isna(parsed) or parsed.tzinfo is None or parsed.utcoffset() != pd.Timedelta(0):
        raise ValueError("expected an absolute UTC timestamp")
    return parsed.tz_convert("UTC")


def _digest(domain: str, *parts: object) -> str:
    return hashlib.sha256(canonical_json([domain, *parts])).hexdigest()


@dataclass(frozen=True)
class Diagnostics:
    population_digest: str
    method_digest: str
    checks: tuple[Check, ...]
    training_rows: int
    holdout_rows: int

    @property
    def ready_for_evaluation(self) -> bool:
        if not self.checks:
            return False
        checks = {check.test: check for check in self.checks}
        large_sample_shapiro = (
            self.training_rows > 5000
            and (shapiro := checks.get("Shapiro-Wilk")) is not None
            and shapiro.status == "not_applicable"
            and (jarque_bera := checks.get("Jarque-Bera")) is not None
            and jarque_bera.status == "pass"
        )
        return all(
            check.status == "pass"
            or (check.test == "Shapiro-Wilk" and large_sample_shapiro)
            for check in self.checks
        )


@dataclass(frozen=True)
class RegressionStudy:
    object_type: str
    target: str
    features: tuple[str, ...]
    occurred_on: str
    known_at: str
    train_cutoff_at: str
    holdout_start_at: str
    definitions_digest: str

    def _prepare(self, cell: Cell) -> tuple[dict, pd.DataFrame, int]:
        _require_digest(self.definitions_digest, "installed definitions")
        features = sorted(self.features)
        names = [self.target, *features, self.occurred_on, self.known_at]
        if (not features or len(set(names)) != len(names) or {"id", "version"}.intersection(names)
                or any(not name.strip() or "," in name for name in names)):
            raise ValueError("expected distinct model and time fields and a definitions digest")
        cutoff, start = _utc(self.train_cutoff_at), _utc(self.holdout_start_at)
        if cutoff > start:
            raise ValueError("training overlaps holdout")
        rows = cell.export(self.object_type, names)
        if (rows is None or not rows.attrs.get("snapshot") or rows.attrs.get("withheld") != 0
                or not rows.columns.is_unique or not set(["id", "version", *names]).issubset(rows.columns)):
            raise ValueError("a complete versioned export is required")
        if (not rows.id.map(lambda x: isinstance(x, str) and bool(x.strip())).all()
                or not rows.id.is_unique or not rows.version.map(
                    lambda x: isinstance(x, Integral) and not isinstance(x, bool) and x > 0).all()):
            raise ValueError("invalid or duplicate row identity")
        occurred = rows[self.occurred_on].map(_utc)
        known = rows[self.known_at].map(_utc)
        train = occurred < cutoff
        holdout = occurred >= start
        if not train.any() or not holdout.any() or (known[train] >= cutoff).any():
            raise ValueError("empty split or training data unavailable at cutoff")
        dataset = encode_dataset_snapshot(rows, ["version", *names])
        population = _digest("norn.study.population.v1", cell.where, self.object_type,
                             hashlib.sha256(dataset).hexdigest())
        method = _digest("norn.study.ols.v1", self.definitions_digest, environment(), pd.__version__,
                         self.target, features, self.occurred_on, self.known_at,
                         self.train_cutoff_at, self.holdout_start_at)
        pins = dict(population_digest=population, method_digest=method, train_cutoff_at=self.train_cutoff_at,
                    holdout_start_at=self.holdout_start_at)
        training = rows.loc[train, ["id", *names]].copy()
        training[self.occurred_on] = occurred[train]
        return pins, training, int(holdout.sum())

    def preregister(self, cell: Cell, study_id: str, owner_id: str) -> dict:
        pins, _, _ = self._prepare(cell)
        values = dict(id=study_id, owner_id=owner_id, study_code=study_id, **pins)
        return cell.call("analytics.study.preregister", values, _digest("norn.study.preregister.v1", values))

    def _registered(self, cell: Cell, study_id: str, state: str) -> tuple[dict, pd.DataFrame, int]:
        pins, training, held = self._prepare(cell)
        studies = cell.rows("analytics.Study")
        matches = studies.loc[studies["id"] == study_id].to_dict("records") if "id" in studies else []
        if len(matches) != 1 or matches[0].get("publication_status") != state or any(
                matches[0].get(key) != value for key, value in pins.items()):
            raise ValueError("missing, stale or mismatched preregistration")
        return matches[0], training, held

    def _diagnostics(self, study: dict, training: pd.DataFrame, held: int) -> Diagnostics:
        checks, plots = assumption_suite(training, self.target, sorted(self.features), self.occurred_on)
        if plots["n"] != len(training):
            raise ValueError("incomplete training population")
        return Diagnostics(study["population_digest"], study["method_digest"], tuple(checks), len(training), held)

    def diagnose(self, cell: Cell, study_id: str) -> Diagnostics:
        return self._diagnostics(*self._registered(cell, study_id, "preregistered"))

    def evaluate(self, cell: Cell, study_id: str, receipt: str) -> dict:
        _require_digest(receipt, "evaluation receipt")
        if not self.diagnose(cell, study_id).ready_for_evaluation:
            raise ValueError("complete passing diagnostics and an evaluation receipt are required")
        values = dict(id=study_id, receipt=receipt)
        return cell.call("analytics.study.evaluate", values, _digest("norn.study.evaluate.v1", values))

    def publish(self, cell: Cell, study_id: str, receipt: str) -> dict:
        _require_digest(receipt, "evaluation receipt")
        study, training, held = self._registered(cell, study_id, "evaluated")
        if study.get("receipt_digest") != receipt or study.get("diagnostics_passed") is not True:
            raise ValueError("the stored evaluation does not authorize publication")
        if not self._diagnostics(study, training, held).ready_for_evaluation:
            raise ValueError("diagnostics no longer pass")
        key = _digest("norn.study.publish.v1", study_id, receipt, study["population_digest"], study["method_digest"])
        return cell.call("analytics.study.publish", {"id": study_id}, key)
