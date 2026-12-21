# Norn Work

Sign in with your existing Norn account and choose your company. Open **My work** for tasks and installed apps. If you have authoring access, choose **Studio apps** to edit the company’s model, apps and duties. Open settings and choose **Back to workspace** to return. Your access can differ between workspaces.

## Add an app from a pack

1. Open **Studio apps → Apps** and choose a pack. **Time off** adds both **Time off** and **Leave decisions** over one Leave request object. **Receivables** and **Cash count** each add one app. The list omits packs whose object is already in your workspace.
2. Review the object, pages and spaces. Choose a name and a space for the first app. For each permission, create a duty or select an existing one. Check the duty ID and how many people hold it. They all receive the new permission when you publish.
3. For a new duty, choose the first person or leave it unassigned. Use **People and duties** to manage group membership or change an existing duty. Choosing **Add to draft** keeps the change private.
4. Test with the people who will do the work. For leave, submit a request, try approving it as the requester, then approve as a different assigned person. A zero-day request must be refused.
5. Review the affected objects, access and records in **Test and publish**. Publish the reviewed change. Assigned people can now open **My work** and see the same records from the available apps.

A workspace can have an author with no business duties or a person with duties and no authoring access. The examples below use Sam and Kim as fictional colleagues. Use an isolated test workspace for sample records.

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

In a destination workspace, choose **Reuse app → Import design**. Choose a UTF-8 Studio file of up to 128 KB or paste the JSON. Choose a new name, address and space.

If the same record model already exists here, select it under **Matching record type** and explain why the new object needs separate records. For example, a travel request and an expense claim can share a reference while requiring independent reviews. **Check design** shows the two record types and your reason. Only that pair is covered. The reason stays in the destination workspace and is omitted from exported app files.

Run **Check design**, then **Import app**. A finance template installs its object once using the original address, `receivables` or `cash-count`. Select that object to add another app.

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

Choose **Apps** and add **Receivables** and **Cash count**. Collector, Reviewer, Cashier and Supervisor describe permissions supplied by the packs. For example, give Sam a duty that collects buyer reports and counts cash. Give Kim a duty that reviews allocations and reconciles the till. You can use different company duties for each permission. A person cannot count and reconcile the same till, including through a group.

Changing a duty binding affects all apps that use the object. The native policies use the selected duties for actions and protected amounts. Rebinding preserves the independent decision, evidence and blind count requirements.

1. In **Cash count**, open **Rules**. Set the amount for opening a cash shift to **at most** `1000.00`. Add a refusal message and choose **Test examples**. The check opens a test till and uses the native action. The action accepts `1000.00` and refuses `1000.01`. Save the limit.
2. Open **Workflow** and select **Open shift**. Inspect the records, duties and checks. Choose **Return to queue** and save. Arrows show how one action can supply a record to another. Current state, role and evidence determine which steps are available.
3. In **Receivables**, open **Rules** and set a limit of `50000.00` on opening a receivable. Limits also support buyer reports, statement entries, statement corrections and allocation proposals. A rule applies to the selected action. Existing records keep their values.
4. In **Data**, choose **Test mapping**. Select a mapped field to see its source cell. An absent column or a row ending before that column appears as **Not in source**. **Empty cell** means the column was present but its cell had no characters. A **Constant** comes from the mapping. None of these gets a source highlight. The preview shows the mapping before later data steps. Run **Test import** as Sam to check the native rules. A held order also holds any dependent buyer report in the file.
5. Check **People and duties**, review the draft, then publish. After refreshing, a person assigned to multiple managed apps starts in **My work**. A record appears here when there is a step for that person. Open the full app queue to see other visible records. Revealed amounts remain on the selected record.

For a new shift, try a starting float above the limit, correct it and confirm. The limit applies only to opening a shift. A cashier can still submit a higher observed count, which requires review. Changing an action’s underlying business effects or adding a new template requires typed source changes.

## Preview a change

Open **Releases → Review release** in the signed workspace. You can start from a new mapping, a rule or a permission change without choosing a record. Review the affected definitions and roles, then look at **Replay inputs**, **If run again**, **Creation checks** and **Outbound proposals**. Publishing updates the model and assignments. It does not import these rows, approve actions or send patches.

For a record app, save a small invented CSV under **Data → Test mapping**. Review runs the current and proposed mappings over the same example saved in the current release. If there is no saved example, it can use the draft example. A connected record source uses the signed workspace selection and its record versions. An example demonstrates a declared mapping. A signed record establishes what the cell returned. Neither establishes what an outside provider has stored.

The comparison uses isolated creation preflights. A removed output means a rerun would no longer produce that row. Existing live records stay in place. Conflicting keys are excluded from both totals and proposals. A missing, masked, incomplete, unsupported or oversized input leaves that comparison unavailable, including its counts. Use at most 10 rows per selection. Current access controls what the reviewer can see even when the draft would grant more access. Later workflow steps and downstream effects remain unknown.

In **Data → Outbound preview**, enter a destination path and map only the fields you intend to change. For example, map the holiday hours field to `specialHours` under `locations`. The review shows a proposed destination and update mask. No provider connection is needed. A changed input, policy, account or draft requires another review. An engine without snapshot support cannot publish a reviewed change.

## Review and restore a Studio release

Use **Has a value** for nonblank text. For numbers, dates and switches, choose a comparison and a value. Zero and **No** are valid values. Optional numbers default to zero and switches default to **No**.

Studio keeps a private draft per author. If another author publishes, **Releases** shows the changes. **Update draft** carries forward compatible edits. Conflicting edits stay in the original draft for comparison. Publication rechecks the reviewed plan against the live cell and the signed-in person. Keep a backup of the full private data directory while the host is stopped.

Removing an app preserves the object, records and assignments. To show them again, choose the object under **Apps** and create a projection at a new address. Published addresses stay reserved. To recover the original address and page, open **Find a release**, choose the earlier release and select **Restore to draft**. This restores all app projections in that release and its object definitions. Current assignments, compatible duty bindings and objects created later remain. Review the whole draft before publishing. The native checker can reject older definitions that cannot represent the stored records.

A mapping explains how Studio would transform a row. The shared review components show actual supplied cells during a preview. A summarized record without an attached original cannot identify a location in the original file. Check the actual action result and receipt when investigating a write. Neither the mapping nor a successful example establishes the provenance of a stored value.

Other people’s changes appear on refresh. For a guided tour with synthetic records, see the [sample workspace](WORK-HOST.md#try-the-installed-finance-apps).
