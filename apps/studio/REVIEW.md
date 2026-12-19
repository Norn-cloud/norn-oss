# Review a source in Exact

Use the [Exact components](exact/review.contract) and [typed projections](exact/review.ts) for any workspace that compares a source with proposed values. They share the [Forma theme](exact/app.forma), [SpaceRail](exact/registry.contract) and [presentation limits](exact/cardinality.ts). The calling app owns the authenticated reads, copy, colors, selection and commands. The components make no model calls or business writes.

## Add to an app

From the repository root, install the Studio dependencies once with `(cd apps/studio && bun install --frozen-lockfile --ignore-scripts)`. Use a native Norn CLI on PATH. The staging command creates a new directory containing the reusable sources, navigation, marks, fonts, licenses and admitted strings. It refuses to overwrite an existing directory.

```sh
bash apps/studio/scripts/stage-review.sh "$stage"
```

Set `stage` to an unused path under your build directory. Add your own Exact entry files and build with the Exact revision in [the launcher](scripts/exact-studio.sh). For an existing Studio checkout, include `review.contract` alongside `registry.contract` in the build, live source bundle and watch list. The projection helpers only import `cardinality.ts` and also run on the server.

## Search and compare records

Use `ReviewDirectory`, `ReviewDetailHead` and `ReviewPair` from [directory.contract](exact/directory.contract). Project each authorized record with `reviewEntry({ id, title, subtitle, icon, tone }, terms)`. Supply terms from **visible** fields only. An opaque key can identify a result without becoming searchable. Keep the current space, role, account and revision in the outer resource. Clear selection and any pending confirmation when they change.

Bind the local `reviewLookup(rows, query)` from [lookup.ts](exact/lookup.ts) as `ReviewMatches`. Choose the active ID with `reviewSelection(matches, selected)`. Match that ID against the current authorized rows to render one detail. The matched row determines the displayed window, so following a link can land on any page. `ReviewPager` also works for tables and galleries. These controls cover the rows supplied to them. Tell readers when a source has another page or caps its response.

The local matcher ranks names, aliases and values from the same authorized projection. It uses term frequency across the supplied records, spelling similarity and literal numeric comparisons. It handles accents, Arabic articles and numerals and transposed letters. Treat these ranks as suggestions. A search result never grants read or write permission. Keep the issuer's access checks and refresh again before acting.

For workspace search, place `ReviewQuickFind` inside `SpaceRail`. It uses Exact’s slot to receive the current query and close the search after a pick. The rail still owns navigation. The app supplies the already authorized rows and an action that resolves the current record before navigating. For example, inside a rail for an existing list the child can be

```contract
ReviewQuickFind(title="Records", entries=records.map(r => r.listing), pick=openRecord, busy=pending(book), tid="record-find")
```

The rail shows five matches at a time. Its directory uses 24. Feed each the same bounded collection. For a remote search use the [object picker](../../packs/lake-intent/adapter/object-search.ts) and its continuation token. A local page alone cannot establish that the rest of the workspace has no matches.

## Icons and depth

Use `PinMark` for 22 px illustrated app icons. Use `image glyph("search") class=IconSmall` for a utility or `image iconSource(item.icon) class=IconControl` for a supplied symbol or local asset. Both helpers live in [the registry](exact/registry.contract). The [staging script](scripts/stage-icons.ts) takes the declared outlines from Lucide’s official sprite and ships its license. Exact tints them with the current text color.

Import the glyph helpers and utility icon sizes from [controls.contract](exact/controls.contract). `IconMicro` (10 px) is for disclosure marks, `IconSmall` (12 px) for inline hints, `IconControl` (14 px) for navigation, and `IconAction` (16 px) and `IconLarge` (20 px) for emphasis. Set the hit area on the containing button. A font size alone lets the host scale a dynamic symbol to a fractional size.

Use color and focus borders for selection and keyboard focus. The `shadow.control` and `shadow.action` tokens default to `none`. Use `shadow.panel` for dialogs and `shadow.overlay` for transient panels such as date suggestions.

## Write a message

Use one column for writing, clarification and confirmation. Reserve the source list and `EvidenceMap` for inspection, with an explicit link to the same observation. Keep unsent text separate per space. Clear the current choice on edit, navigation, identity change or a new interpretation.

Import `IntentComposer` and `IntentOptions` from `review.contract`. The [request composer](../../packs/lake-intent/exact/app.contract) shows both in use.

- Keep the original text as `value`. Call `intentRuns(value, highlights)` in [review.ts](exact/review.ts) for both the examples and the editor. Each highlight has an inclusive `start` and exclusive `end` in UTF-16 units of that exact text. Use `intent` for recognized words and `choice` for the phrase the reader can clarify. The projection rejects overlapping spans, split surrogate pairs and multiple replacement sites. Keep the question visible even if the host cannot paint text decorations.
- While clarification is needed, show one prompt with `IntentOptions`. Project with `reviewChoices`. Use a fixed set for declared alternatives and a collection for retrieved records. An optional week has seven days and a readable date range in the option detail.
- After an explicit pick, the selected label replaces the choice span. With no choice span it follows the original text. The edit action restores the original text. Keep `enabled` false for an unresolved or stale interpretation. Only the submit action may dispatch a command. Recompute the permitted choices in the current scope on the server.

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
use ReviewRow, ReviewSource, ReviewChoices, EvidenceMap, ReviewProposal from "./review.contract"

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
              ReviewProposal(contextId=page.contextId, choices=page.choices, selected=choice, choose=pick, submit=propose, busy=busy, prompt="Which shipment?", note="", caption="Propose match", reason="Sends a proposal for review.", allowSingle=true)
                text "No matching shipments." color="ink.muted"
```

Use `allowSingle` only for a proposal with one eligible match. The button calls `propose(id)` on an explicit press. Multiple matches require selection. For a required confirmation step, keep `allowSingle=false`. The app and server must recheck the selected ID, scope and revision. Keep final approval separate.

Set `selectedId` in `showItem(id)`. Give each mounted map a unique region. Toggle the selected field ID in `point`. Clear field and choice state when the source, revision or actor changes. Give `contextId` a distinct value for each actor, record and revision so searches and pagination reset together. `pick("")` clears the choice on search or page changes. Only small declared sets may use cards. Collections and larger sets use a searchable picker with a bounded page. Fetch authorized pages upstream for large datasets.

Derive `canPropose` from the authenticated actor's current grant. For read-only records, omit candidates and pass `reviewChoices({ kind: "collection" }, [])`. Keep suggestions separate from selections. Recheck the actor, grant, record, revision and choice on the server before submitting a typed action. A proposal still requires any separate approval.

Keep the queue separate from the space rail. Use `ReviewSearch` and `ReviewRow` for directories, `ReviewReadings` for source comparisons and `ReviewReferences` for detailed locations. The [mapping explorer](exact/app.contract) shows the directory and comparison controls.
