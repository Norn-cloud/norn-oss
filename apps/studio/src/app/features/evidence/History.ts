import { Component, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { ChevronRight, History as HistoryIcon, PencilLine, Workflow, Wrench } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { changedProperties, versionValue, type ObjectHistory, type ObjectVersion, type WriterKind } from "#domain/Evidence"
import { dateTime, humanize } from "#domain/Words"
import { GetHistory, RetryEvidence } from "#queries/Evidence"
import { EmptyState, Icon, Panel, ReadView, type IconData } from "#ui"

const WriterKindSchema = Schema.Literals(["mapping", "action", "other"])

export const HistoryMessage = UiSchema.TaggedEnum({
  PickedWriter: { kind: Schema.NullOr(WriterKindSchema) },
  ToggledVersion: { version: Schema.Number },
  ClickedRetry: {},
})

const KIND: Readonly<Record<WriterKind, { readonly label: string; readonly icon: IconData }>> = {
  mapping: { label: "Imports", icon: Workflow },
  action: { label: "Actions", icon: PencilLine },
  other: { label: "Other", icon: Wrench },
}

const writerWords = (version: ObjectVersion): string => {
  const writer = version.writer
  switch (writer.kind) {
    case "mapping":
      return `Imported from ${humanize(writer.lineage.sourceRecordRef.system)}`
    case "action":
      return `${humanize(writer.actionId)} by ${writer.actor}`
    case "other":
      return "Written by the platform"
  }
}

const CHIP = "inline-flex h-7 items-center gap-1.5 rounded-full border px-2.5 text-meta max-sm:min-h-[44px] aria-pressed:border-foreground/20 aria-pressed:bg-foreground/5 aria-pressed:text-foreground border-line text-muted-foreground hover:text-foreground"

const Entry = <M>(h: Html.H<M>, history: ObjectHistory, index: number, open: boolean, toggle: M) => {
  const version = history.versions[index]
  if (version === undefined) return null
  const first = index === history.versions.length - 1 && !history.truncated
  const changed = first ? [] : changedProperties(history, index)
  const change = (property: string) => `${property.replaceAll("_", " ")} ${versionValue(history, index + 1, property)} → ${versionValue(history, index, property)}`
  const writer = version.writer
  return h.li.key(String(version.version)).attr("data-version", String(version.version)).children(
    h.button
      .attr("type", "button")
      .attr("aria-expanded", open ? "true" : "false")
      .on("click", toggle)
      .class("flex w-full items-start gap-2.5 px-3 py-2 text-start text-body outline-none hover:bg-well-hover focus-visible:outline-2 focus-visible:outline-ring max-sm:min-h-[44px]")
      .children(
        Icon(h, ChevronRight, { class: `mt-[3px] size-4 shrink-0 text-muted-foreground transition-transform ${open ? "rotate-90" : "rtl:rotate-180"}` }),
        Icon(h, KIND[writer.kind].icon, { class: "mt-[3px] size-4 shrink-0 text-muted-foreground" }),
        h.span.class("min-w-0 flex-1").children(
          h.span.class("block text-pretty").children(writerWords(version)),
          h.span.class("block text-meta text-pretty break-words text-muted-foreground").children(
            first ? "Created" : changed.length === 0 ? "No value changed" : `${change(changed[0] ?? "")}${changed.length > 1 ? ` and ${changed.length - 1} more` : ""}`,
          ),
        ),
        h.span.class("shrink-0 text-end text-meta text-muted-foreground").children(
          h.span.class("block tabular-nums").children(dateTime(version.logicalTime)),
          h.span.class("block tabular-nums").children(`commit ${version.commit}`),
        ),
      ),
    open
      ? h.div.class("space-y-2 px-3 pb-3 ps-13 text-body").children(
          changed.length === 0
            ? null
            : h.table.class("w-full text-body").children(
                h.tbody.children(
                  changed.map((property) =>
                    h.tr.key(property).children(
                      h.td.class("py-0.5 pe-3 text-muted-foreground").children(property.replaceAll("_", " ")),
                      h.td.class("py-0.5 pe-3 font-mono text-muted-foreground tabular-nums line-through").children(versionValue(history, index + 1, property)),
                      h.td.class("py-0.5 font-mono tabular-nums").children(versionValue(history, index, property)),
                    ),
                  ),
                ),
              ),
          h.dl.attr("aria-label", "Technical").class("grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-0.5 text-meta text-muted-foreground").children(
            h.dt.children("Version"),
            h.dd.class("font-mono").children(String(version.version)),
            writer.kind === "action" ? h.dt.children("Action") : null,
            writer.kind === "action" ? h.dd.class("font-mono break-words").children(writer.actionId) : null,
            writer.kind === "mapping" ? h.dt.children("Source record") : null,
            writer.kind === "mapping" ? h.dd.class("font-mono break-words").children(writer.lineage.sourceRecordRef.record) : null,
            writer.kind === "mapping" ? h.dt.children("Mapping") : null,
            writer.kind === "mapping" ? h.dd.class("font-mono break-words").children(writer.lineage.mappingPin.artifactId) : null,
          ),
        )
      : null,
  )
}

export const HistoryPanelNoDeps = Html.component({
  name: "HistoryPanel",
  props: Schema.Struct({ scope: Scope, objectType: Schema.String, objectId: Schema.String }),
  model: Schema.Struct({ only: Schema.NullOr(WriterKindSchema), open: Schema.Array(Schema.Number) }),
  message: HistoryMessage,
  queries: {
    history: { query: GetHistory, args: ({ props }) => ({ scope: props.scope, objectType: props.objectType, objectId: props.objectId }) },
  },
}).make({
  init: () => ({ only: null, open: [] }),
  update: ($, message) =>
    HistoryMessage.match(message, {
      PickedWriter: ({ kind }) => $.evolve({ only: kind }),
      ToggledVersion: ({ version }) => $.evolve({ open: (open) => (open.includes(version) ? open.filter((at) => at !== version) : [...open, version]) }),
      ClickedRetry: () => $.run(RetryEvidence.make()),
    }),
  view: (h, model) =>
    Panel(h, {
      title: "History",
      icon: HistoryIcon,
      action: ["By knowledge time"],
      children: [
        h.div.class("space-y-3 p-3").children(
          ReadView(h, h.queries.history, {
            label: "Reading the history",
            onRetry: HistoryMessage.ClickedRetry(),
            describe: (error) => (error._tag === "NotServed" ? "This cell does not serve record history yet." : cellErrorWords(error)),
            success: (history) => {
              if (history.versions.length === 0) return [EmptyState(h, { icon: HistoryIcon, title: "No version of this record is stored." })]
              const kinds = (["mapping", "action", "other"] as const).filter((kind) => history.versions.some((version) => version.writer.kind === kind))
              const chip = (kind: WriterKind | null, label: string, count: number) =>
                h.button.key(kind ?? "all").attr("type", "button").attr("aria-pressed", model.only === kind ? "true" : "false").on("click", HistoryMessage.PickedWriter({ kind })).class(CHIP).children(label, h.span.class("tabular-nums").children(String(count)))
              return [
                h.div.attr("role", "group").attr("aria-label", "Show").class("flex flex-wrap items-center gap-1.5").children(
                  chip(null, "All", history.versions.length),
                  kinds.map((kind) => chip(kind, KIND[kind].label, history.versions.filter((version) => version.writer.kind === kind).length)),
                  history.truncated ? h.span.class("text-meta text-muted-foreground").children(`in the newest ${history.versions.length} versions`) : null,
                ),
                h.ol.class("divide-y divide-line rounded-md border border-line bg-card").children(
                  history.versions.flatMap((version, index) =>
                    model.only === null || version.writer.kind === model.only ? [Entry(h, history, index, model.open.includes(version.version), HistoryMessage.ToggledVersion({ version: version.version }))] : [],
                  ),
                ),
                history.truncated ? h.p.class("text-meta text-muted-foreground").children("Older versions exist; these are the newest the cell lists.") : null,
              ]
            },
          }),
        ),
      ],
    }),
})

export const HistoryPanel = HistoryPanelNoDeps.pipe(Component.provide([GetHistory.layer, RetryEvidence.layer]))
