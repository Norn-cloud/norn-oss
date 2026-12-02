import { expect, test } from "bun:test"
import { HtmlLocator, HtmlScene } from "@effect/ui/html/testing"
import { Locator, Story } from "@effect/ui/testing"
import { Tabs } from "@effect/ui-kit"
import { Effect, Schema } from "effect"

import { ArtifactEnvelope, Workspace } from "../../src/app/domain/Workspace.ts"
import { TransformPage as Page, type TransformPlan } from "../../src/app/domain/Transforms.ts"
import { CheckQuery, TransformsMessage, TransformsPageNoDeps } from "../../src/app/pages/transforms/TransformsPage.ts"
import { TransformPageNoDeps } from "../../src/app/pages/transforms/TransformPage.ts"
import { AppRoute } from "../../src/app/routes.ts"

const scope = { orgId: "org_a", environmentId: "env_a" }

const weekly = Schema.decodeUnknownSync(ArtifactEnvelope)({
  artifactId: "shop.weekly_sales",
  kind: "derived",
  name: "Weekly sales",
  version: "0.2.0",
  payload: {
    inputs: [{ artifactId: "shop.Order.entity" }],
    calc: { kind: "relational", output: "totals", nodes: { orders: { op: "scan", input: "o" }, totals: { op: "aggregate", input: "orders", groupBy: [{ column: "week", grain: "week" }], measures: [{ name: "revenue", fn: "sum", column: "amount" }] } } },
  },
})

const live = Workspace.cases.Live.make({ scope, artifacts: [weekly] })

const column = (name: string, type: string) => ({ name, type, nullable: false, additivity: "additive", identity: null, origins: [], markings: [], currencyFrom: null, unitFrom: [], label: null })

const page = Schema.decodeUnknownSync(Page)({
  transform: "shop.weekly_sales",
  version: "0.2.0",
  engine: "duckdb",
  commits: "7",
  columns: [column("week", "date"), column("revenue", "decimal<2>")],
  grain: ["week"],
  rows: [{ rowId: "r1", values: { week: "2026-10-26", revenue: "12500.5" }, memberCount: "3" }],
  totalRows: "1",
  withheld: {},
  excluded: "0",
  complete: true,
  nextAfter: null,
})

test("the installed transforms are listed from the definitions, with what each reads", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(TransformsPageNoDeps, { scope })
    s.loaded("workspace", live)
      .expect(HtmlLocator.role("link", { name: /Weekly sales/ })).toHaveAttributes({ href: "/transforms/shop.weekly_sales" })
      .expect(Locator.text("shop.Order")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("checking a query asks the cell once and shows why it refused", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(TransformsPageNoDeps, { scope })
    s.loaded("workspace", live)
    s.send(TransformsMessage.UpdatedQuery({ sql: "SELECT nope" }))
    s.send(TransformsMessage.ClickedCheck()).keepPending(CheckQuery)
    s.send(TransformsMessage.ClickedCheck())
    expect(s.pending.map((run) => run.command.args)).toEqual([{ scope, sql: "SELECT nope" }])
    s.resolve(CheckQuery, TransformsMessage.SucceededCheckQuery({ result: { admitted: false, plan: null, diagnostics: [{ code: "sql.unknown_column", severity: "error", message: "No column nope.", span: null }] } }))
    expect(s.model.checking).toBe(false)
    expect(s.model.result?.diagnostics.map((finding) => finding.code)).toEqual(["sql.unknown_column"])
  }).pipe(Effect.scoped, Effect.runSync))

test("rows show their bucket in words and open a row's lineage", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(TransformPageNoDeps, { scope, route: AppRoute.Transform({ params: { id: "shop.weekly_sales" } }) })
    s.loaded("workspace", live)
      .loaded("rows", page)
      .expect(Locator.text("Week of 26 Oct 2026")).toExist()
      .expect(Locator.text("12,500.50")).toExist()
      .click(HtmlLocator.role("button", { name: "3 records" }))
      .expect(HtmlLocator.role("status", { name: "Reading lineage" })).toExist()
      .keepPending("lineage")
      .keepPending("plan")
  }).pipe(Effect.scoped, Effect.runSync))

test("the plan describes the picked node in words", () =>
  Effect.gen(function* () {
    const plan: TransformPlan = {
      transform: "shop.weekly_sales",
      version: "0.2.0",
      viewId: "v1",
      inputs: [{ alias: "o", objectType: "shop.Order", artifactId: "shop.Order.entity", version: "0.1.0" }],
      output: "totals",
      nodes: [
        { id: "orders", op: "scan", inputs: [], grain: [], columns: [] },
        { id: "totals", op: "aggregate", inputs: ["orders"], grain: ["week"], columns: [column("week", "date")] },
      ],
    }
    const s = yield* HtmlScene.make(TransformPageNoDeps, { scope, route: AppRoute.Transform({ params: { id: "shop.weekly_sales" } }) })
    s.loaded("workspace", live)
      .loaded("rows", page)
      .childEmit(Tabs, { _tag: "Selected", value: "plan", activationDirection: "none" })
      .loaded("plan", plan)
      .loaded("volumes", page)
      .expect(Locator.text("Totals of orders per week by week: revenue = sum of amount")).toExist()
      .click(HtmlLocator.role("button", { name: /orders/ }))
      .expect(Locator.text("Every shop.Order record")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))
