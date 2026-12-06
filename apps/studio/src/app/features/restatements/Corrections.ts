import { UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { History } from "lucide"

import { Scope } from "#domain/Account"
import { buckets, contribution, fraction, knownAfter, questionHeadline, restated, sameAnswer, shown, type Answer, type Bucket } from "#domain/Answer"
import { cellErrorWords } from "#domain/Cell"
import { day } from "#domain/Format"
import { cellText } from "#domain/SavedView"
import type { RecordedRestatement } from "#queries/Questions"
import { GetRecordsPreview, RetryRecords } from "#queries/Records"
import { Badge, Panel, ReadView, StatusChip, type Tone } from "#ui"
import { RESTATEMENT, RestatementActions } from "./ApproveRestatement.ts"

const readAt = (answer: Answer): string => `Read ${day(answer.nowMs)}, after ${knownAfter(answer)}`

const Reading = <M>(h: Html.H<M>, options: { readonly title: string; readonly when: string; readonly bucket: Bucket | undefined; readonly note?: string; readonly tone: "published" | "corrected" | "asOf" }) =>
  h.div
    .class(
      "flex flex-col gap-1 rounded-(--radius-well) border bg-card p-4",
      options.tone === "corrected" ? "border-(--chart-1)/40 shadow-control" : options.tone === "asOf" ? "border-dashed border-line" : "border-line",
    )
    .children(
      h.div.class("text-body").children(options.title),
      h.div.class("text-meta text-muted-foreground").children(options.when),
      options.bucket === undefined
        ? h.div.class("pt-2 text-muted-foreground").children("Not in this read.")
        : h.div.class("flex flex-col gap-1 pt-2").children(
            h.div.class("text-figure leading-none tracking-[-0.02em] tabular-nums", options.tone === "corrected" && "text-(--chart-1)").children(shown(options.bucket)),
            h.div.class("text-meta text-muted-foreground tabular-nums").children(fraction(options.bucket.totals), options.bucket.totals.length > 1 ? ` = ${options.bucket.value} exactly` : ""),
          ),
      options.note === undefined ? null : h.div.class("pt-2 text-meta text-muted-foreground").children(options.note),
    )

export const RestatementCard = <M>(h: Html.H<M>, recorded: RecordedRestatement) => {
  const published = buckets(recorded.question, recorded.declarations, recorded.answer)
  const after = buckets(recorded.question, recorded.declarations, recorded.corrected)
  const then = buckets(recorded.question, recorded.declarations, recorded.asOf.result)
  return h.section.attr("id", "corrections").class("scroll-mt-4").children(
    Panel(h, {
      title: `Corrections to ${questionHeadline(recorded.question).toLowerCase()}`,
      icon: History,
      action: [Badge(h).attr("title", "Documents the engine produced, replayed exactly. Not a live connection.").children("Recorded")],
      children: [
        h.div.class("flex flex-col gap-8 p-4").children(
          h.p.class("text-body text-muted-foreground").children("When a source record is corrected, the answer is recalculated. The answer published before the correction stays readable exactly as it was."),
          restated(published, after, then).map((change) =>
            h.div.key(change.key).class("flex flex-col gap-4").children(
              h.h3.class("text-body").children(change.label),
              h.div.class("grid gap-4 md:grid-cols-3").children(
                Reading(h, { title: "Published", when: readAt(recorded.answer), bucket: change.published, tone: "published" }),
                Reading(h, { title: "Corrected", when: readAt(recorded.corrected), bucket: change.corrected, tone: "corrected" }),
                Reading(h, {
                  title: `As known on ${day(recorded.asOf.knowledgeTimeMs)}`,
                  when: `Read again after the correction, at the earlier cutoff (${knownAfter(recorded.asOf.result)})`,
                  bucket: change.asOf,
                  tone: "asOf",
                  ...(change.asOf === undefined || change.published === undefined ? {} : { note: sameAnswer(change.asOf, change.published) ? "Exactly the published answer." : "Differs from the published answer." }),
                }),
              ),
              h.div.class("overflow-x-auto rounded-(--radius-well) border border-(--table-border)").children(
                h.table.class("w-full text-body").children(
                  h.thead.class("border-b border-(--table-border) text-meta text-muted-foreground").children(
                    h.tr.children(h.th.class("px-3 py-2 text-start font-normal").children("Corrected record"), h.th.class("px-3 py-2 text-end font-normal").children("Published"), h.th.class("px-3 py-2 text-end font-normal").children("Corrected")),
                  ),
                  h.tbody.class("divide-y divide-(--table-border)").children(
                    change.records.map((record) =>
                      h.tr.key(record.id).children(
                        h.td.class("px-3 py-2 font-mono text-meta").children(record.id),
                        h.td.class("px-3 py-2 text-end tabular-nums").children(record.published === undefined ? "not counted" : `${contribution(record.published.amounts)} (version ${record.published.version})`),
                        h.td.class("px-3 py-2 text-end tabular-nums").children(record.corrected === undefined ? "not counted" : `${contribution(record.corrected.amounts)} (version ${record.corrected.version})`),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ),
      ],
    }),
  )
}

const STATUS_TONE: Readonly<Record<string, Tone>> = { building: "neutral", ready: "info", approved: "accent", active: "success" }

const textOf = (values: Readonly<Record<string, unknown>> | null | undefined, key: string): string => (values === null || values === undefined ? "" : cellText(values[key]))

export const LiveCorrectionsMessage = UiSchema.TaggedEnum({ ClickedRetry: {} })

export const LiveCorrections = Html.component({
  name: "LiveCorrections",
  props: Schema.Struct({ scope: Scope }),
  model: Schema.Struct({}),
  message: LiveCorrectionsMessage,
  queries: { restatements: { query: GetRecordsPreview, args: ({ props }) => ({ scope: props.scope, objectType: RESTATEMENT, sort: "", filter: "", limit: 50 }) } },
}).make({
  init: () => ({}),
  update: ($, message) => LiveCorrectionsMessage.match(message, { ClickedRetry: () => $.run(RetryRecords.make()) }),
  view: (h) =>
    h.section.attr("id", "corrections").class("scroll-mt-4").children(
      AsyncResult.isSuccess(h.queries.restatements) && h.queries.restatements.value.records.length === 0
        ? null
        : Panel(h, {
            title: "Corrections",
            icon: History,
            children: [
              h.div.class("p-1.5").children(
                ReadView(h, h.queries.restatements, {
                  label: "Reading corrections",
                  onRetry: LiveCorrectionsMessage.ClickedRetry(),
                  describe: cellErrorWords,
                  skeleton: "lines",
                  success: (page) => [
                    h.ul.class("flex flex-col divide-y divide-line").children(
                      page.records.map((record) => {
                        const status = textOf(record.values, "status")
                        return h.li.key(record.id).attr("data-restatement", record.id).class("flex flex-wrap items-center gap-3 px-3 py-2.5 text-body").children(
                          h.span.class("font-mono text-meta").children(record.id),
                          StatusChip(h, STATUS_TONE[status] ?? "neutral").children(status === "" ? "Unknown" : status),
                          h.span.class("min-w-0 flex-1 truncate text-muted-foreground").children(textOf(record.values, "reason")),
                          status === "ready" ? RestatementActions(h, { key: record.id, props: { scope: h.props.scope, restatementId: record.id } }) : null,
                        )
                      }),
                    ),
                  ],
                }),
              ),
            ],
          }),
    ),
})
