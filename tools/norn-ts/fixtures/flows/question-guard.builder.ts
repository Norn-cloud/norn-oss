import { S, X, actionFn, catchTag, flow, perform, questionFn, route, succeed } from "../../src/builder/index.ts"

const question = "freshness.order_line_qty"
const CONVERT = actionFn(
  "constitution.melt.convert",
  S.record({ id: S.text(), input_fine_g: S.text(), output_fine_g: S.text() }),
)

const MELT = X.record({ id: X.lit("melt-7"), input_fine_g: X.lit("12"), output_fine_g: X.lit("10") })

export function questionGuard(variant?: "pin" | "status" | "unit") {
  const options = variant === "pin"
    ? { pinFields: ["artifactId", "version"] as const }
    : variant ? { params: S.record({ [variant]: S.text() }) } : undefined
  const checkStock = questionFn(question, options)
  const input = variant === "pin"
    ? X.record({ question: X.lit(question), pin: X.record({ artifactId: X.lit(question), version: X.lit("99") }) })
    : variant
      ? X.record({ question: X.lit(question), params: X.record({ [variant]: X.lit(variant === "status" ? "cancelled" : "g") }) })
      : X.record({ question: X.lit(question) })
  return flow({ id: "ops.question_guard", version: "1.0.0", title: "Guard a melt with a question" }, [
    catchTag(
      [
        {
          _tag: "Compose", name: "ans",
          schema: S.record({ status: S.text(["Answered"]), complete: S.boolean, queryPin: S.text() }),
          body: [
            perform("check_question", checkStock, input, { bind: "answer" }),
            { _tag: "Value", value: X.record({
              status: X.ref("answer", "status"),
              complete: X.ref("answer", "complete"),
              queryPin: X.ref("answer", "queryPin"),
            }) },
          ],
        },
        route(
          [{ when: X.and(X.eq(X.ref("ans", "status"), X.lit("Answered")), X.eq(X.ref("ans", "complete"), X.lit(true))), then: [
            perform("convert", CONVERT, X.record({ action: X.lit("constitution.melt.convert"), input: MELT })),
            succeed(X.record({ outcome: X.lit("converted"), queryPin: X.ref("ans", "queryPin") })),
          ] }],
          [succeed(X.record({ outcome: X.lit("withheld"), queryPin: X.ref("ans", "queryPin") }))],
        ),
      ],
      "StaleSource",
      [succeed(X.record({ outcome: X.lit("withheld_stale"), queryPin: X.lit("") }))],
    ),
  ])
}

export default questionGuard()
