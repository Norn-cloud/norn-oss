# Review a source in Exact

Use the [Exact components](exact/review.contract) and [typed projections](exact/review.ts) for any workspace that compares a source with proposed values. They share the [Forma theme](exact/app.forma), [SpaceRail](exact/registry.contract) and [presentation limits](exact/cardinality.ts). The calling app owns the authenticated reads, copy, colors, selection and commands. The components make no model calls or business writes.

## Add to an app

From the repository root, install the Studio dependencies once with `(cd apps/studio && bun install --frozen-lockfile --ignore-scripts)`. Use a native Norn CLI on PATH. The staging command creates a new directory containing the reusable sources, navigation, marks, fonts, licenses and admitted strings. It refuses to overwrite an existing directory.

```sh
bash apps/studio/scripts/stage-review.sh "$stage"
```

Set `stage` to an unused path under your build directory. Add your own Exact entry files and build with the Exact revision in [the launcher](scripts/exact-studio.sh). For an existing Studio checkout, include `review.contract` alongside `registry.contract` in the build, live source bundle and watch list. The projection helpers only import `cardinality.ts` and also run on the server.

## Preserve the original

Pass only authorized text and fields. Each span references a segment, with zero-based UTF-16 offsets and an exclusive end. The optional quote checks that the original still matches. One ID identifies one occurrence. Repeated mentions need separate IDs. Use the same color for the same ontology property across screens.

```ts
import { reviewSource, reviewChoices } from "./review.ts"

const source = reviewSource({
  title: "Shipping note",
  kind: "text",
  segments: [{ text: "Send 12 crates", locator: "Message" }],
  fields: [{ id: "quantity", segment: 0, start: 5, end: 7, quote: "12",
    label: "Crates", tone: "indigo" }],
})
const choices = reviewChoices({ kind: "collection" }, authorizedCandidates)
```

For email, set `kind: "email"` and supply the sender name and address. Audio and video require an authorized same-origin playback path and timed text segments. For a PDF or image, supply a same-origin page preview, the original path when available and unique rectangles in percentages of the displayed page. Include a rectangle only when a field has an exact location on that page. Unlocated or overlapping text fields remain readable without duplicate markers. Select a field to isolate it. With more than four linked fields, only the selected connection is drawn.

When originals are unavailable, call `reviewSummary({ title, notice, readings, fields })`. Describe the limitation in the notice. Project only allowed labels and values. A reading adds a record description and a local icon. A summary carries no original text, link, coordinates or selectable provenance. A mapping definition, an action receipt and a field observation are different facts.

## Compose a review

```text
use ReviewSource, ReviewChoices, EvidenceMap, ReviewDecision, ReviewSubmit from "./review.contract"

shape ReviewPage
  revision: string
  source: ReviewSource
  choices: ReviewChoices
```

Inside a loaded view, bind the page and the calling app's actions.

```text
EvidenceMap(region="shipment", source=page.source, title="Shipment", status="Proposed", emptyTitle="No fields", emptyHint="", marks=true, selected=highlight, point=point)
  text "Check the quantity before selecting a shipment." font="type.meta" color="ink.muted" padding=12
ReviewDecision(contextId=page.revision, choices=page.choices, selected=choice, suggested="", choose=pick, busy=busy)
ReviewSubmit(choices=page.choices, selected=choice, busy=busy, reason="Sends a proposal for review.", caption="Propose match", confirm=confirm)
```

Give each mounted map a unique region. Toggle the selected field ID in `point`. Clear field and choice state when the source, revision or actor changes. Use a context ID that changes with the record and revision. `pick("")` clears the choice on search or page changes. Only small declared sets may use cards. Collections and larger sets use a searchable picker with a bounded page. Fetch authorized pages upstream for large datasets.

Use `ReviewSearch` and `ReviewRow` for directories, `ReviewComposer` for drafts, `ReviewReadings` for source comparisons and `ReviewReferences` for the detailed locations. The [inbox](../../packs/lake-intent/exact/app.contract) and [mapping explorer](exact/app.contract) show the bindings. Keep the queue separate from the space rail. Keep suggestions separate from selections. Recheck the actor, grant, current revision and choice on the server before submitting a typed action. A successful request submission still requires any separate approval.
