import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Cause, Option, Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { Rows3, ShieldAlert, ShieldCheck } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords, type CellError } from "#domain/Cell"
import { catalogOfModel, type Model } from "#domain/Model"
import { atLeast, summarize, type QuarantineState } from "#domain/Quarantine"
import { GetRecordedDefinitions } from "#queries/Model"
import { GetQuarantined, RetryRecords, type Quarantined } from "#queries/Records"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { EmptyState, KpiTile, PageHeader, Panel, ReadView, StatStrip, StatusChip } from "#ui"
import type { Concept } from "../../../lib/catalog.ts"
import { modelOf, recordedArgs } from "../../components/ModelRead.ts"
import { AppRoute } from "../../routes.ts"

export const DataLabMessage = UiSchema.TaggedEnum({
  ClickedRetry: {},
})

const stateOf = (result: AsyncResult.AsyncResult<Quarantined, CellError> | undefined): QuarantineState => {
  if (result === undefined || AsyncResult.isInitial(result)) return { kind: "pending" }
  if (AsyncResult.isFailure(result)) {
    return Option.match(Cause.findErrorOption(result.cause), {
      onNone: () => ({ kind: "not-read" as const, message: "The cell did not answer." }),
      onSome: (error) => (error._tag === "NotServed" ? { kind: "not-served" as const } : { kind: "not-read" as const, message: cellErrorWords(error) }),
    })
  }
  return { kind: "read", document: result.value }
}

const objectTypesOf = (model: Model): readonly Concept[] => catalogOfModel(model).concepts.filter(({ definition }) => definition === "object type")

