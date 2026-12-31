# Work host and qualification

A managed company workspace has one ontology. Its objects have stable native identifiers and own fields, lifecycle actions, refusal rules and history. Studio compiles each object once, including objects without an app. Each app references one of these objects and supplies its page layout, saved views, data mappings, vocabulary, tests and navigation after an action. A shared page can show a subset of its parent app’s blocks to a narrower audience.

Company duties are assigned directly or through groups. A binding connects an object’s permission, such as approving a request, to a company duty. The same duty can be bound on multiple objects. Matching display labels have no effect on access. The gateway derives allowed operations from the objects and the person’s current duties. The native cell checks the actor and business rules on every write. A saved view can be cleared, so use the native access policy to protect data.

The managed `/work/api/me` response includes a `workCatalog` with each visible object once and the app projections that reference it. Private scenarios, test inputs, examples and the assignment directory stay in Studio. Work joins a projection to its object for rendering. My work shows a record’s pending actions once, even when two apps share its object. Each import still uses the saved view and mapping of the selected apps.

The loopback host runs one durable native Norn cell per configured workspace. Each cell is bound to the identity provider, organization, environment and practice setting. The sample launcher offers three fictional people. Alex builds apps in a fresh workspace. Sam and Kim have fixed duties in separate finance samples. Anyone who can reach the sample can choose any of them. Keep sample and hosted data separate.

## Rooms and the Action Inbox

To enable collaboration, add a `rooms` directory to a managed workspace and publish its next Studio release. This example uses three existing workspace members.

```json
{
  "rooms": {
    "lead": { "spaces": ["team"], "steward": true, "desks": ["support"], "publishers": ["news"] },
    "reader": { "spaces": ["team"], "memberships": ["general"], "requests": ["support"], "audience": ["news"] },
    "writer": { "spaces": ["team"], "memberships": ["general"], "writers": ["general"], "requests": ["support"], "audience": ["news"], "voters": ["news"] }
  }
}
```

Each list holds up to 64 distinct identifiers. Space grants disclose space labels. Room grants apply to individual room IDs within the workspace. Writers must be members and voters must be in the audience. Desk staff handle the whole queue. Each requester sees only their own threads. Only publishers can post and reply to broadcasts. Changing a person's grants invalidates their existing revision pin.

A steward can create spaces and rooms through the signed Work gateway. Use the same organization, environment, session and revision pins as other Work actions. Submit `rooms.create_space` with `ids.space`, a matching `input.id` and `input.title`. Then submit `rooms.create_room` with `ids.space`, `ids.room`, a matching `input.id`, `input.title` and `input.mode` of `room`, `helpdesk` or `broadcast`. Use a fresh idempotency key for each command and reuse it for a retry. The steward can read the space directory. Room content still requires a room grant.

The Action Inbox combines threads with assigned app groups. A reader can pin a thread or change personal attention. Staff changes apply to the shared desk queue. Settling a desk thread takes precedence over personal attention. Snoozed items return to Inbox on the first read after their deadline. Workspaces without the collaboration model keep My work.

## Signed views and report review

The primary signed host supplies the installed catalog and scoped views through `/api/host/v1/definitions` and `/api/host/v1/views/{viewId}`. These reads work independently of the optional Work service. The [report reconciliation pack](packs/report-reconciliation/README.md) runs in that same catalog. Installing the pack does not create memberships or grant access.

The shell requests a session projection from `/api/me`. Only the report view opts into its two named duties with `x-norn-session-duties`. The account service intersects them with the current member's grants. Missing duty information leaves the view read-only. Actions require a matching definition, a current session, native preflight, a signed commit and a scoped read of the result. A new workspace or changed membership invalidates the selection. Duplicate requests can recover the original receipt.

Direct links under `/views/{qualifiedName}` and `/views/{qualifiedName}/rows/{rowKey}` require a corresponding page route in the signed host. Row keys cover the workspace, view and row contents. Only the returned window is searchable. The review queue withholds all visible revisions of a case if one has unreadable evidence.

## Installed view pages

