import { expect, test } from "bun:test"
import { HtmlLocator, HtmlScene } from "@effect/ui/html/testing"
import { Router } from "@effect/ui"
import { Locator, Story } from "@effect/ui/testing"
import { Effect, Schema } from "effect"

import { parseExactJson } from "../../../../packages/norn-sdk/src/exact-json.ts"
import { toPredicate } from "../../src/app/domain/Filter.ts"
import { ObjectPage } from "../../src/app/domain/Records.ts"
import { ArtifactEnvelope, Workspace } from "../../src/app/domain/Workspace.ts"
import { GridMessage, RecordsGridEvents } from "../../src/app/features/records/GridMessage.ts"
import { RecordsGridNoDeps } from "../../src/app/features/records/RecordsGrid.ts"
import { RecordsMessage, RecordsPageNoDeps } from "../../src/app/pages/objects/RecordsPage.ts"
import { SourceConceptPageNoDeps } from "../../src/app/pages/sources/SourceConceptPage.ts"
import { SourcesPageNoDeps } from "../../src/app/pages/sources/SourcesPage.ts"
import { RecordsRead } from "../../src/app/queries/Records.ts"
import { AppRoute } from "../../src/app/routes.ts"
import definitions from "../../../../fixtures/demo/explorer/three-systems.definitions.json"
import holdings from "../../../../fixtures/demo/explorer/objects/canon.Holding.page.json"

const scope = { orgId: "org_a", environmentId: "env_a" }
const artifacts = Schema.decodeUnknownSync(Schema.Array(ArtifactEnvelope))(definitions)
const live = Workspace.cases.Live.make({ scope, artifacts })
const page = Schema.decodeUnknownSync(ObjectPage)(parseExactJson(JSON.stringify({ ...holdings, query: { sort: [], filter: null }, total: { count: 2, approximate: false } })))
const served = RecordsRead.cases.Page.make({ page, recorded: false })
const props = { scope, objectType: "canon.Holding", initial: null }

test("sources list the connected systems and the model, and the search narrows the types", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(SourcesPageNoDeps, { scope: null })
    s.loaded("workspace", Workspace.cases.Recorded.make({}))
      .loaded("recorded", artifacts)
      .expect(Locator.text("Recorded")).toExist()
      .expect(HtmlLocator.role("link", { name: "Holding" })).toHaveAttributes({ href: "/sources/canon.Holding" })
      .type(HtmlLocator.role("searchbox", { name: "Find an object type" }), "no such type")
      .expect(HtmlLocator.role("link", { name: "Holding" })).toBeAbsent()
  }).pipe(Effect.scoped, Effect.runSync))

test("a type page shows its facts and where its records come from, and names a missing type", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(SourceConceptPageNoDeps, { scope: null, concept: "canon.Party" })
    s.loaded("workspace", Workspace.cases.Recorded.make({}))
      .loaded("recorded", artifacts)
      .expect(Locator.text("Facts recorded")).toExist()
      .expect(Locator.text("Where its records come from")).toExist()
    const missing = yield* HtmlScene.make(SourceConceptPageNoDeps, { scope: null, concept: "canon.Nothing" })
    missing.loaded("workspace", Workspace.cases.Recorded.make({})).loaded("recorded", artifacts).expect(Locator.text("Type not found")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("the grid shows the cell's page and opens a record in the drawer", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(RecordsGridNoDeps, props)
    s.loaded("workspace", live)
      .loaded("records", served)
      .loaded("facets", { rows: 2, withheldRows: 0, lowerBound: false, facets: [] })
      .expect(Locator.text("2 records")).toExist()
      .expect(HtmlLocator.role("grid", { name: "Holding records" })).toExist()
      .click(Locator.text("demo/holding/owner/north/gold"))
      .loaded("links", { id: "demo/holding/owner/north/gold", objectType: "canon.Holding", hasMore: false, items: [] })
      .expect(Locator.text("Open full record")).toExist()
      .expect(Locator.text("Nothing links to or from this record.")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("sorting and filtering ask the cell again from page one and tell the page", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(RecordsGridNoDeps, props)
    s.loaded("workspace", live)
    s.loaded("records", served)
    s.loaded("facets", { rows: 2, withheldRows: 0, lowerBound: false, facets: [] })
    s.send(GridMessage.ClickedNextPage({ cursor: "c1" }))
    expect(s.model.cursors).toEqual(["c1"])
    s.loaded("records", served)
    s.send(GridMessage.ClickedSort({ property: "quantity", add: false }))
    expect(s.model.cursors).toEqual([])
    expect(s.model.sort).toEqual([{ property: "quantity", direction: "asc" }])
    s.emitted(RecordsGridEvents.ChangedQuery({ query: { sort: [{ property: "quantity", direction: "asc" }], filter: null, columns: ["resource_code", "quantity", "unit", "currency", "valuation_method", "observed_at", "location", "quantity_basis"] } }))
    s.loaded("records", served)
    s.send(GridMessage.RequestedOpenFilter())
    s.send(GridMessage.PickedConditionProperty({ index: 0, property: "location" }))
    s.send(GridMessage.UpdatedConditionValue({ index: 0, value: " north " }))
    s.send(GridMessage.SubmittedFilter())
    s.emitted(RecordsGridEvents.ChangedQuery({ query: { sort: [{ property: "quantity", direction: "asc" }], filter: { all: [{ property: "location", op: "eq", value: "north" }] }, columns: ["resource_code", "quantity", "unit", "currency", "valuation_method", "observed_at", "location", "quantity_basis"] } }))
    s.loaded("records", served).loaded("facets", { rows: 1, withheldRows: 0, lowerBound: false, facets: [] }).keepPending("narrowed")
    expect(s.model.filter).toEqual({ all: [{ property: "location", op: "eq", value: "north" }] })
    expect(s.model.filterOpen).toBe(false)
    s.send(GridMessage.RestartedRecords())
    expect(s.model.notice).toBe("Data changed, reloaded.")
  }).pipe(Effect.scoped, Effect.runSync))

test("a draft keeps an in-list as lines and a between as two bounds", () => {
  expect(toPredicate([{ property: "location", op: "in", value: "north\n\n south", high: "", values: [] }, { property: "quantity", op: "between", value: "1", high: " 9", values: [] }], [])).toEqual({
    all: [{ property: "location", op: "in", value: ["north", "south"] }, { property: "quantity", op: "between", value: ["1", "9"] }],
  })
})

test("picking a records tab writes it into the address", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(RecordsPageNoDeps, { scope, route: AppRoute.Records({ params: { type: "canon.Holding" } }) })
    s.loaded("workspace", live)
    s.send(RecordsMessage.SelectedTab({ tab: "profile" }))
    expect(s.pending.map((run) => run.command.args)).toEqual([{ route: AppRoute.Records({ params: { type: "canon.Holding" }, search: { tab: "profile" } }) }])
    s.resolve(Router.Replace, "navigated")
  }).pipe(Effect.scoped, Effect.runSync))
