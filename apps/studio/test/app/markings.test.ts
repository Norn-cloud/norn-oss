import { test } from "bun:test"
import { HtmlLocator, HtmlScene } from "@effect/ui/html/testing"
import { Locator } from "@effect/ui/testing"
import { Effect, Schema } from "effect"

import { RecordedDefinitions } from "../../src/app/domain/Model.ts"
import { Workspace } from "../../src/app/domain/Workspace.ts"
import { MarkingsPageNoDeps } from "../../src/app/pages/markings/MarkingsPage.ts"
import definitions from "../../../../fixtures/demo/explorer/three-systems.definitions.json"
import markings from "../../../../fixtures/packs/single-currency-clearing/artifacts/clearing.usd.markings.entity.json"

const policy = {
  artifactId: "demo.reveal.policy",
  kind: "policy",
  name: "Reveal",
  version: "0.1.0",
  payload: { policyId: "demo.reveal", rules: [{ ruleId: "support", actions: ["norn.reveal"], allOf: [{ role: { anyOf: ["support"] } }, { marking: { equals: "pii.contact" } }] }] },
}

test("each marking says how it is shown, which facts carry it and who may reveal it", () =>
  Effect.gen(function* () {
    const recorded = Schema.decodeUnknownSync(RecordedDefinitions)([...definitions, markings, policy])
    const s = yield* HtmlScene.make(MarkingsPageNoDeps, { scope: null })
    s.loaded("workspace", Workspace.cases.Recorded.make({}))
      .loaded("recorded", recorded)
      .expect(HtmlLocator.role("table", { name: "Markings" })).toExist()
      .expect(Locator.text("Personal contact")).toExist()
      .expect(Locator.text("support")).toExist()
      .expect(Locator.text("No role: nobody may reveal it")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("a workspace whose facts carry no marking says every value is shown as stored", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(MarkingsPageNoDeps, { scope: null })
    s.loaded("workspace", Workspace.cases.Recorded.make({}))
      .loaded("recorded", [])
      .expect(Locator.text("No markings declared")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))