Use a [typed page](../../docs/authoring/agent-handbook.md#installed-report-pages) to display an existing `Norn.view` in the signed-in workspace. The host checks a literal `Norn.page` declaration, one named object and direct view imports from the same source file. It checks each widget against the installed object, selected columns and access policy. A pack cannot supply its own renderer or a role list.

| Control | Options on the selected view |
| --- | --- |
| `UI.metrics` | `columns` holds one to twelve distinct numeric columns. |
| `UI.chart` | `label` and numeric `value`. Optional `kind` is `bar`, `line` or `waterfall`. |
| `UI.calendar`, `UI.timeline`, `UI.roster` | `title` and a date or instant `start`. Optional `end` has the same type as `start`. Optional `group` selects the grouping column. |
| `UI.gallery` | `title` and text `image`. Optional `subtitle` selects another column. |

Each helper takes the exported view first and a literal options object second. Use selected column names. A hidden or technical column cannot be a visible widget field. The reader accepts local projections and refuses joins it cannot authorize. Display labels and image references carry no extra read rights.

### Select the pack

- For a report-only pack, declare `format: "norn-studio-views/1"` and one to 24 pages in `studio.json`. Each entry gives `id`, `source` (the qualified object), `file` (the `src/*.ts` or `src/*.norn.ts` stem) and `screen` (the `exact/*.screen.ts` stem). Use distinct page IDs across Work and reports.
- For an existing Work pack, declare `module` in `studio.json` with the exported object `source`, typed `file` stem, optional `screen` stem and the `imports` and `setup` action names. They must match the installed adapter. To place widgets on its Work page, keep the queue and interactions and add the widgets between them. To add a separate report, use a `reports` array with the same page entries as above, pointing at the existing module. Keep one definition of each object.
- Install at `packs/<id>` with `norn add`. A source pack with screen files needs a pack-level `norn.json` naming the pack and declaring `sources: ["src"]`. The project can select the default source-v2 lock or explicitly list `packs/<id>/src`. A base pack contributes no report page. Run `norn check` from the project root. Opening a report requires the definitions to be installed in the selected workspace.

### Session and release behavior

A managed publication checks the report layout against the same definitions used for its native plan. Recovery checks the installed version, receipt and pages before serving that release. A trial never borrows the live company's reports. A role change removes unauthorized widgets and prevents a stale selection from loading the previous result.

The Work service returns `operationPages` for command pages and optional `viewPages` for separate reports on `/work/api/me`. A report has a definition digest and a nonempty `widgets` list. There are no command bindings. With no permitted widgets the page is absent. If the sample service cannot match its catalog, `viewPagesUnavailable: true` keeps that failure distinct from an empty report. Read visible widgets through the same signed `GET /work/api/host/v1/views/{viewId}` with the workspace query and current session and revision pins. The cell authorizes the read again. An unavailable or denied result cannot be displayed as zero.

## Hosted workspace setup

The shared shell uses the existing account service. Mount Work on the same origin. App packs contain typed Norn definitions under `src/`, editor projections in `studio.json`, native scenarios and optional typed `Norn.page` declarations under `exact/`. The renderer owns the shared controls. A pack cannot include a shell launcher or its own renderer contract.

The root `norn-packs.json` exposes `app-leave`, `app-cash-count` and `app-receivables` as editable source packs. A maintainer can install a pinned revision with `norn add`. On clients that require explicit source directories, list the corresponding `packs/<id>/src` entries in the project as in `apps/studio/norn.json`. Run `norn check --source .` against the complete project. The host checks the original project and the private copy it will read. A source-v2 lock with an app at its default location supplies a choice in the catalog. Older unmarked locks still need explicit sources. The package records the selected source roots and content hashes. Local checkout paths and credentials stay outside the package. Only a reviewed Studio publication changes business access.

An operator can put an editable Norn project in the private data directory at `project/norn.json`, alongside `workspaces.json`. The signed-in host checks the whole project on startup and takes a private snapshot of the selected app packs. The shared renderer stays in the host. An absent project uses the packaged catalog. An invalid project stops startup. All companies served by this host see the same starter choices, while each company owns its own published objects, duties and records. Keep sources for published finance apps available for recovery. Restart the host after updating the project. Changing the catalog requires no shell build and grants no business access.

### Preview data

A v2 preview order mirrors its source row ID. A v3 preview drawer uses the drawer ID as its catalog key. Recreate disposable previews with matching sample writers. Existing orders or drawer records need an explicit migration preserving original identities. The preview drawer has a synthetic balance. Use the installed cash count app for an authorized shift.

### Service operators

Build an operator-only API package from the Studio source. It contains the typed app packs, the pinned native Norn binary and a `work.js` service launcher. The package omits the web shell and CSV examples. It requires no Exact SDK or frontend build.

```sh
bun scripts/pack-operations.ts --service https://studio.example.org dist/work-service
bun dist/work-service/work.js verify
bun dist/work-service/work.js serve DATA
```

The service package is separate from the offline sample release. Its HTTPS account origin is fixed in the release manifest. `verify` checks the package hashes, typed pack projections, page digests and pinned Norn binary before the host starts. In a service release, `serve` runs only the API. Demo commands are unavailable.

Use a private directory with mode `0700` for `DATA`. Supply a `workspaces.json` there with the actual user, company and environment IDs from the existing account service. The directory sets initial Studio access. Publishers review and apply changes. Managers assign duties. Both must be authors and at least one publisher must be a manager.

```json
{
  "workspaces": [
    {
      "id":"company","name":"Company","environmentId":"live","practice":false,
      "studio":{
        "members":["alex","sam","kim"],
        "authors":["alex"],
        "managers":["alex"],
        "publishers":["alex"]
      }
    }
  ],
  "users": [
    {"id":"alex","name":"Alex"},
    {"id":"sam","name":"Sam"},
    {"id":"kim","name":"Kim"}
  ]
}
```

Keep existing account routes at `/api/*`. Forward `/work/api/*` to the loopback host at `127.0.0.1:8791` with the public host, path, query, cookies, origin and browser fetch metadata intact. Serve the existing shared shell for `/exact/studio/Apps`, `/exact/my-work`, `/exact/operations/Work`, `/exact/apps/:page` and `/exact/apps/:page/records/:id`, including direct reloads.

Keep the account service origin, workspace ID, environment and practice flag stable for the lifetime of a cell. Directory changes require a service restart. Authors publish app and duty changes in Studio. The service refuses hosted directories that configure business roles or fixed applications. A legacy fixed cell needs a reviewed migration before it can use managed releases. Preserve the old directory and data until that migration is complete.

## Till assignment and business dates

A supervisor chooses a named cashier in Work. The gateway derives the exact principal from the same subject and kind it sends to the native host. It checks the current company, environment, cashier duty and active membership, excludes the supervisor and repeats the checks before forwarding both preflight and commit. If membership cannot be checked, till setup is unavailable. The native `treasury.register_account` action requires a nonempty cashier ID. Directory membership is a gateway guarantee.

The account service pins the Work issuer’s public verifier per company and environment. The gateway sends `x-norn-session-candidates` only from the service to the existing `/api/me` endpoint with a session projection. This RS256 request uses the Work key, issuer `<origin>/work`, audience `<origin>/api/me`, a maximum lifetime of 15 seconds, the actor, organization, environment, session revision and at most 99 candidate subjects from the approved directory. The account response supplies one `activeCandidates` boolean per candidate in request order. No directory listing or role assignment is required from the account endpoint.

The host projects the date, action time zone and observation time from its clock. Work suggests seven calendar days for a new allocation request. The signed action uses the cell’s own business date and accepts a decision through the expiry day. A changed proposal requires a fresh review. Refreshing never extends an existing approval. The displayed date is advisory because a persisted cell may have advanced further than the host clock.

## Account contract

The service mounts at `/work/api/` on the existing HTTPS account origin. The account service owns sign-in, membership, workspace selection and sign-out. The browser uses its existing session cookie. The Work host has no password form, email delivery or account database.

- The gateway reads `/api/me` with the cookie before and after each native call. It checks the current user, active organization, organization role and environment. The installed grants for that user ID and workspace supply domain roles. An owner with no assignment sees no apps and cannot read or change records.
- Native reads with an identical cookie and caller pin queued together may share a profile lookup. Once that lookup starts, later requests get a fresh lookup. Writes and unpinned reads always check separately.
- The host requests `x-norn-session-projection: 1` on `/api/me`. A supporting account service returns `sessionBinding` with `authMethod` and an opaque `revision` of 64 lowercase hexadecimal characters derived from the verified session and membership. Change it on session replacement or revision, company switch, membership replacement, role change, effective domain grant change and environment change. Keep grant lists out of the profile. Reject revoked memberships. Work and Studio validate the binding on each check. Scoped Studio reads discard results if the revision changes or disappears before confirmation.
- Account services that omit `sessionBinding` must provide `/api/auth/get-session`. Profile checks and writes read it to match the authentication method, user, selected company and session revision. Concurrent record reads may reuse that result for up to 30 seconds only while the cookie, current profile scope and caller pin match. A queue load checks the full profile at both ends.
- The cell receives a short-lived token scoped to the current assignment. The gateway strips cookies, session tokens and browser actor headers before forwarding a request to the cell.
- `/work/api/me` projects the profile and available pages. `/work/api/host/*` forwards the supported native operations. The browser uses the root account routes `/api/workspaces`, `/api/workspaces/{id}/activate` and `/api/auth/sign-out` directly.
- A session change can interrupt a response after a commit. Reload the authoritative record before retrying. Check the existing account service’s request limits when importing multiple rows. Each row has its own preflight and commit.

## Studio release boundary

In a managed workspace the host exposes the Studio editor through `/work/api/studio`. A read projects one form for the active author. A write accepts the current draft stamp, one available command, its ordered form values and a digest when publishing or saving a decision test. The host checks the session and reconstructs the form. It validates choices, the resulting model and grants. An app address, a person selected for testing or a browser-supplied duty never grants access to the live cell.

Effect Schema defines the structures for company objects, duties, projections, assignments, persisted releases, portable designs and editor commands. TypeScript types come from those schemas. Work uses the same schemas to decode its catalog and pages. It checks each outgoing command against the admitted action’s targets and input types. The host rejects unexpected properties and malformed values, checks references and permissions, then submits typed definitions to the native checker. The browser sends the editable form values. It cannot replace a company model by embedding one in a page.

Drafts and release metadata live in `studio.sqlite` alongside the native cell. Each release includes the blueprint, admitted pages, author, definition receipt and native version. The host generates typed source, invokes the native compiler and checker, asks the cell for a definition plan and displays the impact. Publication repeats those steps, checks the review digest and applies to the expected version. After an interrupted apply, startup compares the pending release with the installed receipt and version before serving it. Work clients reload on a changed release.

New cells start with the native foundation. Reopening an existing cell retains its installed model. A cell created without the required foundation interfaces can still serve its existing release, but planning a release that depends on a missing interface fails. Preserve the active definitions, receipt and data. This runtime has no supported in-place base upgrade through tenant publication. An operator must arrange a supported upgrade before publishing those definitions.

Opening an older app-based release checks its original digest before converting it in memory. The conversion retains its native object identifiers, grants, group membership, record labels and action destinations. Earlier releases keep their original bytes. The next draft save uses the company schema. A restore retains current assignments and objects created later. A draft update stops for review if combining edits would reintroduce a revoked grant or give a new assignee a separately changed policy.

For finance templates the host inspects the typed action and input before appending refusal declarations and amount guards. The existing refusal checks and writes remain intact. Amounts use exact minor units for receivables and decimal expressions for opening a shift. Each native example runs in isolation. If another rule blocks the prerequisites, Studio reports that it could not establish the proposed example.

The host creates temporary cells for app tests and test imports. A test session expires after 30 minutes. Saved test inputs and scenarios persist with the private draft and its releases. Only use invented examples. A mapping preview does not exercise permissions. A test import runs native actions with draft duties. Test examples exercise generated values and can miss untested cases. A named scenario records intended outcomes for specific people and inputs.

### Decision tests

The editor derives each participant’s duties from the stamped draft and checks the admitted page binding. A missing duty stops the step before a native call. Each permitted step runs in a temporary cell. The returned receipt identifies a test action only. An earlier refusal cannot be attributed to the selected action.

Saving a test repeats the decision and checks a digest over the draft stamp, app, inputs, actors and expected outcome. Rerunning compares each result with the original expectation. A different refusal or an earlier stop counts as a change. Opening a saved test in the decision table requires matching steps, people and input fields. Studio keeps saved cases out of assigned app and export projections.

A shared page has an address and an optional duty filter. Only editors with assignment permission can add or remove a page or change that audience. Other authors may edit how an existing page looks.

Results are advisory. The host tracks them in memory per author and draft. A new result invalidates a previous release review. A draft edit, successful publication or restart clears these observations. Saving tests requires no build or external service.

### Record sources

An authorized person can import a reviewed set of records from another installed app in the same workspace. The host checks both assignments. The client reads authorized records, applies the saved source view and target mappings, preflights proposed creates and binds the preview to the session, input versions and result. A changed preview requires a new review. An interrupted or refused commit pauses later writes. Reopen the destination and check the same source before continuing.

An inbox handoff requires a named source view, read access at the source and create permission at the destination. It compares visible source references against the destination on each inbox load. It keeps no background credentials, job or separate queue. The inbox review includes only missing references. The manual path can compare existing records. Each preview is bound to its mode. Switching between paths requires a new review. A source view can select rows that the destination later holds during native checks.

A guarded create names its destination app in `x-norn-import-app` and supplies `x-norn-source-version`. The host checks both against the signed-in person’s catalog, derives the source object through the saved feed and validates the input against the destination object. It reads the original version as the actor immediately before the create. It excludes other writes through the same host and cell during that check and create. Direct writes to the cell or a second gateway do not take part in this exclusion. The native commit is per destination record. This check provides neither a cross-record transaction nor proof that a stored value came from that source. An actor with the create duty can also create a record manually.

## Start with synthetic data

Unpack the archive and run these commands from its directory. Keep the package intact. Copy examples and pages outside it before editing. Choose a new private data directory outside the package. Port 8791 must be free.

```sh
bun work.js verify
bun work.js demo "$HOME/.local/share/norn/work-demo"
```

The first command checks the files against the manifest, re-admits the installed pages and uses the bundled executable to compile a sample app and run its approval workflow in temporary storage. Verify the archive checksum separately against a trusted copy before running the launcher.

Open [Norn Work](http://127.0.0.1:8791/) in a browser. Use the exact address printed by the launcher. Anyone with local access can choose any sample person. Use synthetic data only.

### Try collaboration

Choose **Sam → Team workspace → Operations Room**. Vote on the shift time, edit the pinned plan and select **Compare**. Choose **Inspect** to review the evening shift, then merge it or discard the fork. The initial fork belongs to Sam and expires after 15 minutes. A new fork starts from the current plan.

Type `Request evidence @Dispatch` under **Intent-1**, choose the matching record and review the action. The shift log uses a synthetic source image and a saved OCR reading. Select **Evidence** to see where the value came from.

Open **Staff Helpdesk**. Sam sees the badge request. Use the workspace menu to change sample person. Alex sees the locker request and Kim sees both. Return to **Operations Room** to see the shared vote, confirmation and pinned note. Start with a fresh data directory to repeat the original scenario.

### Reopen an older local sample

Stop the old sample first. If the launcher reports a source change, use the new package to copy the sample into a new directory.

```sh
bun work.js copy-demo "$HOME/.local/share/norn/work-demo" "$HOME/.local/share/norn/work-next"
bun work.js demo "$HOME/.local/share/norn/work-next"
```

This command requires the original sample configuration and matching compiled definitions for each installed sample workspace. It locks the sample databases for the copy, compares the database bytes and leaves the original directory in place. The copy gets a fresh local signing key when it starts. A changed domain requires a migration. Hosted workspaces use the normal release process.

## Try the installed finance apps

In a regular window choose **Sam**. In a private window choose **Kim**. Choose **Try sample data** in both windows. The separate **Start with an empty sample** choice starts empty and has its own durable cell.

1. As Sam, open **Receivables**. Choose **Try sample data** and review the two orders and buyer report. Import the ready rows, then choose **Open queue**. The reported deposit leaves the full $48,200 outstanding on Beacon Foods.
2. Open the case and request evidence. Check the change and confirm it. Reloading the page preserves the request.
3. As Kim, use **Import records** and **Try sample data** to review and record the statement credit. Open the case, confirm the evidence request and match the credit. Evidence and matching leave the balance unchanged.
4. As Sam, refresh the case. Check the proposed received and outstanding amounts, then request approval.
5. As Kim, refresh, approve or decline and enter the reason. A decline leaves the balance unchanged and returns the case to Sam. An approval authorizes Sam to apply this exact credit once.
6. As Sam, refresh, check and confirm the allocation. Reopen **All records**. The order is part paid, with $20,000 received and $28,200 outstanding. The other $1,200 order remains open, so the workspace shows $29,400 outstanding. The reported discrepancy leaves **Needs attention**. Select **Received** for the contributing order or **Outstanding** for both open balances. Open a row and use Back to return to the same selection.
7. For an interrupted response, refresh the record before retrying. Check the history. If applied, **Retrieve receipt** requests the original result using the same operation identity. If the receipt is unavailable, keep the case for review. Avoid creating a new proposal to recover an existing payment.

For **Cash count**, Kim sets up the till, assigns Sam, opens the shift and enters a starting float. Sam submits a counted amount without seeing the expected balance. Kim opens the protected amounts for review, records the comparison and closes the shift. A variance records a difference and does not post an adjustment. A reveal is scoped to the signed-in person and record version and expires after two minutes. Before starting the next shift, the supervisor who closed the till can use **Retrieve closing receipt** to recover the original result.

Stop with Ctrl+C. Run the same command with the same data directory to resume. Select the sample person and workspace again after a restart. Open **Account and settings** to switch workspaces or choose another person.

## Import files into the empty sample

Choose **Start with an empty sample** in both windows. Choose **CSV file** to upload one file at a time or **Paste CSV** to enter rows with headers. Review each row, then record the ready rows. **Needs review** filters the preview. The import still records every ready row. For the reference journey, Sam imports `examples/orders.csv`, then `examples/buyer-report.csv`. Kim imports `examples/statement.csv` later. To exercise a hold, use `examples/report-to-correct.csv` before the buyer report. Correct the missing order reference to ORD-1045 in the file and preview it again.

Use the header in `examples/template.csv`. Files are UTF-8, at most 256 KiB and 250 data rows. Use one line per record, comma separators, doubled quotes within quoted fields and no thousands separators in amounts. Leave unused columns blank.

| Record | Required fields in addition to record, order, currency and amount | Who |
| --- | --- | --- |
| order | customer, account | Collector |
| report | reference | Collector |
| credit or debit | customer, account, reference, source, version, booked, observed | Reviewer |

Use positive USD with at most two fraction digits. The runtime receives integer cents. The buyer report amount is the total claimed paid to date on the order. The order reference links the statement to the receivable. The buyer’s reference and the bank’s entry reference may differ. Use the original bank reference, a stable statement source, a positive integer version, an ISO booking date and an observation timestamp such as `2026-01-06T09:00:00Z`. The source and reference identify a statement entry independently of the filename. A newer version corrects an unallocated entry and requires fresh matching and approval. The previous observation remains in history. Import `examples/statement-v2.csv` while the first credit is approved and awaiting allocation to exercise this check. An allocated entry cannot be replaced. A debit cannot fund an allocation.

## Review a local sample page

Start from a copy of `packs/app-receivables/exact/receivables.screen.ts` or `packs/app-cash-count/exact/cash-count.screen.ts` outside the package. Edit the title, accent, queue size or an action's allowed return destination. For example, change the destination of `request_evidence` from `record` to `queue`. The page parser reads literal declarations without executing the supplied TypeScript.

```sh
bun work.js inspect DATA
bun work.js preview DATA receivables PAGE_FILE
bun work.js publish DATA receivables PAGE_FILE DIGEST EXPECTED_REVISION CURRENT_HASH
bun work.js history DATA
bun work.js preview-rollback DATA TARGET_REVISION
bun work.js rollback DATA TARGET_REVISION DIGEST EXPECTED_REVISION CURRENT_HASH
```

The preview shows the impact and returns `digest`, `expectedRevision` and `currentHash`. Pass those exact values only after reviewing the diff. Preview is private. Publication rechecks the digest, current revision and dependencies. A stale browser must reload. Rollback re-admits the old sources as a new revision. Business records and access grants stay in place. These changes take effect without rebuilding the client or adding application CI.

## Reproduce the journey

From `apps/studio` run `bun run check:types` for strict TypeScript and `bun run check:schema` for structure and malformed inputs. With the native `norn` on PATH, run `bun run verify:ontology` for old releases, independent review across apps, duty changes, projections of the finance templates, removal and restart. These checks use disposable local data and simulated identities.

From a sample package, run `bun work.js verify` and follow the finance walkthrough above in separate regular and private windows. Use a fresh data directory. From a Studio source checkout, follow the build instructions in [the Studio guide](https://github.com/Norn-cloud/norn-oss/tree/main/apps/studio) and run `bun scripts/verify-operations.ts` with a current native `norn` on PATH. The script starts fresh signed cells, exercises the sample and a simulated account service through the same gateway, interrupts requests and responses and removes its temporary state. It exits unsuccessfully on an unexpected outcome.

Record the client and executable hashes from `release.json`. Its pages include hashes of the checked domain and initial page and the receipt for the build’s admission. A new admission generates its own receipt. Run `bun work.js inspect DATA` for the currently installed pages, revision and hash. Publication and rollback produce new entries in `bun work.js history DATA`. Access grants and business history remain in the workspace.

## Supported operations

| Need | Local web host |
| --- | --- |
| Identity and workspace | Sign in, list memberships, activate a workspace and sign out. A change rotates the session pin. |
| Installed definitions | Local samples can load typed sources with `norn serve --source`. Hosted workspaces use the native plan and apply endpoints through the host. Their app changes take effect on refresh. |
| Work queue and history | Read authorized `/v1/objects` pages and project the state and related observations. Read up to 50 pages of 200 per object type. A list is complete once its last page has been read, also when its total is a lower bound. A list with withheld records or fields or held-back records, a list whose last page was not reached and inconsistent pages cannot produce a complete balance or an actionable offer. |
| Proposed changes | Use the installed v2 action’s preflight and commit endpoints. Bank evidence, matching, requesting review, deciding and applying are separate typed transitions. A decision alone never allocates money. |
| Independent review | The native review endpoint rejects a pinned mount. Work uses a typed proposal, a different reviewer and the original requester. Applying the decision updates the receivable, credit and proposal in one action. |
| Protected values | A supervisor requests each marked value through the audited disclosure endpoint. Work requires the paired host to advertise a positive integer `expectedVersion` in the request body. It sends that version and a matching strong `If-Match` header. A stale selection or refusal clears the values and requires a fresh selection. Older hosts leave disclosure unavailable. The cashier receives no opening amount. |
| Recovery | Refresh the authoritative record. The original actor can resubmit the same completed allocation or most recent closed shift with its original operation key to retrieve the receipt. |
| Optional surfaces | Requests to `/v1/inbox`, `/v1/decisions`, `/v1/runs` and `/v1/history` through the gateway return 404. |
| Live updates | Open a WebSocket at `/api/host/v1/subscribe` with `orgId`, `environmentId`, `session` and `revision` in the query. Each subscription may name only a read the gateway already allows. The gateway confirms the session at most one second before it forwards an update, and closes the socket with 4401 when the session, roles or revision change. |

Writes require matching session and revision pins. The host checks membership, role, environment and revision before forwarding requests and again before returning the response. The definition endpoints accept up to 1 MiB including the request envelope. Definition calls time out after 20 seconds. Work actions use a 10-second timeout. The existing account service governs sign-in methods, session lifetime and rate limits.

## Local observations

On 2026-12-18, the Linux x64 package used Bun 1.4.5 and native Norn [1cd038d2](https://github.com/Norn-cloud/norn-oss/commit/1cd038d2d4e0c44a830e8d79b9339d3313a7efe6). The web sample used the Exact web sources at `bd65cc14719c60eec5823098dd8f2d532248ff55`, a cached reader of unconfirmed revision and a separate copy of the enumerated static assets. This qualifies the local sample only. The standard pinned build, hosted sign-in and native mobile clients remain unqualified.

| Evidence | Observed result |
| --- | --- |
| Structural admission | The native checker admitted both typed domains and the UI pack. Typed page admission checked action arguments, targets, grants, queue size and return destinations. |
| Runtime enforcement | Self-review, a different executor, invalid credit, changed evidence, an older statement version, stale session and unauthorized reads failed. Two competing decisions produced one winner. A review from another till and a count for a different shift were refused. |
| Sampled account integration | A simulated service and a real native cell exercised the sign-in handoff, user ID matching, an owner without duties, mismatched sessions, environment changes, revoked membership and isolation from the sample. No production session was used to write a record. |
| Sampled native journey | Losing the request left zero received. Losing the response after commit and retrieving the receipt after restart preserved the original receipt and record version. Two separate credits for $12,345.67 and $7,654.33 also left $28,200 outstanding on a $48,200 order. |
| Sampled signed web journey | Practice and empty workspaces used separate cells. Import held an unknown order. A corrected upload succeeded and a duplicate statement was unchanged. Decline left the balance unchanged. Approval followed by allocation left $20,000 received and $28,200 outstanding. The control order added $1,200 to the outstanding total. |
| Sampled Studio journey | An author published a record app with two approval routes and the finance templates in an empty workspace. The native cell refused self-approval. Two users completed both routes, corrected a returned request and recovered finance receipts after restart. A required field incompatible with stored records prevented publication. |
| Sampled template authoring | Six native action checks each accepted and refused adjacent amounts. A published opening limit rejected 1000.01 and allowed 1000.00. The cashier submitted 1002.50 without seeing the starting amount. An order over 50000.00 and its dependent report were held while a separate order at the limit was ready. |
| Sampled record import | A saved view returned the two approved requests over ten days. Import created two drafts at revision 1. The source requests stayed approved at revision 3. Repeating the review showed both unchanged. A reviewer could read the drafts without access to the import control. |
| Sampled inbox handoff | Three new source references appeared for an authorized creator. A reviewer without create access saw no task. Changing the first source revision with the review open invalidated the entire preview. A new review at phone width created three drafts and cleared the handoff. |
| Sampled package | From a freshly extracted archive with no native CLI on the system path, an author imported three app designs, saved eight grants and published a release. A declined request was resubmitted and approved. After restart the original allocation and closing receipts were retrieved. The 16 compared tables, including all 28 stored receipts, matched the pre-restart copy. |
| Sampled navigation and recovery | The only discrepancy among 201 orders appeared in the queue. Keyboard navigation, a 375-pixel viewport, returning to the selected row, a stale open tab after publication and restart recovery were exercised. Cash count recovered the same closing receipt after restart without another commit. |

There is no exhaustive or formal proof of this journey. No first-time operators have participated. Unaided completion, elapsed times, errors, help and manual identifier transfers are unknown. For a usability session, give a new pair of participants the synthetic files and the goal of investigating the reported payment. Withhold the walkthrough. Record starts, unaided completions, time to the case, active time to the result excluding waits for the other person, errors, requests for help and identifiers copied. Report each measure with its denominator and the release revision. A successful browser exercise alone cannot establish unaided completion.
