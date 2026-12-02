import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { HtmlLocator, HtmlScene } from "@effect/ui/html/testing"
import { Component } from "@effect/ui"
import { Tabs } from "@effect/ui-kit"
import { Locator, Story } from "@effect/ui/testing"
import { Effect, Schema } from "effect"

import { parseExactJson } from "../../../../packages/norn-sdk/src/exact-json.ts"
import { RecordedDefinitions } from "../../src/app/domain/Model.ts"
import { LinkPage, RecordRead, SourceLineage } from "../../src/app/domain/RecordDetail.ts"
import { ObjectRecord } from "../../src/app/domain/Records.ts"
import { Workspace } from "../../src/app/domain/Workspace.ts"
import { SourceRecordMessage, SourceRecordPageNoDeps } from "../../src/app/pages/sources/SourceRecordPage.ts"
import { RetryRecord } from "../../src/app/queries/RecordDetail.ts"
import { AppRoute } from "../../src/app/routes.ts"

const fixtures = new URL("../../../../fixtures/demo/explorer/", import.meta.url).pathname
const exact = <A>(schema: Schema.Decoder<A>, file: string): A => Schema.decodeUnknownSync(schema)(parseExactJson(readFileSync(`${fixtures}${file}`, "utf8")))

const definitions = Schema.decodeUnknownSync(RecordedDefinitions)(JSON.parse(readFileSync(`${fixtures}three-systems.definitions.json`, "utf8")))
const holding = "canon.Holding/demo~holding~owner~north~gold"
const found = RecordRead.cases.Found.make({
  reads: {
    origin: "recorded",
    object: exact(ObjectRecord, `objects/${holding}.object.json`),
    links: exact(LinkPage, `objects/${holding}.links.json`),
    source: exact(SourceLineage, `objects/${holding}.source.json`),
  },
})

const scope = { orgId: "org_a", environmentId: "env_a" }
const route = AppRoute.SourceRecord({ params: { concept: "canon.Holding", "*": "demo/holding/owner/north/gold" } })

test("a recorded record shows its facts, where they came from and its links", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(SourceRecordPageNoDeps, { scope: null, route })
    s.loaded("workspace", Workspace.cases.Recorded.make({}))
      .loaded("recorded", definitions)
      .loaded("record", found)
      .expect(Locator.text("Recorded")).toExist()
      .expect(Locator.text("GOLD")).toExist()
      .expect(HtmlLocator.role("link", { name: "demo/party/custodian" })).toHaveAttributes({ href: "/sources/canon.Party/demo/party/custodian" })
      .childEmit(Tabs, { _tag: "Selected", value: "lineage", activationDirection: "none" })
      .expect(Locator.text("Where it came from")).toExist()
      .expect(Locator.text("SYN-SHOPIFY-holding-north")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("a live record the cell holds back says it is not served", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(SourceRecordPageNoDeps, { scope, route })
    s.loaded("workspace", Workspace.cases.Live.make({ scope, artifacts: definitions }))
      .loaded("record", RecordRead.cases.Absent.make({}))
      .loaded("history", { truncated: false, versions: [] })
      .loaded("findings", { quarantined: true, evidence: [], findings: [{ id: "f-1", message: "quantity below zero", status: "open", severity: "error", ruleRef: { kind: "builtin", id: "core.check", version: "0.1.0" } }] })
      .expect(Locator.text("Not served")).toExist()
      .expect(Locator.text("1 rule broken")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("lineage depth and read again are the reader's acts", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(SourceRecordPageNoDeps, { scope, route })
    s.loaded("workspace", Workspace.cases.Live.make({ scope, artifacts: definitions }))
    s.loaded("record", found)
    s.loaded("findings", { quarantined: false, evidence: [], findings: [] })
    s.loaded("history", { truncated: false, versions: [] })
    s.send(SourceRecordMessage.SelectedTab({ tab: "lineage" }))
    s.send(SourceRecordMessage.PickedHops({ hops: 2 }))
    expect(s.model.tab).toBe("lineage")
    expect(s.model.hops).toBe(2)
    s.loaded("upstream", {})
    s.send(SourceRecordMessage.ClickedReadAgain())
    s.resolve(RetryRecord, Component.noop)
  }).pipe(Effect.scoped, Effect.runSync))
