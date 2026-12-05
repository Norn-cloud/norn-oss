import { test } from "bun:test"
import { HtmlLocator, HtmlScene } from "@effect/ui/html/testing"
import { Locator } from "@effect/ui/testing"
import { Effect, Schema } from "effect"

import { ArtifactEnvelope, Workspace } from "../../src/app/domain/Workspace.ts"
import { ViewDetailPageNoDeps } from "../../src/app/pages/views/ViewDetailPage.ts"
import { ViewEditorFormNoDeps, ViewEditorPageNoDeps } from "../../src/app/pages/views/ViewEditorPage.ts"
import { ViewsPageNoDeps } from "../../src/app/pages/views/ViewsPage.ts"
import definitions from "../../../../fixtures/demo/explorer/three-systems.definitions.json"

const scope = { orgId: "org_a", environmentId: "env_a" }
const artifacts = Schema.decodeUnknownSync(Schema.Array(ArtifactEnvelope))(definitions)
const live = Workspace.cases.Live.make({ scope, artifacts })

test("views list shows stored views with Open and Edit links", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(ViewsPageNoDeps, { scope })
    s.loaded("pages", { scope, kind: "view", cursor: null }, { items: [{ id: "studio.view.holding_north", title: "North holdings", version: 2, lifecycle: "active", updatedAtMs: 0 }], cursor: null })
      .expect(Locator.text("North holdings")).toExist()
      .expect(HtmlLocator.role("link", { name: /Open/ })).toHaveAttributes({ href: "/views/studio.view.holding_north" })
      .expect(HtmlLocator.role("link", { name: /Edit/ })).toHaveAttributes({ href: "/views/studio.view.holding_north/edit" })
  }).pipe(Effect.scoped, Effect.runSync))

test("view detail shows a missing view honestly", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(ViewDetailPageNoDeps, { scope, id: "studio.view.missing" })
    s.loaded("workspace", live)
      .loaded("stored", null)
      .expect(Locator.text("No view studio.view.missing is saved.")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("view editor opens for a new view and previews matching records", () =>
  Effect.gen(function* () {
    const page = yield* HtmlScene.make(ViewEditorPageNoDeps, { scope, id: null })
    page.loaded("workspace", live).expect(Locator.text("New view")).toExist()
    const form = yield* HtmlScene.make(ViewEditorFormNoDeps, {
      scope,
      stored: null,
      types: [{ name: "canon.Holding", title: "Holding", fields: [{ id: "location", label: "Location", kind: "text" }] }],
    })
    form
      .loaded("preview", { records: [{ id: "h-1", values: { location: "north" } }], total: { count: 1, approximate: false } })
      .expect(Locator.text("View details")).toExist()
      .expect(Locator.text("h-1")).toExist()
      .expect(Locator.text("1 matching")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))
