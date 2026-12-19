# Report reconciliation

A submitter opens a case from the evidence for one complete report window. A different person compares the totals and reviews any repeated lines. A correction adds a linked revision and keeps the previous evidence and decision intact. The pack records these reviews without importing sales rows, posting entries or changing a source system.

## Use the signed workspace

In **Work → Views → Report reconciliation**, choose **Add report**. Select a summary, choose **Check change**, and inspect the proposed case before choosing **Save for review**. A check alone leaves the case unchanged.

Use [the example summary](examples/report-summary.json) to exercise a disagreement. The line sum matches the first page at USD 1,250.00, but the second page prints USD 1,200.00. Open **Evidence** to see which page differs. The reviewer can request a correction. Confirmation remains blocked until the evidence agrees. A repeated row also blocks confirmation, even when the totals agree.

Open a returned case and choose **Add corrected report**. Keep the same `caseRef` and currency. Supply a new `caseId`, a unique `revisionLinkId`, fresh receipt and evidence references, and the new report and receipt digests. The reviewer can compare revisions in **History**.

If a save is interrupted, check the same request again. Reuse its original file and identifiers. On a completed decision, the reviewer can recover their receipt. On an earlier returned revision, the person who submitted the correction can recover its receipt with the original correction file. Retrying an identical request returns the original receipt.

## Prepare a summary

Use the [example](examples/report-summary.json) for the JSON shape. The signed workspace accepts a file up to 64 KiB.

- Include the source receipt reference, schema and digest, a redacted source key, the evidence key, and the report schema and digest. Use SHA-256 digests in lowercase hexadecimal, optionally prefixed with `sha256:`.
- Cover pages 1 through the end in order, up to 100 pages. Include each page's schema and document digest. Supply printed totals on every page or omit them on every page.
- Keep the original line sum, printed total, signed difference, row counts, and all repeated pairs with their first and repeated page and line coordinates. The limit is 100 pairs. Leave duplicates in the observed total.
- Use decimal strings with at most two fractional digits for AUD, CAD, CHF, EGP, EUR, GBP, NZD and USD. Use whole units for JPY. Retain any higher precision upstream. This workflow refuses unsupported precision without rounding.

The summary binds a review to submitted references. It cannot authenticate an external document or reconstruct missing originals. Retain originals in the authorized source system.

## Install editable source

From a consuming Norn project, set `NORN_OSS_REVISION` to a repository revision containing this pack. Use the installed CLI to copy the source and record its revision in the project lock.

```sh
norn add report-reconciliation --from Norn-cloud/norn-oss --ref "$NORN_OSS_REVISION"
norn check --source . --foundation
norn test --source . --foundation packs/report-reconciliation/scenarios/report-reconciliation.scenario.json
```

[The model](src/reconciliation.norn.ts) declares the actions, views and access policy. [The scenario](scenarios/report-reconciliation.scenario.json) covers accepted changes and refusals. Installing source grants no access. The signed host must admit the model. The current user's existing `report_reconciliation_opener` and `report_reconciliation_reviewer` duties govern the available controls. A user with both duties still cannot review their own submission.
