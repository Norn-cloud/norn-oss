import { expect, test } from "bun:test"
import { Router } from "@effect/ui"
import { HtmlLocator, HtmlScene } from "@effect/ui/html/testing"
import { Locator, Story } from "@effect/ui/testing"
import { Effect, Schema } from "effect"

import { RecordedGuarantees } from "../../src/app/domain/Guarantees.ts"
import type { Inbox } from "../../src/app/domain/Inbox.ts"
import { Workspace } from "../../src/app/domain/Workspace.ts"
import { RulesMessage, RulesPageNoDeps } from "../../src/app/pages/rules/RulesPage.ts"
import { AppRoute } from "../../src/app/routes.ts"
import declared from "../../../../fixtures/demo/guarantees/constitution.original.guarantees.json"
import broken from "../../../../fixtures/demo/guarantees/constitution.mutant.guarantees.json"

const scope = { orgId: "org_a", environmentId: "env_a" }
const recorded = Schema.decodeUnknownSync(RecordedGuarantees)({ declared, broken })

const held: Inbox = {
  scanLimit: 5000,
  sections: [{ kind: "held_back", approximate: false, count: 2, shown: 2 }],
  items: [{
    kind: "held_back",
    approximate: false,
    count: 2,
    objectType: "shop.Order",
    records: [{ id: "o-1", objectType: "shop.Order", target: "/sources/shop.Order/o-1", finding: { id: "f-1", message: "total differs", words: "total 10 ≠ lines 12" } }],
    ruleRef: { kind: "invariant", invariantId: "shop.Order.totals_match", owner: { kind: "object", name: "shop.Order" }, version: "0.1.0" },
    target: "/objects/shop.Order?held=1",
    title: "Totals match their lines",
  }],
}

test("with no cell, the recording shows what the checker proved and the broken copy it caught", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(RulesPageNoDeps, { scope: null, route: AppRoute.Rules() })
    s.loaded("workspace", Workspace.cases.Recorded.make({}))
      .loaded("recorded", recorded)
      .expect(Locator.text("supported checks proven")).toExist()
      .expect(Locator.text("A deliberately broken copy is caught")).toExist()
      .expect(Locator.text("Each goal of As declared")).toBeAbsent()
      .click(HtmlLocator.role("button", { name: /Technical details/ }))
      .expect(HtmlLocator.role("table", { name: "Each goal of As declared" })).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("a live cell lists what each rule holds back, from its inbox", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(RulesPageNoDeps, { scope, route: AppRoute.Rules({ search: { view: "held" } }) })
    s.loaded("workspace", Workspace.cases.Live.make({ scope, artifacts: [] }))
      .loaded("inbox", held)
      .expect(Locator.text("Totals match their lines")).toExist()
      .expect(Locator.text("2 held back")).toExist()
      .expect(Locator.text("total 10 ≠ lines 12")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("switching tabs writes the view into the address", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(RulesPageNoDeps, { scope, route: AppRoute.Rules() })
    s.loaded("workspace", Workspace.cases.Live.make({ scope, artifacts: [] }))
    s.loaded("inbox", held)
    s.send(RulesMessage.SelectedTab({ tab: "held" }))
    expect(s.pending.map((run) => run.command.args)).toEqual([{ route: AppRoute.Rules({ search: { view: "held" } }) }])
    s.resolve(Router.Replace, "navigated")
  }).pipe(Effect.scoped, Effect.runSync))
