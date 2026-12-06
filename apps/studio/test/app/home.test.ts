import { expect, test } from "bun:test"
import { HtmlLocator, HtmlScene } from "@effect/ui/html/testing"
import { Router } from "@effect/ui"
import { Locator, Story } from "@effect/ui/testing"
import { Effect, Schema } from "effect"

import { ArtifactEnvelope, Workspace } from "../../src/app/domain/Workspace.ts"
import { HomeMessage, HomePageNoDeps } from "../../src/app/pages/HomePage.ts"
import type { Inbox } from "../../src/app/domain/Inbox.ts"

const scope = { orgId: "org_a", environmentId: "env_a" }

const envelope = (artifactId: string) => Schema.decodeUnknownSync(ArtifactEnvelope)({
  irVersion: "0.1",
  artifactId,
  kind: "entity",
  name: artifactId,
  namespace: artifactId.split(".")[0] ?? "",
  version: "0.1.0",
  lifecycle: "admitted",
  dependencies: [],
  provenance: { source: "authoring_sdk" },
  scope: { orgId: scope.orgId, environmentId: scope.environmentId },
  payload: { entityId: artifactId, properties: {} },
})

const inbox = (items: Inbox["items"]): Inbox => ({ items, scanLimit: 5000, sections: [{ kind: "held_back", approximate: false, count: items.length, shown: items.length }] })

test("a fresh workspace shows the steps to bring data in", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(HomePageNoDeps, { scope })
    s.loaded("workspace", Workspace.cases.Live.make({ scope, artifacts: [envelope("core.thing")] }))
      .expect(Locator.text("Get started")).toExist()
      .expect(HtmlLocator.role("link", { name: /Add a source/ })).toHaveAttributes({ href: "/sources" })
      .expect(Locator.text("Needs attention")).toBeAbsent()
  }).pipe(Effect.scoped, Effect.runSync))

test("a live workspace shows what needs the reader, from the cell's inbox", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(HomePageNoDeps, { scope })
    s.loaded("workspace", Workspace.cases.Live.make({ scope, artifacts: [envelope("shop.Order")] }))
      .loaded("inbox", inbox([]))
      .loaded("metrics", { metrics: [] })
      .expect(Locator.text("Nothing needs you")).toExist()
      .expect(Locator.text("No key numbers yet")).toExist()
    s.loaded("inbox", inbox([{
      kind: "held_back",
      approximate: false,
      count: 2,
      objectType: "shop.Order",
      records: [{ id: "o-1", objectType: "shop.Order", target: "/sources/shop.Order/o-1" }],
      ruleRef: { kind: "builtin", id: "core.boundary.link_held", version: "0.1.0" },
      target: "/objects/shop.Order?held=1",
      title: "",
    }]))
      .expect(Locator.text("Held link · Order")).toExist()
      .expect(Locator.text("2 held back")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("asking navigates to Metrics and clears the field", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(HomePageNoDeps, { scope })
    s.loaded("workspace", Workspace.cases.Recorded.make({}))
    s.send(HomeMessage.UpdatedAsk({ text: "revenue by region" }))
    expect(s.model.ask).toBe("revenue by region")
    s.send(HomeMessage.SubmittedAsk())
    expect(s.model.ask).toBe("")
    expect(s.pending.map((run) => run.command.args)).toEqual([{ route: { _tag: "Metrics", params: {}, search: {} } }])
    s.resolve(Router.Push, "navigated")
  }).pipe(Effect.scoped, Effect.runSync))
