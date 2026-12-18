# Norn Work

Use this local package to resolve a reported deposit and run a blind cash count. The package includes Studio, its two app definitions, the UI pack, a matching native Norn executable and CSV examples. It needs Bun 1.4.5 on the matching OS and CPU. The bundled launcher runs on loopback. Keep the data directory private. The local sample uses fictional people and synthetic records. An installation under Studio uses the existing Norn account and workspace.

## Start with synthetic data

Unpack the archive and run these commands from its directory. Keep the package intact. Copy examples and pages outside it before editing. Choose a new private data directory outside the package. Port 8791 must be free.

```sh
bun work.js verify
bun work.js demo "$HOME/.local/share/norn/work-demo"
```

The first command checks the packaged files against the manifest and re-admits the pages using the bundled executable. Verify the archive checksum separately against a trusted copy before running the launcher.

Open [Norn Work](http://127.0.0.1:8791/) in a browser. Use the exact address printed by the launcher. In a regular window choose **Sam**. In a private window choose **Kim**. Choose **Try sample data** in both windows. The separate **Start with an empty sample** choice starts empty and has its own durable cell. Anyone with local access can choose either person. Use synthetic data only.

1. As Sam, open **Receivables**. Choose **Try sample data** and review the two orders and buyer report. Import the ready rows. The reported deposit leaves the full $48,200 outstanding on Beacon Foods.
2. Open the case and request evidence. Check the change and confirm it. Reloading the page preserves the request.
3. As Kim, use **Import records** and **Try sample data** to review and record the statement credit. Open the case, confirm the evidence request and match the credit. Evidence and matching leave the balance unchanged.
4. As Sam, refresh the case. Check the proposed received and outstanding amounts, then request approval.
5. As Kim, refresh, approve or decline and enter the reason. A decline leaves the balance unchanged and returns the case to Sam. An approval authorizes Sam to apply this exact credit once.
6. As Sam, refresh, check and confirm the allocation. Reopen **All records**. The order is part paid, with $20,000 received and $28,200 outstanding. The other $1,200 order remains open, so the workspace shows $29,400 outstanding. The reported discrepancy leaves **Needs attention**. Select **Received** for the contributing order or **Outstanding** for both open balances. Open a row and use Back to return to the same selection.
7. For an interrupted response, refresh the record before retrying. Check the history. If applied, **Retrieve receipt** requests the original result using the same operation identity. If the receipt is unavailable, keep the case for review. Avoid creating a new proposal to recover an existing payment.

For **Cash count**, Kim sets up the till, assigns Sam, opens the shift and enters a starting float. Sam submits a counted amount without seeing the expected balance. Kim opens the protected amounts for review, records the comparison and closes the shift. A variance records a difference and does not post an adjustment. A reveal is scoped to the signed-in person and record version and expires after two minutes. Before starting the next shift, the supervisor who closed the till can use **Retrieve closing receipt** to recover the original result.

Stop with Ctrl+C. Run the same command with the same data directory to resume. Select the sample person and workspace again after a restart. Open **Account and settings** to switch workspaces or choose another person.

## Import files into the empty sample

Choose **Start with an empty sample** in both windows. Bring in one CSV file at a time. Review each row, then record the ready rows. For the reference journey, Sam imports `examples/orders.csv`, then `examples/buyer-report.csv`. Kim imports `examples/statement.csv` later. To exercise a hold, use `examples/report-to-correct.csv` before the buyer report. Correct the missing order reference to ORD-1045 in the file and preview it again.

Use the header in `examples/template.csv`. Files are UTF-8, at most 256 KiB and 250 data rows. Use one line per record, comma separators, doubled quotes within quoted fields and no thousands separators in amounts. Leave unused columns blank.

| Record | Required fields in addition to record, order, currency and amount | Who |
| --- | --- | --- |
| order | customer, account | Collector |
| report | reference | Collector |
| credit or debit | customer, account, reference, source, version, booked, observed | Reviewer |

Use positive USD with at most two fraction digits. The runtime receives integer cents. The buyer report amount is the total claimed paid to date on the order. The order reference links the statement to the receivable. The buyer’s reference and the bank’s entry reference may differ. Use the original bank reference, a stable statement source, a positive integer version, an ISO booking date and an observation timestamp such as `2026-01-06T09:00:00Z`. The source and reference identify a statement entry independently of the filename. A newer version corrects an unallocated entry and requires fresh matching and approval. The previous observation remains in history. Import `examples/statement-v2.csv` while the first credit is approved and awaiting allocation to exercise this check. An allocated entry cannot be replaced. A debit cannot fund an allocation.

## Use an existing Norn account

Build a separate package from the Studio source directory with the HTTPS origin of the existing Norn account service.

```sh
EXACT_STUDIO_ORIGIN=https://studio.example.org bun run pack:work
bun dist/work/work.js verify
bun dist/work/work.js serve DATA
```

Before running the last command, create a private directory with mode 0700 and supply the file `workspaces.json` there. Replace `DATA` with that directory. Use the actual user, workspace and environment IDs from the existing account service. The names below are examples. The subject ID determines assignments. An email address, display name or workspace owner title grants no app access.

```json
{
  "workspaces": [
    {"id":"office","name":"Office","environmentId":"live","practice":false,"apps":["receivables","cash-count"]}
  ],
  "users": [
    {"id":"alex","name":"Alex","workspaceRoles":{"office":["collector","cashier"]}},
    {"id":"drew","name":"Drew","workspaceRoles":{"office":["reviewer","supervisor"]}}
  ]
}
```

Route `/work` and `/work/*` to `127.0.0.1:8791` on that host. Preserve the full path, query, public host, cookies, origin and browser fetch metadata. Leave `/` and `/api/*` with the existing service. Keep the loopback host private. See the [host contract](WORK-HOST.md).

Open `/work/`. A signed-in person goes straight to the active workspace. A signed-out person chooses **Open Norn** and completes the existing sign-in flow, then returns to the original tab and chooses **I’ve signed in**. Opening a record link before signing in keeps that destination. Use **Account and settings** to switch workspaces or sign out of Norn.

Keep the account service origin, workspace ID, environment and practice flag stable for the lifetime of a cell. To change assignments, stop the host, edit the configuration and restart. Reload open pages. The sample and hosted packages reject each other’s launch modes. Use a new directory when trying the sample or migrating from an earlier launcher.

Use only installed apps and their roles. Each app needs independent people. Grant cashier and supervisor to different people. Missing sources, incompatible definitions, unsupported roles and incomplete assignments stop setup. Keep the data directory separate from the web assets. Authority to run the CLI and read the private directory is administrative authority.

## Publish a page change

Start from a copy of `definitions/receivables.screen.ts` or `definitions/cash-count.screen.ts` outside the package. Edit the title, accent, queue size or an action's allowed return destination. For example, change the destination of `request_evidence` from `record` to `queue`. The page parser reads literal declarations without executing the supplied TypeScript.

```sh
bun work.js inspect DATA
bun work.js preview DATA receivables PAGE_FILE
bun work.js publish DATA receivables PAGE_FILE DIGEST EXPECTED_REVISION CURRENT_HASH
bun work.js history DATA
bun work.js preview-rollback DATA TARGET_REVISION
bun work.js rollback DATA TARGET_REVISION DIGEST EXPECTED_REVISION CURRENT_HASH
```

The preview shows the impact and returns `digest`, `expectedRevision` and `currentHash`. Pass those exact values only after reviewing the diff. Preview is private. Publication rechecks the digest, current revision and dependencies. A stale browser must reload. Rollback re-admits the old sources as a new revision. Business records and access grants stay in place. These changes take effect without rebuilding the client or adding application CI.

The native host currently uses explicit refresh for other users' changes. See [host capabilities](WORK-HOST.md) for the supported routes and evidence limits.
