import { test } from "bun:test"
import { HtmlLocator, HtmlScene } from "@effect/ui/html/testing"
import { Locator } from "@effect/ui/testing"
import { Effect, Schema } from "effect"

import { NotServed } from "../../src/app/domain/Cell.ts"
import { ArtifactEnvelope, Workspace } from "../../src/app/domain/Workspace.ts"
import { DataLabPageNoDeps } from "../../src/app/pages/lab/DataLabPage.ts"
import { NotFoundPage } from "../../src/app/pages/NotFoundPage.ts"
import definitions from "../../../../fixtures/demo/explorer/three-systems.definitions.json"

const scope = { orgId: "org_a", environmentId: "env_a" }
const artifacts = Schema.decodeUnknownSync(Schema.Array(ArtifactEnvelope))(definitions)
const live = Workspace.cases.Live.make({ scope, artifacts })

test("data lab shows held records and honestly marks unchecked types", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(DataLabPageNoDeps, { scope })
    s.loaded("workspace", live)
      .loaded("quarantined", { scope, objectType: "canon.Holding" }, { objectType: "canon.Holding", items: [{ id: "h-1", openFindings: 2 }], approximate: false, scanLimit: 100 })
      .loadFailed("quarantined", { scope, objectType: "canon.Party" }, new NotServed({ what: "Quarantined records are" }))
      .loaded("quarantined", { scope, objectType: "canon.Item" }, { objectType: "canon.Item", items: [], approximate: false, scanLimit: 100 })
      .keepPending("quarantined")
      .expect(Locator.text("h-1")).toExist()
      .expect(Locator.text("2 open findings")).toExist()
      .expect(Locator.text("Not checked: not served")).toExist()
      .expect(HtmlLocator.role("link", { name: /h-1/ })).toHaveAttributes({ href: "/sources/canon.Holding/h-1" })
  }).pipe(Effect.scoped, Effect.runSync))

test("data lab explains that a recorded workspace keeps no quarantine", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(DataLabPageNoDeps, { scope: null })
    s.loaded("workspace", Workspace.cases.Recorded.make({}))
      .loaded("recorded", artifacts)
      .expect(Locator.text("No live cell")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("not found page offers clear navigation back to Studio", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(NotFoundPage, {})
    s.expect(Locator.text("This address does not match a Studio page")).toExist()
      .expect(HtmlLocator.role("link", { name: "Back to Home" })).toHaveAttributes({ href: "/" })
  }).pipe(Effect.scoped, Effect.runSync))
