# Norn Work

Build and publish a record app in Studio, resolve a reported deposit and run a blind cash count in Work. The package includes Studio, two domain templates, the UI pack, a matching native Norn executable and CSV examples. It needs Bun 1.4.5 on the matching OS and CPU. The bundled launcher runs on loopback. Keep the data directory private. The local sample uses fictional people and synthetic records. An installation under Studio uses the existing Norn account and workspace.

## Start with synthetic data

Unpack the archive and run these commands from its directory. Keep the package intact. Copy examples and pages outside it before editing. Choose a new private data directory outside the package. Port 8791 must be free.

```sh
bun work.js verify
bun work.js demo "$HOME/.local/share/norn/work-demo"
```

The first command checks the files against the manifest, re-admits the installed pages and uses the bundled executable to compile a sample app and run its approval workflow in temporary storage. Verify the archive checksum separately against a trusted copy before running the launcher.

Open [Norn Work](http://127.0.0.1:8791/) in a browser. Use the exact address printed by the launcher. Anyone with local access can choose any sample person. Use synthetic data only.

### Reopen an older local sample

Stop the old sample first. If the launcher reports a source change, use the new package to copy the sample into a new directory.

```sh
bun work.js copy-demo "$HOME/.local/share/norn/work-demo" "$HOME/.local/share/norn/work-next"
bun work.js demo "$HOME/.local/share/norn/work-next"
```

This command requires the original sample configuration and matching compiled definitions for both fixed workspaces. It locks the sample databases for the copy, compares the database bytes and leaves the original directory in place. The copy gets a fresh local signing key when it starts. A changed domain requires a migration. Hosted workspaces use the normal release process.

## Navigate the workspace

Use the Norn mark at the top left to expand the sidebar. The search button finds views and spaces. The upper shortcuts open apps in this space. The lower shortcuts switch spaces or open settings. On a phone, use the button beside the bottom tabs to see the other apps and spaces.

In **Studio**, select an app, open a tool such as **Model and rules**, then choose a section such as **Rules**. Select a phrase to edit it or change the same value in the form. A draft can be tested before publication. In **Workflow** and **Data**, select a step to edit it, use **Fit** to see the full diagram, or expand the diagram for more room.

In **My work**, select a task to review the record beside the queue. Open its app to see other records. Use **Filter records** for saved views, **Queue overview** for totals and **Import records** to review a file. The available controls depend on the app and your duties. On a phone, open a record and use the app name above its details to return to the list.

**Overview** shows the recorded values and any applicable steps. **Evidence** appears for records with supporting readings. **History** shows recorded events. Opening a record does not confirm an action or reveal protected amounts.

## Decide what the app should show

| Goal | Start in Studio |
| --- | --- |
| Define something the company tracks, even before anyone needs a screen | Choose **Apps → New company object**, give it a stable key and select **Edit company object**. |
| Show the same records in a second app | Choose the existing object under **Apps** and give the new app its own address and space. |
| Give a team another entry point with a starting view and selected page blocks | Open **Shared pages** in the existing app. |
| Start a separate process with its own records and history | Use **Record app** with a new object key, or import a design into a new object. |

For example, both **Time off** in People and **Leave decisions** in Approvals can use one **Leave request** object. Change the Days field, an approval rule or a permission binding once and both apps use the new definition on publication. Each app keeps its own layout, mappings and action destinations. An approval from either app updates the same record and history. A manager can remove both apps without deleting the object or changing anyone’s authority.

## Set up a record app

Open **Apps → Record app**. Choose a name and a space, then label the first required text field. The preview shows what a person will enter and which duties each step uses. **Independent approval** starts with an Editor and a Reviewer. **Records only** starts with an Editor and an Active stage. A directory such as **Suppliers** can use **Supplier** as the first field. Editing a directory entry leaves it out of **My work**. You can add workflow steps later.

The Page preview uses generated records. Select an action in the preview to set where it takes people, or select a block to edit it. Use **Test app** to exercise permissions and rules with a specific person.

## Build a leave request app

1. Choose **Alex** and **New company**. Open **Apps**, select **Record app**, name it **Leave requests**, set the space to **People** and keep **Independent approval**. Select **Create app**. The draft belongs to Alex. Choose a queue title and summary, an icon, a color and a page size. Choose where to land after each action.
2. Open **Model and rules** and add a required **Days** field of type **Whole number**. The first field is **Name**. Choose **Rules** and add a rule on every change. Require **Days** to be at least 1, add a second condition for **Days** at most 30 and choose **and**. Use **Choose between 1 and 30 days** as the refusal message. Choose **Test examples** and inspect the accepted and refused cases, then save.
3. In **Workflow**, open **Approve** and set **Require a different person** to **No** in this private draft. Under **Rules**, add **Exclude creator** on **Approve**. Enter **Ask someone else to approve this leave request**, choose **Test separation**, then save. This narrows the original check on both creator and last editor to the creator alone. Keep the original check if both people must sit out the decision. In **Vocabulary**, supply the company’s terms. Use **EN**, **FR**, **ES** or **AR** to read the same rule. Select a phrase or edit its matching form field. The stored rule uses stable keys.
4. In **People and duties**, assign Sam the Editor duty. Give Sam and Kim the Reviewer duty. Add a Senior reviewer duty with no create or edit rights. Make a group called **People leads**, add Kim and grant it the Senior reviewer duty. The effective access view includes both direct and group grants.
5. On **Approve**, choose **Only when** and require **Days** at most 10. Add **Approve extended leave** from `pending` to `approved`, assign Senior reviewer, require a different person and set **Days** above 10. Choose **Connect stages**, select `pending` and then `draft`, name the new step **Request changes**, assign Reviewer and require a different person. The highlighted route is a preview until you choose **Add step**. Try **Test this path** on each approval route. Under **Scenarios**, generate a sequence, change a person or expected outcome, and run it.
6. In **Page blocks**, add a total of Days in `approved`, a count of records in `pending` and a Days field on the selected record. Under **Saved views**, add a queue filtered to Days above 10. These filters operate within the records a person may read.
7. In **Data**, map the `name` column to Name and change its case to uppercase. Keep `reference` as the stable key. Paste the following invented data into **Test mapping**, preview the rows, then run **Run test import** as Sam. Two rows should be accepted. A malformed number and a zero-day request should be held. Save the input only if it can remain in draft and release history.

```csv
reference,name,days
L-15, sam voyage ,8
L-16,Alex,twelve
L-17,Maya,12
L-18,Carmen,0
```

8. Choose **Test app** and try the draft with each person's assigned duties. Test records stay in a temporary cell. End the test. Open **Definitions** to inspect the typed source, then **Review release**. Check the people gaining or losing access, stored record checks, definition changes and **Check details** before publishing.
9. In a second browser session choose **Sam** and **New company**. Import the same rows into **Leave requests**. Submit the eight-day request. Sam cannot approve it. As Kim, use **My work** to send it back. As Sam, refresh and resubmit. As Kim, approve. Submit and approve the twelve-day request through the other route. The record history shows the handoff and approved days sum to 20.
10. As Alex, add a required text field, then review the change. The existing records have no value for it. Inspect the refusal, remove that field from the draft and refresh Work to confirm the published records are intact.

## Keep optional actions out of the inbox

Use **Connect stages** to connect `approved` to `draft`. Name the action **Reopen for correction** and give it to the Senior reviewer. Choose **No** under **Show this step as a task**. Test the path and save the step. Check that release review describes the action as **on record only**.

After publishing, a Senior reviewer can open an approved request under **All records** and choose **Reopen for correction**. The option alone leaves the approved request out of **My work** and **Needs attention**. A pending request that requires approval still appears for an eligible reviewer. Changing task visibility leaves the action’s permissions and refusal rules intact.

## Keep an approval rule from changing by accident

In **Model and rules → Decision table**, choose **Approve**. The table lists the required duty, stage, route and named rules. Use **Edit** beside a check to open its definition. A refusal highlights its matching check. If a previous action failed, the selected action has no result.

1. Choose Sam for creation, submission and approval. Use an invented name and five days. Select **Test decision**. Sam has the Reviewer duty, but the creator rule refuses the request. Select **Save test case** and give it a name.
2. Repeat with Kim approving. Five days should pass. Fourteen days on the same route should stop at the route condition. Save both results.
3. In **Workflow → Scenarios**, choose **Run saved tests**. Each case starts with a fresh sample. The expected action and exact refusal must match, even if a different check would also block the request.
4. In the private draft, raise the ordinary approval limit to 14. Rerun the three cases. Open the changed result and choose **Open in decision table**. Check the original inputs, then put the limit back at 10 and rerun before publishing.

The draft and release history retain the people, example inputs and expected results you choose to save. Keep up to 12 cases per app. Removing a test affects future releases. Work and portable app files omit those cases. Running the tests is optional. Release review shows how many cases matched, changed, could not run, or remain untested. Any edit or host restart clears the run results. The saved inputs and expectations remain available.

## Branch during an import

1. Open **Leave requests → Data → Test mapping**. Save the four invented rows in the example above. Add a data step after the uppercase transformation and name it **Check extended leave**.
2. Select **Name**, **Reject value** and enter `UNKNOWN`. Choose **Only when**, **Days**, **Above** and `10`. Select **Test with saved rows** before saving the step. One row runs, two skip, and an invalid day count stops at the condition. The zero-day row skips the step but still fails the app’s minimum-days rule when tested against the native actions.
3. Save the step. The two paths join before the next step. Open either path to inspect the condition. In **Test mapping**, change the twelve-day applicant to `Unknown`. Preview the source, mapped fields and each step. The previous uppercase transformation produces `UNKNOWN`, so this row is held.
4. Use **Run test import** to try the valid rows with a person’s draft duties. Check the release, publish and repeat the import in Work. A held row stays out of the write set. Retry with a corrected file and the same references.

Conditions use each value as it stands immediately before the step. Every condition on the step must match. A skipped step leaves that value unchanged. An invalid typed input holds the row. The same transformations run when importing from another record app. These conditions govern intake. Put requirements that must hold for every write in **Rules**.

## Give another team a page over the same records

In **Leave requests**, choose **Apps → Shared pages**. Create **Extended leave review** in **Approvals** for the **Senior reviewer** duty. Choose **Extended leave** as the starting saved view. Choose the title, summary and page blocks for this team, then save and review the release.

In Work, submit a 14-day request as Sam. As Kim, open **Approvals → Extended leave review** and approve it. Refresh Sam’s original request to see the same revision, action and history. **My work** lists a task once regardless of how many pages show the record.

The extra page uses the same company object and actions. Its audience only controls who receives that page. It grants no read or write permission. A starting view is a filter that someone can clear. To restrict an action, change the duty binding or rule on the company object.

## Change who can work with an object

Open **People and duties → Duties**. The object defines what each permission allows. Bind it to a new company duty or choose an existing one. Check the duty ID, people and affected objects. Two duties named Reviewer can have different IDs. If you bind one duty to review both purchases and leave, everyone holding it receives both permissions. Independent review rules still apply. Removing one binding leaves the company duty and its assignments intact.

Open **People and duties → People**. Select a person from the action matrix to inspect the source of their access. Select an action heading to see which rules still apply. In the assignment sentence, choose the person and duty or edit the corresponding fields below. A list of names replaces the single person. Use identity IDs if names repeat.

Use **Assign duties** for several changes. Choose cells to grant and revoke direct duties. Search by name, identity or group. A locked cell shows where a duty comes from. Edit its group under **Groups**. Choose **Review changes** to see gains and losses before changing your draft. **Save duties** updates the draft, then a release makes the change effective. An open Work tab needs to reload its workspace after publication.

## Reuse an app

Choose **Apps → Reuse app → Duplicate app** to copy the page, views and mappings. The two apps use the same company object, records, rules, workflow and duties. Editing a page affects that app alone. Studio leaves saved tests, sample inputs, shared pages and source connections on the original app.

To start an independent object, choose **Export design** and **Save app file**. Read the file before sharing it. Labels, conditions, descriptions and mapping constants may contain private information.

In a destination workspace, choose **Reuse app → Import design**. Choose a UTF-8 Studio file of up to 128 KB or paste the JSON. Choose a new name, address and space. Run **Check design**, then **Import app**. A finance template installs its object once using the original address, `receivables` or `cash-count`. Select that object to add another app.

The design includes field definitions, permissions, rules, workflow, page layout, views, vocabulary and mappings. Studio gives imported record designs fresh object and duty IDs. Records, assigned people, groups, test inputs, saved tests, shared pages and record source connections stay in the original workspace. Assign the new duties or bind existing ones explicitly. Test the draft and review a release before use. A reference such as `T-1` can exist independently on two different objects.

## Import a saved queue into a separate app

Choose the same object for both apps if two teams work on the same record. To start a new process with a separate draft and its own history, duplicate **Leave requests** as **Study leave**, give Sam Editor and give Kim the review duties. Then follow these steps.

1. Open **Study leave → Data → Record source** in Studio. Choose **Leave requests** and select **Extended leave**. Map the source fields Name and Days to the corresponding columns. The record reference supplies the key.
2. To offer new references in the inbox, set **Add new source records to My work** to **Yes**. This option requires a saved source view. Save the source. Open **Data** to see how the file and record inputs share the mapping and transformations. Select a field to inspect its source. Select the record source to edit the connection.
3. Review who can import and who can read the copies. Confirm the release. A saved view filters candidates. Access to the source records and the destination create duty are both required.
4. As Sam, open **My work**. In Study leave choose **Review source records**. Check the source references, versions, transformed values and destination. Confirm the ready rows and choose **Done**. Newly recorded references leave the inbox. Opening this review never writes records on its own.
5. To compare existing references, open **Study leave**, choose **Import records** and **Review source records**. This manual path also works with inbox tasks switched off. Equal values are unchanged. Different values for an existing reference are held. Neither case overwrites a record. If the source changes, review it again. The copies become independent drafts and keep their own action receipts. Later changes to either app are independent.

The inbox checks the current view when it opens or refreshes. It offers the first 250 missing references in key order. Both paths accept at most 256 KB per review. A manual import can contain up to 250 records. Narrow the saved view for a larger source. Disconnect the source before removing a referenced field, view or app or changing the set of input columns.

## Configure the finance templates in Studio

Choose **Apps** and install **Receivables** and **Cash count**. Give Sam Collector and Cashier and give Kim Reviewer and Supervisor. The templates supply the object definitions, required evidence, independent decisions, blind counting and protected values. Studio can add amount limits, map incoming data, change record destinations and assign existing people and groups.

1. In **Cash count**, open **Rules**. Set the amount for opening a cash shift to **at most** `1000.00`. Add a refusal message and choose **Test examples**. The check opens a test till and uses the native action. The action accepts `1000.00` and refuses `1000.01`. Save the limit.
2. Open **Workflow** and select **Open shift**. Inspect the records, duties and checks. Choose **Return to queue** and save. Arrows show how one action can supply a record to another. Current state, role and evidence determine which steps are available.
3. In **Receivables**, open **Rules** and set a limit of `50000.00` on opening a receivable. Limits also support buyer reports, statement entries, statement corrections and allocation proposals. A rule applies to the selected action. Existing records keep their values.
4. In **Data**, choose **Test mapping**. Select a mapped field to see its source cell. Constants and missing values have no highlighted source. The preview shows the mapping before later data steps. Run **Test import** as Sam to check the native rules. A held order also holds any dependent buyer report in the file.
5. Check **People and duties**, review the draft, then publish. After refreshing, a person assigned to multiple managed apps starts in **My work**. A record appears here when there is a step for that person. Open the full app queue to see other visible records. Revealed amounts remain on the selected record.

For a new shift, try a starting float above the limit, correct it and confirm. The limit applies only to opening a shift. A cashier can still submit a higher observed count, which requires review. Changing an action’s underlying business effects or adding a new template requires typed source changes.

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

## Use an existing Norn account

Build a separate package from the Studio source directory with the HTTPS origin of the existing Norn account service.

```sh
EXACT_STUDIO_ORIGIN=https://studio.example.org bun run pack:work
bun dist/work/work.js verify
bun dist/work/work.js serve DATA
```

Before running the last command, create a private directory with mode 0700 and supply the file `workspaces.json` there. Replace `DATA` with that directory. Use the actual user, workspace and environment IDs from the existing account service. The names below are examples. The subject ID determines assignments. An email address, display name or workspace owner title grants no app access.

For a new Studio workspace, supply the directory and initial authoring permissions in the host configuration. Set `apps` to an empty list. Enrolled members can receive company duties from Studio. Authors can open Studio and test drafts. Managers can change access and the rules that govern it. Publishers can apply reviewed releases. At least one author must be able to manage access and publish the first app. These permissions do not assign any business duties.

```json
{
  "workspaces": [
    {
      "id":"company","name":"Company","environmentId":"live","practice":false,"apps":[],
      "studio":{
        "members":["alex","sam","kim"],
        "authors":["alex"],
        "managers":["alex"],
        "publishers":["alex"]
      }
    }
  ],
  "users": [
    {"id":"alex","name":"Alex","workspaceRoles":{}},
    {"id":"sam","name":"Sam","workspaceRoles":{}},
    {"id":"kim","name":"Kim","workspaceRoles":{}}
  ]
}
```

For a fixed installation of the two finance templates, the host configures apps and assignments directly.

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

Keep the account service origin, workspace ID, environment and practice flag stable for the lifetime of a cell. For a managed workspace, publish changes to company duties from Studio. Changes to the initial directory, authoring permissions or a fixed installation require stopping the host, editing the configuration and restarting. Reload open pages. The sample and hosted packages reject each other’s launch modes. Use a new directory when trying the sample or migrating from an earlier launcher.

For a fixed installation, use the installed templates’ duties. Assign independent actions to different people. Grant cashier and supervisor to different people. Missing sources, incompatible definitions, unsupported roles and incomplete assignments stop setup. Keep the data directory separate from the web assets. Authority to run the CLI and read the private directory is administrative authority.

## Review and restore a Studio release

Use **Has a value** for nonblank text. For numbers, dates and switches, choose a comparison and a value. Zero and **No** are valid values. Optional numbers default to zero and switches default to **No**.

Studio keeps a private draft per author. If another author publishes, **Releases** shows the changes. **Update draft** carries forward compatible edits. Conflicting edits stay in the original draft for comparison. Publication rechecks the reviewed plan against the live cell and the signed-in person. Keep a backup of the full private data directory while the host is stopped.

Removing an app preserves the object, records and assignments. To show them again, choose the object under **Apps** and create a projection at a new address. Published addresses stay reserved. To recover the original address and page, open **Find a release**, choose the earlier release and select **Restore to draft**. This restores all app projections in that release and its object definitions. Current assignments, compatible duty bindings and objects created later remain. Review the whole draft before publishing. The native checker can reject older definitions that cannot represent the stored records.

A mapping explains how Studio would transform a row. The shared review components show actual supplied cells during a preview. A summarized record without an attached original cannot identify a location in the original file. Check the actual action result and receipt when investigating a write. Neither the mapping nor a successful example establishes the provenance of a stored value.

## Publish a page change in a fixed installation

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
