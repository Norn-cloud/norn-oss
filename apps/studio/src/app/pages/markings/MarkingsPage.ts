import { Component, Head, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { Fingerprint, ReceiptText } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { carriersOf, markingsOf, projectionWords, revealRoles, type MarkedFact, type MarkingCatalog } from "#domain/Markings"
import { catalogOfModel, type Model } from "#domain/Model"
import { GetRecordedDefinitions } from "#queries/Model"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"
import { Badge, DataTable, EmptyState, PageHeader, Panel, ReadView } from "#ui"
import { modelOf, recordedArgs } from "../../components/ModelRead.ts"
import { MarkingChip } from "../../features/markings/MarkingChips.ts"
import { AppRoute } from "../../routes.ts"

export const MarkingsMessage = UiSchema.TaggedEnum({
  ClickedRetry: {},
})

interface MarkingRow {
  readonly id: string
  readonly facts: readonly MarkedFact[]
}

const rowsOf = (model: Model): { readonly catalog: MarkingCatalog; readonly rows: readonly MarkingRow[] } => {
  const catalog = markingsOf(model.artifacts)
  const carriers = carriersOf(catalogOfModel(model).concepts)
  const ids = [...new Set([...catalog.declared.keys(), ...carriers.keys()])]
  return { catalog, rows: ids.map((id) => ({ id, facts: carriers.get(id) ?? [] })) }
}

const Markings = <M>(h: Html.H<M>, model: Model) => {
  const { catalog, rows } = rowsOf(model)
  if (rows.length === 0) {
    return h.div.class("rounded-(--radius-well) border border-line bg-card").children(
      EmptyState(h, { icon: Fingerprint, title: "No markings declared", description: "No fact in this workspace carries a marking, so every value is shown as stored to whoever may read it." }),
    )
  }
  return DataTable<M, MarkingRow>(h, {
    label: "Markings",
    rows,
    rowKey: (row) => row.id,
    rowHeight: 72,
    columns: [
      {
        id: "marking",
        header: "Marking",
        cell: (row) =>
          h.div.attr("data-marking-row", row.id).class("flex flex-col items-start gap-1").children(
            MarkingChip(h, row.id, catalog),
            h.span.class("truncate font-mono text-meta text-muted-foreground").children(`${row.id}${catalog.declared.get(row.id)?.severity === undefined ? "" : ` · ${catalog.declared.get(row.id)?.severity ?? ""}`}`),
          ),
      },
      { id: "shown", header: "Shown to others as", cell: (row) => h.span.class("whitespace-normal").children(projectionWords(catalog.declared.get(row.id))) },
      {
        id: "carried",
        header: "Carried by",
        hideBelow: "sm",
        cell: (row) =>
          row.facts.length === 0
            ? h.span.class("text-muted-foreground").children("No fact carries it yet")
            : h.ul.class("flex flex-col gap-0.5").children(
                row.facts.map((fact) =>
                  h.li.key(`${fact.type}.${fact.field}`).class("truncate").children(
                    h.a.attr("href", AppRoute.Records.href({ params: { type: fact.type } })).class("underline-offset-4 hover:underline").children(fact.typeTitle),
                    h.span.class("text-muted-foreground").children(` · ${fact.label}`),
                  ),
                ),
              ),
      },
      {
        id: "reveal",
        header: "May reveal",
        hideBelow: "md",
        cell: (row) => {
          const roles = revealRoles(catalog, row.id)
          return roles.length === 0
            ? h.span.class("text-muted-foreground").children("No role: nobody may reveal it")
            : h.span.class("inline-flex flex-wrap gap-1").children(roles.map((role) => Badge(h, "info").key(role).children(role)))
        },
      },
    ],
  })
}

export const MarkingsPageNoDeps = Html.component({
  name: "MarkingsPage",
  props: Schema.Struct({ scope: Schema.NullOr(Scope) }),
  model: Schema.Struct({}),
  message: MarkingsMessage,
  queries: {
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
    recorded: { query: GetRecordedDefinitions, args: ({ queries }) => recordedArgs(queries.workspace) },
  },
}).make({
  init: () => ({}),
  update: ($, message) =>
    MarkingsMessage.match(message, {
      ClickedRetry: () => $.run(RetryWorkspace.make()),
    }),
  head: () => [Head.title("Markings")],
  view: (h) =>
    h.section.class("flex flex-col gap-6").children(
      PageHeader(h, {
        title: "Markings",
        description: "Personal and sensitive data, as this workspace declares it: how each marking is shown to someone who may not see it, which facts carry it, and who may reveal it. Every reveal is recorded as a receipt before the value is shown.",
      }),
      ReadView(h, modelOf(h.queries.workspace, h.queries.recorded), {
        label: "Reading markings",
        onRetry: MarkingsMessage.ClickedRetry(),
        describe: cellErrorWords,
        skeleton: "table",
        success: (model) => [Markings(h, model)],
      }),
      Panel(h, {
        title: "Reveal receipts",
        icon: ReceiptText,
        children: [
          h.p.class("px-4 py-3 text-body text-muted-foreground").children(
            "A reveal asks the cell, which writes a ledger receipt (who, which fact, when and why) before it answers; the receipt number shows beside the revealed value. A list of every reveal in this workspace is not served by the cell yet.",
          ),
        ],
      }),
    ),
})

export const MarkingsPage = MarkingsPageNoDeps.pipe(Component.provide([GetWorkspace.layer, GetRecordedDefinitions.layer, RetryWorkspace.layer]))
