# One-click regression assumptions

`norn_regression.check_regression(type, target, features, cell=..., order=None)`
reads an object type from a cell through the generated client (only the
objects the caller may read), runs the applied-regression assumption suite
with statsmodels and scipy (pinned in `requirements.txt`), and records the
results in the cell through the governed actions in
`definitions/regression.ts`: one `stats.ModelSpec` (type, target, features,
order field, dataset revision, rows used, library versions) and one
`stats.AssumptionCheck` per check. Each check has a status, the statistic, the
p-value when the test has one, the threshold and its source, and a remediation
hint.

| Assumption | Tests |
|---|---|
| missing values | share missing per field |
| sanity | constant and near-constant features; leakage (a feature identical or nearly identical to the target) |
| linearity | Ramsey RESET |
| normality of residuals | Jarque-Bera; Shapiro-Wilk (n ≤ 5000); Q-Q points in `result.plots` |
| homoscedasticity | Breusch-Pagan; White |
| independence | Durbin-Watson, when an order field is named (`order=`); otherwise `not_applicable` |
| multicollinearity | VIF per feature; condition number of the scaled design |
| influence | Cook's distance; leverage; externally studentized residuals |

**Reproducible.** The dataset revision is a hash of every row's id and
version. The spec id hashes the type, target, features, order field, suite
version and revision, and every action call's idempotency key derives from it.
Rerunning on the same revision replays the same calls and gets the same
receipts; a write to the dataset records a new spec beside the old one.

**Hosted: one click in Studio.** Studio's button calls
`stats.checkrequest.submit` and creates a `stats.CheckRequest` with status
`queued`. The worker (`python -m norn_regression.worker`, image from
`Dockerfile`) runs next to the hosted cell. It reaches the cell through
Studio's proxy (`NORN_URL=https://<studio>/api/host`) with a Studio API key
(`NORN_TOKEN_FILE`, sent as `x-api-key`), polls every 5 s, runs the queued
requests, and reports `running`, then `done` with the spec id or `failed` with
the reason, through `stats.checkrequest.finish`. The queue is the cell; every
step has a receipt. Run one worker per cell. `stats.regression.access` grants
role `member` the four stats actions.

The same function stays callable from Python. It works on any object type
whose fields hold numbers or numeric text, such as a dataset uploaded as CSV.

**Files**
- `check_regression.py`: the notebook cell (`# %%`).
- `synthetic.py`: a seeded dataset with known violations: heteroscedastic, AR(1) errors in `t`, `x3` collinear with `x1` and `x2`.
- `test_suite.py`: the suite against known violations, without a cell.
- `bun run-demo.ts WORKDIR`: generates the client, runs tests, serves `definitions/` with `norn dev`, seeds 2,000 samples, and runs the notebook and `e2e_check.py`. The end-to-end check includes the worker running one queued request and failing one with its reason.
- `norn_regression/worker.py` and `Dockerfile`: the hosted job runner.

**Limits.**
- The model is ordinary least squares with an intercept. Rows with a missing value are dropped.
- Fitted values and residuals are returned for plotting, not stored in the cell.
- Absence is a typed null, never "": `order_field` when no order field is named, `p_value` for checks without one, a request's `spec` until it is done and `error` unless it failed. These are nullable properties, written through nullable action inputs (`Schema.NullOr`).

## Preregister a time-split study

`norn_regression.study.RegressionStudy` requires a host with the analytical export route, the generated action client and the analytics pack. It refuses exports without an explicit snapshot and zero withheld rows. Use a governed dataset whose knowledge timestamp records when that exact version became available.

```python
from norn_regression.study import RegressionStudy

study = RegressionStudy(
    "sample.Observation", "outcome", ("temperature", "duration"),
    "occurred_on", "known_at", "2026-03-01T00:00:00Z",
    "2026-03-01T00:00:00Z", installed_definitions_digest,
)
study.preregister(cell, "sample-study", "analyst")
report = study.diagnose(cell, "sample-study")
```

Training excludes the cutoff. Holdout includes its start. The population digest binds scope, type, identities, versions and selected values across both splits. The method digest includes the supplied definitions digest, method, libraries, fields and split boundaries. The caller must obtain that definitions digest from the installation. These client-side checks do not attest it.

`study.evaluate(cell, "sample-study", receipt_reference)` repeats the checks and forwards the reference only when all diagnostics passed. The analytics action must verify the receipt. An unevaluated diagnostic blocks this helper. Call `study.publish(cell, "sample-study", receipt_reference)` explicitly after evaluation. It checks the stored evaluated state, receipt digest and diagnostics flag, then repeats the population and assumption checks before requesting publication.

These helpers require a compatible trusted export, analytics actions and a receipt verifier on the host. The SDK cannot issue receipts or assess holdout performance. Client checks alone cannot enforce publication policy or prevent concurrent changes on the server.
