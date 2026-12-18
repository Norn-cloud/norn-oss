# Operations host and qualification

The local web host serves Studio and starts a durable native Norn cell for each workspace. The launcher binds to loopback. A code delivered in the private terminal starts a browser session. The host derives the actor, organization, environment and domain roles from that session and signs short-lived tokens for the cell. Keep access to the terminal and data directory private. This setup is for local evaluation with synthetic data.

## Reproduce the journey

From a package, run `bun operations.js verify` and follow the [operator walkthrough](README.md) in separate regular and private windows. Use a fresh data directory. From a Studio source checkout, follow the build instructions in [the Studio guide](https://github.com/Norn-cloud/norn-oss/tree/main/apps/studio) and run `bun scripts/verify-operations.ts` with a current native `norn` on PATH. The script starts a fresh signed cell, uses the browser gateway, exercises interruptions at the transport boundary and removes its temporary state. It exits unsuccessfully on an unexpected outcome.

Record the client and executable hashes from `release.json`. Its pages include hashes of the checked domain and initial page and the receipt for the build’s admission. A new admission generates its own receipt. Run `bun operations.js inspect DATA` for the currently installed pages, revision and hash. Publication and rollback produce new entries in `bun operations.js history DATA`. Access grants and business history remain in the workspace.

## Supported operations

| Need | Local web host |
| --- | --- |
| Identity and workspace | Sign in, list memberships, activate a workspace and sign out. A change rotates the session pin. |
| Installed definitions | The host loads typed sources with `norn serve --source`. A changed domain requires a migration. Page revisions are independent of domain migrations. |
| Work queue and history | Read authorized `/v1/objects` pages and project the state and related observations. Read up to 50 pages of 200 per object type. Withheld records, uncertain totals and inconsistent pages cannot produce a complete balance or an actionable offer. |
| Proposed changes | Use the installed v2 action’s preflight and commit endpoints. Bank evidence, matching, requesting review, deciding and applying are separate typed transitions. A decision alone never allocates money. |
| Independent review | The native review endpoint rejects a pinned mount. Operations uses a typed proposal, a different reviewer and the original requester. Applying the decision updates the receivable, credit and proposal in one action. |
| Protected values | The supervisor explicitly requests each marked value through the audited object reveal endpoint. The cashier receives no opening amount. |
| Recovery | Refresh the authoritative record. The original actor can resubmit the same completed allocation or most recent closed shift with its original operation key to retrieve the receipt. |
| Optional surfaces | Requests to `/v1/inbox`, `/v1/decisions`, `/v1/runs`, `/v1/history` and `/v1/subscribe` through the gateway return 404. Changes refresh the initiating screen. Other users choose **Refresh**. |

Writes require matching session and revision pins. The host checks membership, role, environment and revision before forwarding requests and again before returning the response. Bodies are limited to 1 MiB and native calls time out after 10 seconds. Code requests are limited to five per email per minute, one per email every 30 seconds and 20 per client address per minute.

## Local observations

On 2026-12-18, the Linux x64 package used Bun 1.4.5 and native Norn [1cd038d2](https://github.com/Norn-cloud/norn-oss/commit/1cd038d2d4e0c44a830e8d79b9339d3313a7efe6). The web sample used the Exact web sources at `bd65cc14719c60eec5823098dd8f2d532248ff55`, a cached reader of unconfirmed revision and a separate copy of the enumerated static assets. This qualifies the local sample only. The standard pinned build, hosted sign-in and native mobile clients remain unqualified.

| Evidence | Observed result |
| --- | --- |
| Structural admission | The native checker admitted both typed domains and the UI pack. Typed page admission checked action arguments, targets, grants, queue size and return destinations. |
| Runtime enforcement | Self-review, a different executor, invalid credit, changed evidence, an older statement version, stale session and unauthorized reads failed. Two competing decisions produced one winner. A review from another till and a count for a different shift were refused. |
| Sampled native journey | Losing the request left zero received. Losing the response after commit and retrieving the receipt after restart preserved the original receipt and record version. Two separate credits for $12,345.67 and $7,654.33 also left $28,200 outstanding on a $48,200 order. |
| Sampled signed web journey | Practice and empty workspaces used separate cells. Import held an unknown order. A corrected upload succeeded and a duplicate statement was unchanged. Decline left the balance unchanged. Approval followed by allocation left $20,000 received and $28,200 outstanding. The control order added $1,200 to the outstanding total. |
| Sampled navigation and recovery | The only discrepancy among 201 orders appeared in the queue. Keyboard navigation, a 375-pixel viewport, returning to the selected row, a stale open tab after publication and restart recovery were exercised. Cash count recovered the same closing receipt after restart without another commit. |

There is no exhaustive or formal proof of this journey. No first-time operators have participated. Unaided completion, elapsed times, errors, help and manual identifier transfers are unknown. For a usability session, give a new pair of participants the synthetic files and the goal of investigating the reported payment. Withhold the walkthrough. Record starts, unaided completions, time to the case, active time to the result excluding waits for the other person, errors, requests for help and identifiers copied. Report each measure with its denominator and the release revision. A successful browser exercise alone cannot establish unaided completion.
