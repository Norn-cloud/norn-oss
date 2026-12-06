import { Archive, ArrowRight, CircleCheck, Clock, GitCompareArrows } from "lucide"

import type { Scope } from "#domain/Account"
import { formatConfidence, supersessionFactStatus, timeDeltaLabel, type SupersessionArtifactRef, type SupersessionChoice, type SupersessionConflict, type TriageBatch } from "#domain/ImportTriage"
import { EmptyState, Icon, Input, Panel, StatusChip } from "#ui"
import { readableTime } from "../../../lib/format.ts"
import { ImportsMessage, conflictDraftOf, type ImportsModel } from "./TriageState.ts"
import { DecisionControl, Digest, FactStatusChip, Mono, Segment, Segmented, Tag, type H } from "./TriageViews.ts"

export const CHOICES: readonly { readonly value: SupersessionChoice; readonly label: string; readonly detail: string }[] = [
  { value: "accept_newer", label: "Accept newer artifact (default)", detail: "Promotes the newer snapshot as the superseding correction while preserving the earlier artifact as immutable historical evidence." },
  { value: "keep_earlier", label: "Keep earlier artifact", detail: "Keeps the earlier snapshot authoritative and retains the newer artifact as superseded historical evidence." },
  { value: "keep_disputed", label: "Keep both quarantined (disputed)", detail: "Leaves this window held out of authoritative reads until further investigation." },
]

const RESOLVED_WORDS: Readonly<Record<SupersessionChoice, string>> = {
  accept_newer: "Accepted newer artifact as superseding correction",
  keep_earlier: "Kept earlier artifact as authoritative",
  keep_disputed: "Kept both artifacts quarantined as disputed",
}

interface Context {
  readonly scope: Scope
  readonly batch: TriageBatch
  readonly offered: readonly string[] | undefined
}

const Side = (h: H, side: "earlier" | "newer", artifact: SupersessionArtifactRef, delta: string) =>
  h.div.attr("data-artifact-side", side).class("flex flex-col gap-1 px-4 py-3 text-meta").children(
    h.div.class("flex flex-wrap items-center justify-between gap-2").children(
      h.span.class("text-muted-foreground").children(side === "earlier" ? "Earlier artifact (preserved)" : "Newer artifact (superseding)"),
      side === "earlier" ? Tag(h, "Immutable evidence") : StatusChip(h, "warning").children(delta),
    ),
    h.div.class("text-body text-foreground").children(h.bdi.children(artifact.label)),
    h.div.class("flex flex-wrap items-center gap-x-3 gap-y-1 text-muted-foreground tabular-nums").children(
      h.span.children(`Observed ${readableTime(artifact.observedAt)}`),
      Digest(h, "Blob", artifact.blobDigest),
      Digest(h, "Receipt", artifact.functionReceiptDigest, 10),
    ),
  )

