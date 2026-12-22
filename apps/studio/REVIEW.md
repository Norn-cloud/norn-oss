# Review a source in Exact

Use the [Exact components](exact/review.contract) and [typed projections](exact/review.ts) for any workspace that compares a source with proposed values. They share the [Forma theme](exact/app.forma), [SpaceRail](exact/registry.contract) and [presentation limits](exact/cardinality.ts). The calling app owns the authenticated reads, copy, colors, selection and commands. The components make no model calls or business writes.

## Shared renderer maintenance

Apps using an installed view reuse the signed-in workspace. The following steps are for maintainers of that renderer.

From the repository root, install the Studio dependencies once with `(cd apps/studio && bun install --frozen-lockfile --ignore-scripts)`. Use a native Norn CLI on PATH. The staging command creates a new directory containing the reusable sources, navigation, marks, fonts, licenses and admitted strings. It refuses to overwrite an existing directory.

```sh
bash apps/studio/scripts/stage-review.sh "$stage"
```

Set `stage` to an unused path under your build directory. Add your own Exact entry files and build with the Exact revision in [the launcher](scripts/exact-studio.sh). For an existing Studio checkout, keep `controls.contract`, `review.contract`, `review.ts`, `directory.contract`, `lookup.ts`, `app.forma` and the declared icon assets together alongside `registry.contract` in the build, live source bundle and watch list. The projection helpers only import `cardinality.ts` and also run on the server.

## Search an authorized directory

Use [reviewEntry](exact/lookup.ts) to project each visible row into an ID, title,
subtitle, icon, tone and search terms. Include only terms the caller may see.
Pass those rows to the local `reviewLookup` binding. The same index drives
[ReviewPagedList and ReviewQuickFind](exact/directory.contract) in the page
and the `SpaceRail` search slot. Bind selection to a current hit and confirm the
catalog revision and user scope when opening it. Clear the selection when the
workspace changes.

See the [installed view directory](exact/views.contract) and its
[typed presentation](exact/view-present.ts) for the shared implementation.

## Preserve the original

Pass only authorized text and fields. Each span references a segment, with zero-based UTF-16 offsets and an exclusive end. The optional quote checks that the original still matches. One ID identifies one occurrence. Repeated mentions need separate IDs. Use the same color for the same ontology property across screens.

```ts
import { reviewSource, reviewChoices } from "./review.ts"

const source = reviewSource({
  title: "Shipping note",
  kind: "text",
  segments: [{ text: "Send 12 crates", locator: "Message" }],
  fields: [{ id: "quantity", segment: 0, start: 5, end: 7, quote: "12",
    label: "Crates", dataType: "Number", tone: "indigo" }],
  missing: [{ id: "delivery", label: "Delivery date", dataType: "Date" }],
})
const choices = reviewChoices({ kind: "collection" }, authorizedCandidates)
```

For email, set `kind: "email"` and supply the sender name and address. Audio and video require an authorized same-origin playback path and timed text segments. For a PDF or image, supply a same-origin page preview, the original path when available and unique rectangles in percentages of the displayed page. Include a rectangle only when a field has an exact location on that page. Unlocated or overlapping text fields remain readable without duplicate markers. Select a field to isolate it. With more than six linked fields, only the selected connection is drawn.

Use `missing` for expected fields without a supplied value or location. Each ID must be unique across both lists. A constant or a present but empty cell can have a displayed value without a marker. Keep data steps separate from the original mapping.

When originals are unavailable, call `reviewSummary({ title, notice, readings, fields })`. Describe the limitation in the notice. Project only allowed labels and values. A reading adds a record description and a local icon. A summary carries no original text, link, coordinates or selectable provenance. A mapping definition, an action receipt and a field observation are different facts.

## Compose a review

```text
use ReviewRow, ReviewSource, ReviewChoices, EvidenceMap, ReviewDecision from "./review.contract"
use PrimaryAction from "./controls.contract"

shape ReviewPage
  id: string
  contextId: string
  canPropose: bool
  source: ReviewSource
  choices: ReviewChoices
```

Use `ReviewRow` in the queue loop and mount one `EvidenceMap` in the detail pane. The map measures the source and fields with `exactGeometry`. Exact rejects a map inside a data `for` loop (`type-child-resource`), even if a filter selects just one row.

For a small, loaded set of authorized `pages`, select one detail with `match first`. If the selection disappears, the pane clears. For larger queues, fetch only the selected detail as in the [inbox](../../packs/lake-intent/exact/app.contract). Check `current(page)` and the returned ID before showing it.

```text
row gap=16 align-items="stretch"
  column width=240 gap=4
    for entry in pages key=entry.id
      ReviewRow(itemId=entry.id, title=entry.source.title, subtitle="", icon="symbol:document", tone="indigo", accent="indigo", complete=false, active=(entry.id == selectedId), busy=busy, select=showItem, tid=`entry-${entry.id}`)
  column flex=1 min-width=0
    match first(pages.filter(p => p.id == selectedId))
      case none
        text "Select a record" color="ink.muted"
      case some(page)
        column gap=16
          EvidenceMap(region="shipment", source=page.source, title="Shipment", status=(page.canPropose ? "" : "Read only"), emptyTitle="No fields", emptyHint="", marks=true, selected=highlight, point=point)
            if page.canPropose
              text "Check the quantity before selecting a shipment." font="type.meta" color="ink.muted" padding=12
          if page.canPropose
            ReviewDecision(contextId=page.contextId, choices=page.choices, selected=choice, suggested="", choose=pick, busy=busy)
            text "Sends a proposal for review." font="type.meta" color="ink.muted"
            button class=PrimaryAction press=confirm disabled=(busy or choice == "")
              text "Propose match"
```

Set `selectedId` in `showItem(id)`. Give each mounted map a unique region. Toggle the selected field ID in `point`. Clear field and choice state when the source, revision or actor changes. Give `contextId` a distinct value for each actor, record and revision so searches and pagination reset together. `pick("")` clears the choice on search or page changes. Only small declared sets may use cards. Collections and larger sets use a searchable picker with a bounded page. Fetch authorized pages upstream for large datasets.

Derive `canPropose` from the authenticated actor's current grant. For read-only records, omit candidates and pass `reviewChoices({ kind: "collection" }, [])`. Keep suggestions separate from selections. Recheck the actor, grant, record, revision and choice on the server before submitting a typed action. A proposal still requires any separate approval.

Keep the queue separate from the space rail. Use `ReviewSearch` and `ReviewRow` for directories and `ReviewReadings` for source comparisons. The [mapping explorer](exact/app-data.contract) shows the directory and comparison controls.
