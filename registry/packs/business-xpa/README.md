# Business xP&A

`xpa.MarketObservation` is an immutable observation with a source record, issuer, source version, evidence digest, and measurement time. The governed record action supplies the acceptance time from the cell clock. Each source system and source record pair can be recorded once, and the measurement time must be on or before that acceptance time.

The observation implements `core.Observation` and retains all four evidence fields with a digest consistency law. `Norn.type` supplies the registry interface, immutable flag, clock origins, and named composite identity. `Norn.pick` derives the action's ID output schema from the object.

`finance_controller` and `treasury_analyst` can record and read observations. `cfo` and `auditor` have read-only market access. The `owner` role has market read access because the cell installs retained questions under that role and checks collection access at installation. The CFO and finance controller can read workforce records under the existing marking policy.

The `xpa.market_observations` projection retains `xpa.market_value_sum`. It sums USD market valuations over the caller's authorized rows in the configured reporting window. The scenario verifies that a simulated valuation changes the fork's total while main retains its original total. A plain `member` fails collection authorization with `authz.denied` before the cell computes an aggregate.

The executive dashboard in `src/xpa-questions.ts` declares three questions over the caller's authorized rows. It displays daily market rates by metric, subject, unit, and currency, monthly leave movement by branch and entry kind, and monthly net payroll by branch and currency.

## Verification

See the [registry verification commands](../../README.md#verify-the-business-packs). Run the scenario from `src/xpa.ts` so the cell also installs the retained question. Compile the executive dashboard separately with `norn dashboard src/xpa-questions.ts`.