const Card = (h: H, context: Context, model: ImportsModel, conflict: SupersessionConflict) => {
  const draft = conflictDraftOf(model, conflict)
  const changed = conflict.cells.filter((cell) => cell.changed)
  const shown = draft.allCells ? conflict.cells : changed
  const resolution = conflict.resolution
  const delta = timeDeltaLabel(conflict.earlier.observedAt, conflict.newer.observedAt)
  const status = supersessionFactStatus(conflict)
  const note = draft.note.trim()
  const threshold = context.batch.lowConfidenceThresholdBps
  return h.article.key(conflict.id).attr("data-supersession-card", conflict.id).children(
    Panel(h, {
      title: `Window ${conflict.windowLabel}`,
      icon: GitCompareArrows,
      action: [status === null ? StatusChip(h, "neutral").attr("data-supersession-status", "resolved").attr("title", "Conflict resolved through a governed action; affected rows remain subject to cell verification.").children("Conflict resolved") : FactStatusChip(h, status)],
      children: [
        h.div.class("divide-y divide-(--well-border)").children(
          h.div.class("flex flex-wrap items-center gap-x-3 gap-y-1.5 px-4 py-2.5 text-meta text-muted-foreground tabular-nums").children(
            StatusChip(h, "danger").class("font-mono").children(conflict.findingCode),
            Tag(h, conflict.scopeKey),
            h.span.class("inline-flex items-center gap-1").children(Icon(h, Clock, { class: "size-3.5" }), delta),
            h.span.children(`${changed.length} changed ${changed.length === 1 ? "cell" : "cells"}`),
          ),
          h.div.class("grid divide-y divide-(--well-border) sm:grid-cols-2 sm:divide-x sm:divide-y-0").children(Side(h, "earlier", conflict.earlier, delta), Side(h, "newer", conflict.newer, delta)),
          h.div.children(
            h.div.class("flex flex-wrap items-center justify-between gap-2 px-4 py-2 text-meta").children(
              h.span.class("text-muted-foreground").children("Cell differences"),
              Segmented(h, "Diff visibility").children(
                Segment(h, { pressed: !draft.allCells, onPress: ImportsMessage.ToggledAllCells({ conflictId: conflict.id, all: false }) }).key("changed").children(`Changed only (${changed.length})`),
                Segment(h, { pressed: draft.allCells, onPress: ImportsMessage.ToggledAllCells({ conflictId: conflict.id, all: true }) }).key("all").children(`All cells (${conflict.cells.length})`),
              ),
            ),
            h.div.class("overflow-x-auto").children(
              h.table.class("w-full border-collapse text-meta tabular-nums").children(
                h.thead.children(
                  h.tr.class("border-y border-(--well-border) text-muted-foreground").children(
                    h.th.class("px-4 py-2 text-start font-normal").children("Record"),
                    h.th.class("px-4 py-2 text-start font-normal").children("Field"),
                    h.th.class("px-4 py-2 text-start font-normal").children("Earlier value"),
                    h.th.class("px-4 py-2 text-start font-normal").children("Newer value"),
                    h.th.class("px-4 py-2 text-end font-normal").children("Confidence"),
                  ),
                ),
                h.tbody.class("divide-y divide-(--well-border)").children(
                  shown.map((cell) =>
                    h.tr.key(cell.id).attr("data-diff-cell", cell.id).attr("data-changed", cell.changed ? "true" : "false").class("hover:bg-(--well-hover)").children(
                      h.td.class("px-4 py-2 text-foreground").children(h.bdi.children(cell.entityLabel)),
                      h.td.class("px-4 py-2 text-muted-foreground").children(cell.fieldLabel),
                      h.td.class("px-4 py-2 font-mono").children(h.span.class("text-muted-foreground", cell.changed && "line-through").children(h.bdi.children(cell.earlierValue))),
                      h.td.class("px-4 py-2 font-mono").children(
                        h.span.class("inline-flex items-center gap-1.5").children(
                          cell.changed ? Icon(h, ArrowRight, { class: "size-3 text-muted-foreground rtl:rotate-180" }) : null,
                          h.span.class(cell.changed ? "text-foreground" : "text-muted-foreground").children(h.bdi.children(cell.newerValue)),
                          cell.hasFinding === true ? StatusChip(h, "danger").children("Finding") : null,
                        ),
                      ),
                      h.td.class("px-4 py-2 text-end font-mono text-muted-foreground").children(
                        cell.newerConfidenceBps !== null && cell.newerConfidenceBps < threshold ? StatusChip(h, "warning").attr("title", "Low extraction confidence").children(`${formatConfidence(cell.newerConfidenceBps)} low`) : formatConfidence(cell.newerConfidenceBps),
                      ),
                    ),
                  ),
                ),
              ),
            ),
          ),
          h.div.class("flex flex-col gap-3 px-4 py-3.5").children(
            resolution !== null
              ? h.div.attr("role", "status").attr("data-supersession-resolved", resolution.choice).class("flex flex-col gap-1.5 text-meta").children(
                  StatusChip(h, "success").children(RESOLVED_WORDS[resolution.choice]),
                  h.p.class("text-muted-foreground").children(
                    "Historical evidence preserved: immutable artifact ",
                    Mono(h).children(resolution.preservedHistoricalArtifactId),
                    " remains linked and readable.",
                    resolution.note === undefined ? "" : ` Rationale: “${resolution.note}”.`,
                  ),
                  h.div.class("flex flex-wrap items-center gap-2 text-muted-foreground tabular-nums").children(h.span.children(`commit ${resolution.receipt.receipt.commitSeq}`), Digest(h, "receipt", resolution.receipt.receipt.receiptHash)),
                )
              : h.div.class("flex flex-col gap-3").children(
                  h.fieldset.class("flex flex-col gap-1").children(
                    h.legend.class("mb-1.5 text-meta text-muted-foreground").children("Governed supersession decision"),
                    CHOICES.map((option) =>
                      h.label.key(option.value).class("flex cursor-pointer items-start gap-3 rounded-(--radius-row) px-3 py-2 text-meta hover:bg-(--well-hover) has-checked:bg-card has-checked:ring-1 has-checked:ring-(--panel-border) has-checked:ring-inset max-sm:min-h-[44px]").children(
                        h.input
                          .attr("type", "radio")
                          .attr("name", `supersession-${conflict.id}`)
                          .attr("value", option.value)
                          .checked(draft.choice === option.value)
                          .on("change", ImportsMessage.PickedSupersessionChoice({ conflictId: conflict.id, choice: option.value }))
                          .class("mt-1 size-3.5 shrink-0 accent-primary"),
                        h.span.class("flex flex-col gap-0.5").children(h.span.class("text-body text-foreground").children(option.label), h.span.class("text-muted-foreground").children(option.detail)),
                      ),
                    ),
                  ),
                  h.div.class("flex flex-wrap items-center gap-2").children(
                    h.div.class("min-w-56 flex-1").children(
                      Input(h, { value: draft.note, onUpdate: (text) => ImportsMessage.UpdatedSupersessionNote({ conflictId: conflict.id, text }) })
                        .attr("aria-label", `Supersession rationale for ${conflict.windowLabel}`)
                        .attr("placeholder", "Rationale note (optional, stored with the governed receipt)")
                        .attr("dir", "auto"),
                    ),
                    DecisionControl(h, {
                      scope: context.scope,
                      offered: context.offered,
                      actionId: context.batch.actions.resolveSupersession,
                      key: conflict.id,
                      input: {
                        batchId: context.batch.batchId,
                        conflictId: conflict.id,
                        choice: draft.choice,
                        earlierArtifactId: conflict.earlier.artifactId,
                        earlierBlobDigest: conflict.earlier.blobDigest,
                        newerArtifactId: conflict.newer.artifactId,
                        newerBlobDigest: conflict.newer.blobDigest,
                        preserveEarlierEvidence: true,
                        ...(note === "" ? {} : { note }),
                      },
                      label: "Resolve supersession",
                      busyLabel: "Committing…",
                      disabled: false,
                    }),
                  ),
                  h.p.class("flex items-center gap-1.5 text-meta text-muted-foreground").children(
                    Icon(h, Archive, { class: "size-3.5" }),
                    h.span.children("Earlier artifact ", Mono(h).children(`${conflict.earlier.blobDigest.slice(0, 14)}…`), " is never deleted and stays preserved as immutable historical evidence."),
                  ),
                ),
          ),
        ),
      ],
    }),
  )
}

export const SupersessionDiff = (h: H, context: Context, model: ImportsModel) =>
  context.batch.supersessions.length === 0
    ? Panel(h, {
        title: "Supersession conflicts",
        icon: GitCompareArrows,
        children: [EmptyState(h, { icon: CircleCheck, title: "No conflicts", description: "No overlapping artifacts or supersession conflicts in this batch." })],
      })
    : h.div.attr("aria-label", "Supersession conflicts").class("flex flex-col gap-4").children(context.batch.supersessions.map((conflict) => Card(h, context, model, conflict)))
