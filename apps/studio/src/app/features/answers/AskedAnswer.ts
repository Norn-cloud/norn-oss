import { UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Sigma } from "lucide"

import { Scope } from "#domain/Account"
import { Declarations, Question, buckets, figure, groupQuestion, questionPeriod, unitGroups } from "#domain/Answer"
import { plural } from "#domain/Format"
import { EvaluateQuestion } from "#queries/Questions"
import { EmptyState, ReadWaiting } from "#ui"
import { NoAnswer } from "./AnswerParts.ts"
import { AnswerView, answerProps } from "./AnswerView.ts"

const Total = Schema.Struct({ label: Schema.String, value: Schema.String })

export const AskedAnswerProps = Schema.Struct({
  scope: Scope,
  question: Question,
  title: Schema.String,
  unit: Schema.NullOr(Schema.String),
  declarations: Declarations,
  heading: Schema.Literals(["h2", "h3", "none"]),
  total: Schema.NullOr(Total),
  placeholder: Schema.NullOr(Schema.Struct({ label: Schema.String, value: Schema.String, note: Schema.String })),
})
export type AskedAnswerProps = typeof AskedAnswerProps.Type

export const AskedAnswer = Html.component({
  name: "AskedAnswer",
  props: AskedAnswerProps,
  model: Schema.Struct({}),
  message: Schema.Never,
  queries: { evaluation: { query: EvaluateQuestion, args: ({ props }) => ({ scope: props.scope, question: props.question }) } },
}).make({
  init: () => ({}),
  update: ($) => $.model,
  view: (h) => {
    const props = h.props
    return h.div.attr("data-asked", props.question.name).class("contents").children(
      AsyncResult.match(h.queries.evaluation, {
        onInitial: () =>
          props.placeholder === null
            ? ReadWaiting(h, "Answering question", "cards")
            : h.div.attr("data-answer-total", "").class("rounded-(--radius-panel) border border-(--panel-border) bg-card p-5 shadow-(--panel-shadow) sm:p-7").children(
                h.div.class("text-meta text-muted-foreground").children(props.placeholder.label),
                h.div.class("pt-2 text-figure leading-none tracking-[-0.045em] tabular-nums").children(props.placeholder.value),
                h.div.class("pt-3 text-meta text-muted-foreground").children(props.placeholder.note),
              ),
        onFailure: () => h.p.attr("role", "alert").class("text-body text-destructive-text").children("The cell did not answer."),
        onSuccess: ({ value: evaluation }) =>
          evaluation._tag === "Answered"
            ? AnswerView(h, {
                key: "answer",
                props: answerProps({ scope: props.scope, question: props.question, answer: evaluation.answer, declarations: props.declarations, origin: "live", title: props.title, unit: props.unit, heading: props.heading, total: props.total }),
              })
            : NoAnswer(h, evaluation),
      }),
    )
  },
})

export const UnitGroupsMessage = UiSchema.TaggedEnum({ ClickedGroup: { key: Schema.String } })

const totalsQuestion = (asked: Question, sources: readonly string[]): Question => ({ ...asked, groupBy: sources.map((property) => ({ path: { property } })) })

export const UnitGroups = Html.component({
  name: "UnitGroups",
  props: Schema.Struct({ scope: Scope, asked: Question, grain: Schema.String, sources: Schema.Array(Schema.String), title: Schema.String, declarations: Declarations }),
  model: Schema.Struct({ picked: Schema.NullOr(Schema.String) }),
  message: UnitGroupsMessage,
  queries: { totals: { query: EvaluateQuestion, args: ({ props }) => ({ scope: props.scope, question: totalsQuestion(props.asked, props.sources) }) } },
}).make({
  init: () => ({ picked: null }),
  update: ($, message) => UnitGroupsMessage.match(message, { ClickedGroup: ({ key }) => $.evolve({ picked: (picked) => (picked === key ? null : key) }) }),
  view: (h, model) => {
    const props = h.props
    const totals = totalsQuestion(props.asked, props.sources)
    return h.div.class("flex flex-col gap-4").children(
      AsyncResult.match(h.queries.totals, {
        onInitial: () => ReadWaiting(h, "Reading metric totals", "cards"),
        onFailure: () => h.p.attr("role", "alert").class("text-body text-destructive-text").children("The cell did not answer."),
        onSuccess: ({ value: evaluation }) => {
          if (evaluation._tag !== "Answered") return NoAnswer(h, evaluation)
          const groups = unitGroups(props.sources, buckets(totals, { metrics: [], objectType: props.declarations.objectType }, evaluation.answer))
          const open = groups.length === 1 ? groups[0] : groups.find(({ key }) => key === model.picked)
          return h.div.class("flex flex-col gap-4").children(
            groups.length === 0 ? EmptyState(h, { icon: Sigma, title: "No records in this window match." }) : null,
            groups.length < 2
              ? null
              : h.div.class("flex flex-col gap-2").children(
                  h.p.class("text-meta text-muted-foreground").children(`In ${groups.length} units, ${questionPeriod(totals)}; most records first. Choose one to see it per ${props.grain}.`),
                  h.div.class("overflow-x-auto rounded-(--radius-well) border border-(--table-border) bg-card").children(
                    h.table.class("w-full text-body").children(
                      h.thead.class("border-b border-(--table-border) text-meta text-muted-foreground").children(
                        h.tr.children(h.th.class("px-3 py-2 text-start font-normal").children("Unit"), h.th.class("px-3 py-2 text-end font-normal").children(props.title), h.th.class("px-3 py-2 text-end font-normal").children("Records")),
                      ),
                      h.tbody.class("divide-y divide-(--table-border)").children(
                        groups.map((group) =>
                          h.tr.key(group.key).attr("data-state", open?.key === group.key ? "selected" : "idle").class("data-[state=selected]:bg-(--chart-1)/8").children(
                            h.td.class("px-3 py-2").children(
                              h.button
                                .attr("type", "button")
                                .attr("aria-pressed", open?.key === group.key ? "true" : "false")
                                .on("click", UnitGroupsMessage.ClickedGroup({ key: group.key }))
                                .class("underline-offset-4 outline-none hover:underline focus-visible:outline-2 focus-visible:outline-ring")
                                .children(group.unit ?? "No unit"),
                            ),
                            h.td.class("px-3 py-2 text-end tabular-nums").children(figure(group.bucket, group.unit)),
                            h.td.class("px-3 py-2 text-end tabular-nums").children(group.bucket.members.length.toLocaleString("en")),
                          ),
                        ),
                      ),
                    ),
                  ),
                ),
            open === undefined
              ? null
              : AskedAnswer(h, {
                  key: open.key,
                  props: {
                    scope: props.scope,
                    question: groupQuestion(props.asked, props.sources, open),
                    title: props.title,
                    unit: open.unit,
                    declarations: props.declarations,
                    heading: "none",
                    total: { label: `Total, ${questionPeriod(totals)}`, value: figure(open.bucket, open.unit) },
                    placeholder: groups.length === 1 ? { label: `Total, ${questionPeriod(totals)}`, value: figure(open.bucket, open.unit), note: `${plural(open.bucket.members.length, "record")} · reading each ${props.grain}…` } : null,
                  },
                }),
          )
        },
      }),
    )
  },
})
