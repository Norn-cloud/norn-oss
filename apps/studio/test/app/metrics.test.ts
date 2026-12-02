import { expect, test } from "bun:test"
import { readFileSync, readdirSync } from "node:fs"
import { HtmlLocator, HtmlScene } from "@effect/ui/html/testing"
import { Locator } from "@effect/ui/testing"
import { Effect, Schema } from "effect"

import { Answer, Declarations, HistoricalAnswer, Question, buckets, chartFrame, figure, questionHeadline } from "../../src/app/domain/Answer.ts"
import { AnswerView, answerProps } from "../../src/app/features/answers/AnswerView.ts"
import { Workspace } from "../../src/app/domain/Workspace.ts"
import { MetricsPageNoDeps } from "../../src/app/pages/metrics/MetricsPage.ts"
import { parseExactJson } from "../../../../packages/norn-sdk/src/exact-json.ts"

const answers = new URL("../../../../fixtures/demo/answers/", import.meta.url).pathname
const recording = (kind: string): unknown => {
  const [name] = readdirSync(answers).filter((file) => file.endsWith(`.${kind}`) && !file.slice(0, -kind.length - 1).includes("."))
  return parseExactJson(readFileSync(`${answers}${name ?? ""}`, "utf8"))
}

const question = Schema.decodeUnknownSync(Question)(recording("question.json"))
const answer = Schema.decodeUnknownSync(Answer)(recording("k1.answer.json"))
const declarations = Schema.decodeUnknownSync(Declarations)({ metrics: recording("metrics.json"), objectType: recording("object-type.json") })

test("a recorded ratio keeps the server's exact digits, leads with its latest week and opens its records", () =>
  Effect.gen(function* () {
    const rows = buckets(question, declarations, answer)
    const lead = rows.at(-1)
    expect(rows[0]?.totals).toEqual(["237.501 g", "242.426 g"])
    expect(figure(rows[0] ?? { value: "", totals: [], suppressed: true })).toBe("97.97%")
    expect(chartFrame(rows)?.unit).toBe("%")
    const s = yield* HtmlScene.make(AnswerView, answerProps({ scope: null, question, answer, declarations, origin: "recorded", title: "Ratio" }))
    s.expect(Locator.text("Recorded snapshot")).toExist()
      .expect(Locator.text(lead === undefined ? "" : figure(lead))).toExist()
      .click(HtmlLocator.role("button", { name: lead === undefined ? "" : figure(lead) }))
      .expectHandled()
  }).pipe(Effect.scoped, Effect.runSync))

test("with no cell, Metrics shows the recorded answer and the corrections it went through", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(MetricsPageNoDeps, { scope: null })
    s.loaded("workspace", Workspace.cases.Recorded.make({}))
      .loaded("recorded", { question, answer, declarations })
      .loaded("restatement", {
        question,
        declarations,
        answer,
        corrected: Schema.decodeUnknownSync(Answer)(recording("k2.answer.json")),
        asOf: Schema.decodeUnknownSync(HistoricalAnswer)(recording("k1-as-of.answer.json")),
      })
      .expect(Locator.text(`Corrections to ${questionHeadline(question).toLowerCase()}`)).toExist()
      .expect(HtmlLocator.role("link", { name: "Explore a metric" })).toHaveAttributes({ href: "/metrics/new" })
      .expect(Locator.text("Published")).toExist()
      .expect(Locator.text("Corrected")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))