export const DataLabPageNoDeps = Html.component({
  name: "DataLabPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({}),
  message: DataLabMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    recorded: { query: GetRecordedDefinitions, args: ({ queries }) => recordedArgs(queries.workspace) },
    quarantined: {
      queryMany: GetQuarantined,
      args: ({ queries }) => {
        if (!AsyncResult.isSuccess(queries.workspace) || queries.workspace.value._tag !== "Live") return []
        const live = queries.workspace.value
        return objectTypesOf(live).map(({ name }) => ({ scope: live.scope, objectType: name }))
      },
    },
  },
}).make({
  init: () => ({}),
  update: ($, message) =>
    DataLabMessage.match(message, {
      ClickedRetry: () => $.run(RetryWorkspace.make()).run(RetryRecords.make()),
    }),
  head: () => [Head.title("Data lab")],
  view: (h) =>
    h.section.attr("data-lab-page", "").class("mx-auto flex w-full max-w-6xl flex-col gap-6").children(
      PageHeader(h, {
        title: "Data lab",
        description: "What the cell holds back and why: every record in quarantine across the model, each one click from its findings, its corrections and its history as known at any commit.",
      }),
      ReadView(h, modelOf(h.queries.workspace, h.queries.recorded), {
        label: "Reading the model",
        onRetry: DataLabMessage.ClickedRetry(),
        describe: cellErrorWords,
        skeleton: "cards",
        success: (loaded) => {
          if (loaded._tag !== "Live") {
            return [
              Panel(h, {
                title: "Quarantine",
                icon: ShieldAlert,
                children: [
                  EmptyState(h, {
                    icon: ShieldAlert,
                    title: "No live cell",
                    description: "A recording keeps no quarantine. Connect a cell to see what it holds back.",
                  }),
                ],
              }),
            ]
          }
          const types = objectTypesOf(loaded)
          const byType = new Map(h.queries.quarantined.map(({ args, result }) => [args.objectType, result]))
          const entries = types.map((concept) => ({ concept, name: concept.name, title: concept.title, state: stateOf(byType.get(concept.name)) }))
          const summary = summarize(entries)
          const heldCount = summary.pending ? "—" : atLeast(summary, summary.held.length)
          const openCount = summary.pending ? "—" : atLeast(summary, summary.openFindings)
          const uncheckedPreview = summary.unchecked.slice(0, 3).join(", ")
          const uncheckedSub =
            summary.unchecked.length > 0
              ? `${summary.unchecked.length} not checked: ${uncheckedPreview}${summary.unchecked.length > 3 ? "…" : ""}`
              : summary.pending
                ? "Reading…"
                : "every type's quarantine was read"
          return [
            StatStrip(h).children(
              KpiTile(h, {
                icon: ShieldAlert,
                label: "Held back",
                value: heldCount,
                unit: summary.held.length === 1 ? "record" : "records",
                sub: summary.pending ? "Reading…" : `across ${summary.typesHolding} of ${types.length} types`,
                tone: summary.held.length > 0 ? "warning" : "neutral",
              }),
              KpiTile(h, {
                icon: Rows3,
                label: "Open findings",
                value: openCount,
                sub: summary.pending ? "Reading…" : "on the records held back",
                tone: summary.openFindings > 0 ? "danger" : "neutral",
              }),
              KpiTile(h, {
                icon: ShieldCheck,
                label: "Types checked",
                value: summary.pending ? "—" : summary.checked.toLocaleString("en"),
                unit: `of ${types.length}`,
                sub: uncheckedSub,
              }),
            ),
            h.div.class("grid gap-4 lg:grid-cols-[1.4fr_1fr]").children(
              Panel(h, {
                title: "In quarantine",
                icon: ShieldAlert,
                action: [summary.pending ? "Reading…" : atLeast(summary, summary.held.length)],
                children: [
                  summary.held.length === 0
                    ? EmptyState(h, {
                        icon: ShieldCheck,
                        title: summary.pending
                          ? "Reading the quarantine"
                          : summary.unchecked.length > 0
                            ? `None found in the ${summary.checked} types read`
                            : summary.bounded
                              ? "None found within the scan bound"
                              : "Nothing held back",
                        description: summary.pending
                          ? "The cell is listing what it holds back."
                          : summary.unchecked.length > 0
                            ? `${summary.unchecked.length} ${summary.unchecked.length === 1 ? "type was" : "types were"} not checked (see By type), so records there may still be held back.`
                            : summary.bounded
                              ? "Some types were scanned only in part, so records past the bound may still be held back."
                              : "The cell holds no record back in any type you may read.",
                      })
                    : h.ul.attr("aria-label", "Records in quarantine").class("divide-y divide-line").children(
                        summary.held.map((item) =>
                          h.li.key(`${item.objectType}/${item.id}`).children(
                            h.a
                              .attr("href", AppRoute.SourceRecord.href({ params: { concept: item.objectType, "*": item.id } }))
                              .class("flex min-h-11 items-center gap-3 px-4 py-2.5 text-body transition-colors hover:bg-well-hover")
                              .children(
                                h.div.class("min-w-0 flex-1").children(
                                  h.span.class("block truncate text-foreground").children(h.bdi.children(item.id)),
                                  h.span.class("block truncate text-meta text-muted-foreground").children(item.title),
                                ),
                                StatusChip(h, item.openFindings > 0 ? "danger" : "warning").children(
                                  item.openFindings > 0 ? `${item.openFindings} open ${item.openFindings === 1 ? "finding" : "findings"}` : "Held back",
                                ),
                              ),
                          ),
                        ),
                      ),
                ],
              }),
              Panel(h, {
                title: "By type",
                icon: Rows3,
                children: [
                  types.length === 0
                    ? EmptyState(h, { icon: Rows3, title: "No object types yet", description: "Install definitions to inspect quarantined records by type." })
                    : h.ul.attr("aria-label", "Quarantine by type").class("divide-y divide-line").children(
                        entries.map(({ concept, state }) => {
                          const count = state.kind === "read" ? state.document.items.length : 0
                          const approximate = state.kind === "read" && state.document.approximate
                          return h.li.key(concept.name).children(
                            h.a
                              .attr("href", AppRoute.Records.href({ params: { type: concept.name }, search: { population: "held_back" } }))
                              .class("flex min-h-11 items-center gap-3 px-4 py-2.5 text-body transition-colors hover:bg-well-hover")
                              .children(
                                h.span.class("min-w-0 flex-1 truncate text-foreground").children(concept.title),
                                state.kind === "pending"
                                  ? StatusChip(h, "neutral").children("Reading")
                                  : state.kind === "not-served"
                                    ? StatusChip(h, "neutral").children("Not checked: not served")
                                    : state.kind === "not-read"
                                      ? StatusChip(h, "danger").children("Not checked: refused or failed")
                                      : count > 0
                                        ? StatusChip(h, "warning").children(`${approximate ? "≥ " : ""}${count} held back`)
                                        : StatusChip(h, "success").children(approximate ? "None within the bound" : "Nothing held back"),
                              ),
                          )
                        }),
                      ),
                ],
              }),
            ),
          ]
        },
      }),
    ),
})

export const DataLabPage = DataLabPageNoDeps.pipe(
  Component.provide([GetWorkspace.layer, GetRecordedDefinitions.layer, GetQuarantined.layer, RetryWorkspace.layer, RetryRecords.layer]),
)
