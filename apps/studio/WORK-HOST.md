# Work host and qualification

A managed company workspace has one ontology. Its objects have stable native identifiers and own fields, lifecycle actions, refusal rules and history. Studio compiles each object once, including objects without an app. Each app references one of these objects and supplies its page layout, saved views, data mappings, vocabulary, tests and navigation after an action. A shared page can show a subset of its parent app’s blocks to a narrower audience.

Company duties are assigned directly or through groups. A binding connects an object’s permission, such as approving a request, to a company duty. The same duty can be bound on multiple objects. Matching display labels have no effect on access. The gateway derives allowed operations from the objects and the person’s current duties. The native cell checks the actor and business rules on every write. A saved view can be cleared, so use the native access policy to protect data.

The managed `/work/api/me` response includes a `workCatalog` with each visible object once and the app projections that reference it. Private scenarios, test inputs, examples and the assignment directory stay in Studio. Work joins a projection to its object for rendering. My work shows a record’s pending actions once, even when two apps share its object. Each import still uses the saved view and mapping of the selected apps.

The loopback host runs one durable native Norn cell per configured workspace. Each cell is bound to the identity provider, organization, environment and practice setting. The sample launcher offers three fictional people. Alex builds apps in a fresh workspace. Sam and Kim have fixed duties in separate finance samples. Anyone who can reach the sample can choose any of them. Keep sample and hosted data separate.

## Account contract

A hosted package is mounted at `/work/` on the existing HTTPS account origin. The account service owns sign-in, membership, workspace selection and sign-out. The browser uses its existing session cookie. The Work host has no password form, email delivery or account database.

- The gateway reads `/api/me` with the cookie before and after each native call. It checks the current user, active organization, organization role and environment. The installed grants for that user ID and workspace supply domain roles. An owner with no assignment sees no apps and cannot read or change records.
- Profile checks and writes also read `/api/auth/get-session` to bind the authentication method and session revision. For concurrent record reads, the host reuses that binding for up to 30 seconds only for the same cookie, profile scope and caller pin. A queue load checks the full profile at both ends. No cookie, session token or client-supplied actor header reaches the cell. The host signs a short-lived token scoped to the current assignment.
- `/work/api/me` projects the profile and available pages. `/work/api/host/*` forwards the supported native operations. The browser uses the root account routes `/api/workspaces`, `/api/workspaces/{id}/activate` and `/api/auth/sign-out` directly.
- A session change can interrupt a response after a commit. Reload the authoritative record before retrying. Check the existing account service’s request limits when importing multiple rows. Each row has its own preflight and commit.

## Studio release boundary

In a managed workspace the host exposes the Studio editor through `/work/api/studio`. A read projects one form for the active author. A write accepts the current draft stamp, one available command, its ordered form values and a digest when publishing or saving a decision test. The host checks the session and reconstructs the form. It validates choices, the resulting model and grants. An app address, a person selected for testing or a browser-supplied duty never grants access to the live cell.

Effect Schema defines the structures for company objects, duties, projections, assignments, persisted releases, portable designs and editor commands. TypeScript types come from those schemas. Work uses the same schemas to decode its catalog and pages. It checks each outgoing command against the admitted action’s targets and input types. The host rejects unexpected properties and malformed values, checks references and permissions, then submits typed definitions to the native checker. The browser sends the editable form values. It cannot replace a company model by embedding one in a page.

Drafts and release metadata live in `studio.sqlite` alongside the native cell. Each release includes the blueprint, admitted pages, author, definition receipt and native version. The host generates typed source, invokes the native compiler and checker, asks the cell for a definition plan and displays the impact. Publication repeats those steps, checks the review digest and applies to the expected version. After an interrupted apply, startup compares the pending release with the installed receipt and version before serving it. Work clients reload on a changed release.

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

## Reproduce the journey

From `apps/studio` run `bun run check:types` for strict TypeScript and `bun run check:schema` for structure and malformed inputs. With the native `norn` on PATH, run `bun run verify:ontology` for old releases, independent review across apps, duty changes, projections of the finance templates, removal and restart. These checks use disposable local data and simulated identities.

From a package, run `bun work.js verify` and follow the walkthrough in the package README in separate regular and private windows. Use a fresh data directory. From a Studio source checkout, follow the build instructions in [the Studio guide](https://github.com/Norn-cloud/norn-oss/tree/main/apps/studio) and run `bun scripts/verify-operations.ts` with a current native `norn` on PATH. The script starts fresh signed cells, exercises the sample and a simulated account service through the same gateway, interrupts requests and responses and removes its temporary state. It exits unsuccessfully on an unexpected outcome.

Record the client and executable hashes from `release.json`. Its pages include hashes of the checked domain and initial page and the receipt for the build’s admission. A new admission generates its own receipt. Run `bun work.js inspect DATA` for the currently installed pages, revision and hash. Publication and rollback produce new entries in `bun work.js history DATA`. Access grants and business history remain in the workspace.

## Supported operations

| Need | Local web host |
| --- | --- |
| Identity and workspace | Sign in, list memberships, activate a workspace and sign out. A change rotates the session pin. |
| Installed definitions | Fixed installations load typed sources with `norn serve --source`. Managed workspaces use the native plan and apply endpoints through the host. Their app changes take effect on refresh. |
| Work queue and history | Read authorized `/v1/objects` pages and project the state and related observations. Read up to 50 pages of 200 per object type. Withheld records, uncertain totals and inconsistent pages cannot produce a complete balance or an actionable offer. |
| Proposed changes | Use the installed v2 action’s preflight and commit endpoints. Bank evidence, matching, requesting review, deciding and applying are separate typed transitions. A decision alone never allocates money. |
| Independent review | The native review endpoint rejects a pinned mount. Work uses a typed proposal, a different reviewer and the original requester. Applying the decision updates the receivable, credit and proposal in one action. |
| Protected values | The supervisor explicitly requests each marked value through the audited object reveal endpoint. The cashier receives no opening amount. |
| Recovery | Refresh the authoritative record. The original actor can resubmit the same completed allocation or most recent closed shift with its original operation key to retrieve the receipt. |
| Optional surfaces | Requests to `/v1/inbox`, `/v1/decisions`, `/v1/runs`, `/v1/history` and `/v1/subscribe` through the gateway return 404. Changes refresh the initiating screen. Other users choose **Refresh**. |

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
