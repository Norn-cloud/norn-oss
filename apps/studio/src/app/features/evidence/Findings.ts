import { Component, UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"
import { AsyncResult } from "effect/reactivity"
import { ShieldAlert, ShieldCheck } from "lucide"

import { Scope } from "#domain/Account"
import { cellErrorWords } from "#domain/Cell"
import { valueText, type FindingStatus, type QualityFinding } from "#domain/Evidence"
import type { Workspace } from "#domain/Workspace"
import { GetFindings, RetryEvidence } from "#queries/Evidence"
import { GetWorkspace } from "#queries/Workspace"
import { Panel, ReadView, StatusChip, type Tone } from "#ui"
import { catalogOf, lawHeadline, type Law } from "../../../lib/catalog.ts"

export const FindingsMessage = UiSchema.TaggedEnum({
  ClickedRetry: {},
})

const STATUS: Readonly<Record<FindingStatus, { readonly label: string; readonly tone: Tone }>> = {
  open: { label: "Open", tone: "danger" },
  acknowledged: { label: "Acknowledged", tone: "warning" },
  resolved: { label: "Resolved", tone: "success" },
  superseded: { label: "Superseded", tone: "neutral" },
}

const lawsOf = (workspace: AsyncResult.AsyncResult<Workspace, unknown>, objectType: string): readonly Law[] =>
  AsyncResult.isSuccess(workspace) && workspace.value._tag === "Live" ? (catalogOf(workspace.value.artifacts).byName.get(objectType)?.laws ?? []) : []

const headline = (finding: QualityFinding, laws: readonly Law[]): string => {
  const ref = finding.ruleRef
  const law = ref.kind === "law" ? laws.find(({ id }) => id === ref.lawId) : undefined
  return law !== undefined ? lawHeadline(law) : ref.kind === "invariant" ? "An invariant" : "A rule this record breaks"
}

const FindingCard = <M>(h: Html.H<M>, finding: QualityFinding, laws: readonly Law[]) => {
  const compared = Object.entries(finding.values ?? {})
  return h.article.key(finding.id).attr("data-finding", finding.id).class("space-y-1.5 rounded-(--radius-row) bg-card p-3 ring-1 ring-line").children(
    h.div.class("flex flex-wrap items-center gap-x-3 gap-y-1").children(
      StatusChip(h, STATUS[finding.status].tone).children(STATUS[finding.status].label),
      h.span.class("min-w-0 text-body text-pretty text-foreground").children(headline(finding, laws)),
      h.span.class("text-meta text-muted-foreground").children(`${finding.severity} · first seen `, h.time.attr("datetime", finding.firstSeen).children(finding.firstSeen)),
    ),
    h.p.class("text-body text-muted-foreground").children(finding.message),
    compared.length === 0
      ? null
      : h.div.attr("aria-label", "The values the law compared").class("flex flex-wrap items-center gap-1.5 pt-1 tabular-nums").children(
          compared.map(([path, value], index) =>
            h.span.key(path).class("contents").children(
              index === 0 ? null : h.span.class("text-meta text-muted-foreground").children(compared.length === 2 ? "≠" : "·"),
              h.span.class("inline-flex items-baseline gap-1 rounded-(--radius-chip) bg-muted px-2 py-0.5 text-meta").children(
                h.span.class("text-muted-foreground").children(path.replaceAll(".", " ").replaceAll("_", " ")),
                h.span.class(index === 0 && finding.status === "open" ? "text-destructive-text" : "text-foreground").children(valueText(value)),
              ),
            ),
          ),
        ),
  )
}

export const FindingsPanelNoDeps = Html.component({
  name: "FindingsPanel",
  props: Schema.Struct({ scope: Scope, objectType: Schema.String, objectId: Schema.String }),
  model: Schema.Struct({}),
  message: FindingsMessage,
  queries: {
    findings: { query: GetFindings, args: ({ props }) => ({ scope: props.scope, objectType: props.objectType, objectId: props.objectId }) },
    workspace: { query: GetWorkspace, args: ({ props }) => props.scope },
  },
}).make({
  init: () => ({}),
  update: ($, message) => FindingsMessage.match(message, { ClickedRetry: () => $.run(RetryEvidence.make()) }),
  view: (h) => {
    const read = h.queries.findings
    const quarantined = AsyncResult.isSuccess(read) && read.value.quarantined
    const laws = lawsOf(h.queries.workspace, h.props.objectType)
    return Panel(h, {
      title: "Findings",
      icon: quarantined ? ShieldAlert : ShieldCheck,
      action: quarantined ? [StatusChip(h, "warning").children("Held out of authoritative reads")] : [],
      children: [
        h.div.class("space-y-3 p-3").children(
          ReadView(h, read, {
            label: "Reading the findings",
            onRetry: FindingsMessage.ClickedRetry(),
            describe: (error) => (error._tag === "NotServed" ? "This cell does not serve findings yet." : cellErrorWords(error)),
            success: (document) => [
              document.findings.length === 0
                ? h.p.class("flex flex-wrap items-center gap-2 text-body").children(
                    StatusChip(h, "success").children("No findings"),
                    h.span.class("text-muted-foreground").children("Every law the cell checks held when this record was imported."),
                  )
                : null,
              document.quarantined
                ? h.p.class("text-body").children("This record is quarantined: an open finding keeps it out of answers and totals until a correction satisfies the law. Its source values stay readable here.")
                : null,
              h.div.class("space-y-3").children(document.findings.map((finding) => FindingCard(h, finding, laws))),
              document.evidence.length === 0
                ? null
                : h.div.class("space-y-1").children(
                    h.div.class("text-meta text-muted-foreground").children("Where its values were read"),
                    h.ul.class("flex flex-col gap-1 text-body").children(
                      document.evidence.map((ref) =>
                        h.li.key(`${ref.objectType}:${ref.id}`).children(h.a.attr("href", `/sources/${encodeURIComponent(ref.objectType)}/${encodeURIComponent(ref.id)}`).class("underline-offset-4 hover:underline").children(`${ref.objectType} · ${ref.id}`)),
                      ),
                    ),
                  ),
            ],
          }),
        ),
      ],
    })
  },
})

export const FindingsPanel = FindingsPanelNoDeps.pipe(Component.provide([GetFindings.layer, GetWorkspace.layer, RetryEvidence.layer]))
