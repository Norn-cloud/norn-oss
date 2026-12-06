import { AsyncResult } from "effect/reactivity"
import { ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Eye, EyeOff, FileSearch, ListChecks, ListFilter, LockKeyhole, MessageSquare, RotateCcw, ZoomIn, ZoomOut } from "lucide"

import type { Scope } from "#domain/Account"
import {
  effectiveRowStatus,
  fieldEditKey,
  formatConfidence,
  formatTemporal,
  isFieldWithheld,
  isLowConfidence,
  mediaSourceOf,
  openFindingsOf,
  partitionRows,
  percentOf,
  promotionInput,
  resolveRowEntity,
  rowBasisKey,
  type AliasResolution,
  type CandidateRow,
  type ExtractedField,
  type RowFilter,
  type StagedArtifact,
  type TriageBatch,
} from "#domain/ImportTriage"
import { EmptyState, Icon, IconButton, Panel, Select, StatusChip, type IconData } from "#ui"
import { ImportsMessage, ZOOM, type ImportsModel } from "./TriageState.ts"
import { DecisionControl, Digest, FactStatusChip, Mono, Segment, Segmented, Tag, type H } from "./TriageViews.ts"

interface Context {
  readonly scope: Scope
  readonly batch: TriageBatch
  readonly offered: readonly string[] | undefined
  readonly resolved: ReadonlyMap<string, AliasResolution>
  readonly media: AsyncResult.AsyncResult<string, unknown>
}

type BoxStatus = "violation" | "low_confidence" | "clean"

const BOX_TONE: Readonly<Record<BoxStatus, string>> = {
  violation: "border-tone-red bg-tone-red/12",
  low_confidence: "border-tone-amber bg-tone-amber/15",
  clean: "border-tone-green/70 bg-tone-green/8",
}

export const activeArtifactOf = (model: ImportsModel, batch: TriageBatch): StagedArtifact | undefined =>
  batch.artifacts.find((artifact) => artifact.id === model.artifactId) ?? batch.artifacts[0]

const fieldFinding = (row: CandidateRow, field: ExtractedField) =>
  openFindingsOf(row).find((finding) => finding.fieldName === field.name || field.findingIds.includes(finding.id))

const boxStatus = (row: CandidateRow, field: ExtractedField, threshold: number): BoxStatus =>
  fieldFinding(row, field) !== undefined || (openFindingsOf(row).length > 0 && field.findingIds.length > 0) ? "violation" : isLowConfidence(field.confidenceBps, threshold) ? "low_confidence" : "clean"

export const filterRows = (rows: readonly CandidateRow[], filter: RowFilter, threshold: number, resolved: ReadonlyMap<string, AliasResolution>): readonly CandidateRow[] =>
  rows.filter((row) => {
    const status = effectiveRowStatus(row)
    switch (filter) {
      case "all":
        return true
      case "verified":
        return status === "verified_fact"
      case "violations":
        return status === "quarantined"
      case "low_confidence":
        return row.fields.some((field) => isLowConfidence(field.confidenceBps, threshold))
      case "clean":
        return status === "imported_unverified" && resolveRowEntity(row, resolved).kind === "resolved"
    }
  })

export const viewerKey = (key: string, zoom: number): ImportsMessage | undefined => {
  if (key === "+" || key === "=" || key === "-" || key === "0") return ImportsMessage.PressedViewerKey({ key })
  if (zoom > 100 && (key === "ArrowUp" || key === "ArrowDown" || key === "ArrowLeft" || key === "ArrowRight")) return ImportsMessage.PressedViewerKey({ key })
  return undefined
}

const ToolButton = (h: H, icon: IconData, label: string, onPress: ImportsMessage, disabled = false) => IconButton(h, { icon, label, onPress, variant: "outline", size: "sm", disabled })

const Viewer = (h: H, context: Context, model: ImportsModel, artifact: StagedArtifact, rows: readonly CandidateRow[]) => {
  const source = mediaSourceOf(artifact.documentUri)
  const broken = model.brokenMedia.includes(artifact.documentUri)
  const threshold = context.batch.lowConfidenceThresholdBps
  const failed = h.div.attr("role", "alert").attr("data-media-error", "").class("flex h-64 flex-col items-center justify-center gap-1.5 px-4 text-center text-meta text-muted-foreground").children(
    Icon(h, FileSearch, { class: "size-5" }),
    h.span.class("text-body text-foreground").children("Source artifact image could not be loaded"),
    h.span.children("Bounding-box overlays are hidden until the artifact image loads cleanly."),
  )
  const body =
    source.kind === "rejected"
      ? h.div.attr("role", "alert").attr("data-media-rejected", "").class("flex h-64 flex-col items-center justify-center gap-1.5 px-4 text-center text-meta text-muted-foreground").children(
          Icon(h, LockKeyhole, { class: "size-5" }),
          h.span.class("text-body text-foreground").children("Artifact media blocked"),
          h.span.children(source.reason),
        )
      : broken || AsyncResult.isFailure(context.media)
        ? failed
        : AsyncResult.isSuccess(context.media)
          ? h.div
              .attr("data-pan-offset", `${model.panX},${model.panY}`)
              .class("relative mx-auto origin-top-left transition-transform duration-150 motion-reduce:transition-none")
              .style({ transform: `translate(${model.panX}px, ${model.panY}px) scale(${model.zoom / 100})` })
              .children(
                h.img
                  .attr("src", context.media.value)
                  .attr("alt", `Captured source artifact ${artifact.label}`)
                  .attr("draggable", "false")
                  .on("error", ImportsMessage.FailedArtifactImage({ uri: artifact.documentUri }))
                  .class("block w-full rounded-sm bg-card ring-1 ring-line"),
                model.showBoxes
                  ? rows.flatMap((row) =>
                      row.fields.flatMap((field) => {
                        const box = field.box
                        if (box === null) return []
                        const status = boxStatus(row, field, threshold)
                        const active = model.focusedField === field.id || (model.focusedField === null && model.focusedRow === row.id)
                        return [
                          h.button
                            .key(`${row.id}:${field.id}`)
                            .attr("type", "button")
                            .attr("data-bbox-field", field.id)
                            .attr("data-bbox-status", status)
                            .attr("aria-label", `Inspect ${row.entityLabel} · ${field.label}`)
                            .on("click", ImportsMessage.ClickedBox({ rowId: row.id, fieldId: field.id }))
                            .class("absolute rounded-xs border-[1.5px] outline-none focus-visible:ring-2 focus-visible:ring-ring", BOX_TONE[status], active && "ring-2 ring-foreground/80 ring-offset-1 ring-offset-background")
                            .style({ left: percentOf(box.x), top: percentOf(box.y), width: percentOf(box.w), height: percentOf(box.h) }),
                        ]
                      }),
                    )
                  : null,
              )
          : h.div.attr("role", "status").class("flex h-64 items-center justify-center text-meta text-muted-foreground").children("Loading source artifact…")
  return h.div
    .attr("tabindex", "0")
    .attr("role", "region")
    .attr("aria-label", "Source artifact viewer")
    .on("keydown", ({ key, editable }) => (editable ? undefined : viewerKey(key, model.zoom)), { preventDefault: true })
    .on("pointerdown", ({ x, y }) => (model.zoom > 100 ? ImportsMessage.PressedViewer({ x, y }) : undefined))
    .on("pointermove", ({ x, y }) => (model.drag === null ? undefined : ImportsMessage.MovedViewerPointer({ x, y })))
    .on("pointerup", ImportsMessage.ReleasedViewer())
    .on("pointercancel", ImportsMessage.ReleasedViewer())
    .class("relative min-h-72 overflow-hidden p-3 outline-none select-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset", model.zoom > 100 && "cursor-grab active:cursor-grabbing")
    .children(body)
}

const ArtifactPane = (h: H, context: Context, model: ImportsModel, artifact: StagedArtifact | undefined, rows: readonly CandidateRow[]) =>
  h.div.attr("data-pane", "artifact").class("flex min-w-0 flex-col gap-4").children(
    Panel(h, {
      title: "Source artifact",
      icon: FileSearch,
      action: artifact === undefined ? [] : [Tag(h, artifact.sourceChannel)],
      children: [
        h.div.class("flex flex-wrap items-center justify-between gap-2 border-b border-(--well-border) px-3 py-2").children(
          h.div.class("min-w-0 basis-52").children(
            context.batch.artifacts.length > 1
              ? Select(h, {
                  label: "Source artifact",
                  open: model.artifactSelectOpen,
                  value: artifact?.id ?? null,
                  items: context.batch.artifacts.map((item) => ({ value: item.id, label: item.label })),
                  onRequestOpen: ImportsMessage.RequestedOpenArtifactSelect(),
                  onRequestClose: ImportsMessage.RequestedCloseArtifactSelect(),
                  onPick: (artifactId) => ImportsMessage.PickedArtifact({ artifactId }),
                })
              : h.span.class("truncate text-body text-foreground").children(artifact?.label ?? "Source artifact"),
          ),
          h.div.attr("role", "toolbar").attr("aria-label", "Artifact zoom and pan controls").class("flex flex-wrap items-center gap-1").children(
            ToolButton(h, ZoomOut, "Zoom out", ImportsMessage.ClickedZoomOut(), model.zoom <= ZOOM.min),
            h.span.attr("data-zoom-level", "").class("w-11 text-center font-mono text-meta text-muted-foreground tabular-nums").children(`${model.zoom}%`),
            ToolButton(h, ZoomIn, "Zoom in", ImportsMessage.ClickedZoomIn(), model.zoom >= ZOOM.max),
            model.zoom > 100
              ? h.span.attr("role", "group").attr("aria-label", "Pan artifact").class("inline-flex items-center gap-0.5").children(
                  ToolButton(h, ArrowLeft, "Pan left", ImportsMessage.ClickedPan({ dx: ZOOM.pan, dy: 0 })),
                  ToolButton(h, ArrowUp, "Pan up", ImportsMessage.ClickedPan({ dx: 0, dy: ZOOM.pan })),
                  ToolButton(h, ArrowDown, "Pan down", ImportsMessage.ClickedPan({ dx: 0, dy: -ZOOM.pan })),
                  ToolButton(h, ArrowRight, "Pan right", ImportsMessage.ClickedPan({ dx: -ZOOM.pan, dy: 0 })),
                )
              : null,
            ToolButton(h, RotateCcw, "Reset zoom", ImportsMessage.ClickedFit()),
            ToolButton(h, model.showBoxes ? Eye : EyeOff, model.showBoxes ? "Hide extraction boxes" : "Show extraction boxes", ImportsMessage.ToggledBoxes()),
          ),
        ),
        artifact === undefined
          ? EmptyState(h, { icon: FileSearch, title: "No staged artifact", description: "This batch carries no source artifact." })
          : h.div.class("divide-y divide-(--well-border)").children(
              h.div.class("flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2 text-meta text-muted-foreground").children(
                Digest(h, "Blob", artifact.blobDigest),
                Digest(h, "Receipt", artifact.functionReceiptDigest),
                h.span.class("tabular-nums").children(`Observed ${formatTemporal(artifact.observedAt)}`),
                Mono(h).children(`${artifact.extractor} ${artifact.extractorVersion}${artifact.promptDigest === undefined ? "" : ` · prompt ${artifact.promptDigest.slice(0, 10)}…`}`),
                artifact.markings.map((marking) => Tag(h, marking).key(marking)),
              ),
              Viewer(h, context, model, artifact, rows),
            ),
      ],
    }),
    Panel(h, {
      title: "Surrounding source context",
      icon: MessageSquare,
      action: [`${artifact?.contextMessages.length ?? 0} entries`],
      children: [
        h.ol.attr("aria-label", "Surrounding source messages").class("max-h-56 divide-y divide-(--well-border) overflow-y-auto").children(
          (artifact?.contextMessages ?? []).map((message) => {
            const alias = message.aliasId === undefined || message.aliasId === null ? undefined : context.resolved.get(message.aliasId)
            const hasAlias = message.aliasId !== undefined && message.aliasId !== null
            return h.li.key(message.id).attr("data-anchor", message.isAnchor === true ? "true" : undefined).class("flex flex-col gap-1 px-3.5 py-2 text-meta", message.isAnchor === true && "bg-card").children(
              h.div.class("flex flex-wrap items-center gap-x-2 gap-y-1").children(
                h.span.class("font-mono text-foreground").children(h.bdi.children(message.senderHandle)),
                alias !== undefined && alias.kind !== "ignored" ? StatusChip(h, "success").children(alias.targetLabel) : null,
                alias?.kind === "ignored" ? StatusChip(h, "neutral").children("Ignored alias") : null,
                hasAlias && alias === undefined ? StatusChip(h, "warning").children("Unresolved alias") : null,
                message.isAnchor === true ? Tag(h, "Artifact attachment") : null,
                h.span.class("ms-auto font-mono text-meta text-muted-foreground tabular-nums").children(formatTemporal(message.observedAt)),
              ),
              h.p.attr("dir", "auto").class("text-body text-foreground").children(h.bdi.children(message.body)),
            )
          }),
        ),
      ],
    }),
  )

const FieldEditor = (h: H, model: ImportsModel, row: CandidateRow, field: ExtractedField, basisKey: string, threshold: number) => {
  const focused = model.focusedRow === row.id && model.focusedField === field.id
  if (isFieldWithheld(field)) {
    return h.div.key(field.id).attr("data-field-name", field.name).attr("data-field-withheld", field.masking).class("flex flex-col gap-1 rounded-(--radius-row) p-1.5", focused && "ring-2 ring-ring/50").children(
      h.div.class("flex items-center justify-between gap-1.5 text-meta").children(
        h.span.class("text-muted-foreground").children(field.label),
        h.span.class("inline-flex items-center gap-1 font-mono text-muted-foreground").children(Icon(h, LockKeyhole, { class: "size-3" }), `Withheld (${field.masking})`),
      ),
      h.div.class("flex h-8 items-center rounded-lg border border-input bg-muted/40 px-2 font-mono text-meta text-muted-foreground").children(h.bdi.children(field.displayMask ?? "Redacted from your role")),
      field.markings === undefined || field.markings.length === 0 ? null : h.div.class("flex flex-wrap gap-1 pt-0.5").children(field.markings.map((marking) => Tag(h, marking).key(marking))),
    )
  }
  const verified = effectiveRowStatus(row) === "verified_fact"
  const key = fieldEditKey(row.id, basisKey, field.name)
  const edit = model.edits[key]
  const current = verified ? field.value : (edit ?? field.value)
  const finding = fieldFinding(row, field)
  const low = finding === undefined && isLowConfidence(field.confidenceBps, threshold)
  const inputId = `${row.id}-${field.id}`
  return h.div.key(field.id).attr("data-field-name", field.name).attr("data-field-tone", finding !== undefined ? "red" : low ? "amber" : verified ? "green" : "neutral").class("flex flex-col gap-1 rounded-(--radius-row) p-1.5", focused && "ring-2 ring-ring/50").children(
    h.div.class("flex flex-wrap items-center justify-between gap-1.5 text-meta").children(
      h.label.attr("for", inputId).class("text-muted-foreground").children(field.label),
      finding !== undefined
        ? StatusChip(h, "danger").class("font-mono").children(finding.code)
        : low
          ? StatusChip(h, "warning").attr("data-low-confidence", "").attr("title", "Low extraction confidence: review against the artifact before promotion").children(`Low confidence ${formatConfidence(field.confidenceBps)}`)
          : field.confidenceBps === null
            ? null
            : h.span.class("font-mono text-muted-foreground tabular-nums").children(formatConfidence(field.confidenceBps)),
    ),
    h.div.class("flex items-center gap-1").children(
      h.input
        .attr("id", inputId)
        .attr("type", "text")
        .attr("dir", "auto")
        .attr("readonly", verified ? "" : undefined)
        .attr("aria-invalid", finding === undefined ? undefined : "true")
        .value(current)
        .on("focus", ImportsMessage.FocusedField({ rowId: row.id, fieldId: field.id }))
        .on("input", ({ value }) => ImportsMessage.UpdatedField({ key, value, baseline: field.value }))
        .class(
          "h-8 min-w-0 flex-1 rounded-lg border bg-card px-2 font-mono text-meta text-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring max-sm:min-h-[44px]",
          finding !== undefined ? "border-tone-red/60" : low ? "border-tone-amber/60" : "border-input",
          verified && "cursor-default bg-muted/40",
        ),
      !verified && edit !== undefined && edit !== field.value
        ? IconButton(h, { icon: RotateCcw, label: `Reset ${field.label} edit`, onPress: ImportsMessage.ClickedResetField({ key }), size: "sm" }).attr("title", `Row baseline is "${field.value}": undo the local edit`)
        : null,
    ),
    !verified && current !== field.extractedValue ? h.div.class("text-meta text-muted-foreground").children("Extracted: ", Mono(h).children(field.extractedValue), " (preserved in lineage)") : null,
  )
}

const RowCard = (h: H, context: Context, model: ImportsModel, row: CandidateRow) => {
  const { batch } = context
  const entity = resolveRowEntity(row, context.resolved)
  const status = effectiveRowStatus(row)
  const findings = openFindingsOf(row)
  const artifact = batch.artifacts.find((item) => item.id === row.artifactId)
  const basisKey = rowBasisKey(row, artifact)
  return h.article
    .key(row.id)
    .attr("data-candidate-row", row.id)
    .attr("data-row-status", status)
    .on("click", ImportsMessage.ClickedRow({ rowId: row.id }))
    .class("flex flex-col gap-3 px-4 py-3", model.focusedRow === row.id && "bg-card", status === "quarantined" && "border-s-2 border-s-tone-red")
    .children(
      h.div.class("flex flex-wrap items-center gap-x-2 gap-y-1").children(
        h.span.class("text-body text-foreground").children(h.bdi.children(entity.label)),
        entity.kind === "resolved" ? Mono(h).children(entity.targetId) : null,
        entity.kind === "unresolved"
          ? h.button.attr("type", "button").on("click", ImportsMessage.ClickedJumpToAliases()).class("rounded-full text-meta outline-none focus-visible:outline-2 focus-visible:outline-ring max-sm:min-h-[44px]").children(StatusChip(h, "warning").children("Unresolved alias: match in step 1"))
          : null,
        entity.kind === "ignored" ? StatusChip(h, "neutral").children("Alias ignored: excluded") : null,
        FactStatusChip(h, status),
        h.span.class("ms-auto font-mono text-meta text-muted-foreground tabular-nums").children(`effective ${formatTemporal(row.effectiveAt)}`),
      ),
      h.div.class("grid gap-x-3 gap-y-2 sm:grid-cols-2").children(row.fields.map((field) => FieldEditor(h, model, row, field, basisKey, batch.lowConfidenceThresholdBps))),
      findings.length === 0
        ? null
        : h.div.attr("role", "alert").attr("data-cell-findings", "").class("flex flex-col gap-1 text-meta").children(
            findings.map((finding) =>
              h.div.key(finding.id).class("flex flex-wrap items-center gap-x-2 gap-y-0.5").children(
                StatusChip(h, "danger").class("font-mono").children(finding.code),
                Mono(h).children(finding.ruleId),
                h.span.attr("dir", "auto").class("text-foreground").children(finding.message),
              ),
            ),
            h.p.class("text-muted-foreground").children("Laws are never bypassed on import: this row stays quarantined with immutable evidence lineage."),
          ),
      h.div.class("flex flex-wrap items-center justify-between gap-2 text-meta text-muted-foreground").children(
        h.span.class("tabular-nums").children(`observed ${formatTemporal(row.observedAt)}${row.recordedAt === null ? "" : ` · recorded ${formatTemporal(row.recordedAt)}`}`),
        status === "verified_fact"
          ? row.receipt === null
            ? null
            : h.span.class("inline-flex items-center gap-1.5 tabular-nums").children(StatusChip(h, "success").children(`commit ${row.receipt.receipt.commitSeq}`), Digest(h, "", row.receipt.receipt.receiptHash, 10))
          : status === "quarantined"
            ? StatusChip(h, "danger").children("Held in quarantine")
            : status === "withheld"
              ? h.span.children("Withheld fields cannot be promoted by this role")
              : artifact === undefined || entity.kind !== "resolved"
                ? h.span.children("Resolve the alias before promoting")
                : DecisionControl(h, {
                    scope: context.scope,
                    offered: context.offered,
                    actionId: batch.actions.promoteRow,
                    key: `${row.id}:${basisKey}`,
                    input: promotionInput(batch, row, artifact, entity.targetId, model.edits),
                    label: "Promote row",
                    busyLabel: "Promoting…",
                    disabled: false,
                    variant: "outline",
                  }),
      ),
    )
}

const FILTERS: readonly { readonly filter: RowFilter; readonly label: string }[] = [
  { filter: "all", label: "All" },
  { filter: "clean", label: "Clean" },
  { filter: "low_confidence", label: "Low confidence" },
  { filter: "violations", label: "Violations" },
  { filter: "verified", label: "Verified" },
]

export const SplitPaneReview = (h: H, context: Context, model: ImportsModel) => {
  const { batch } = context
  const artifact = activeArtifactOf(model, batch)
  const rows = artifact === undefined ? batch.rows : batch.rows.filter((row) => row.artifactId === artifact.id)
  const threshold = batch.lowConfidenceThresholdBps
  const partition = partitionRows(rows, context.resolved)
  const counts: Readonly<Record<RowFilter, number>> = {
    all: rows.length,
    clean: partition.eligible.length,
    low_confidence: rows.filter((row) => row.fields.some((field) => isLowConfidence(field.confidenceBps, threshold))).length,
    violations: partition.quarantined.length,
    verified: partition.verified.length,
  }
  const shown = filterRows(rows, model.rowFilter, threshold, context.resolved)
  return h.section.attr("aria-label", "Split-pane artifact triage").class("grid items-start gap-4 lg:grid-cols-[minmax(0,46fr)_minmax(0,54fr)]").children(
    ArtifactPane(h, context, model, artifact, rows),
    h.div.attr("data-pane", "rows").class("flex min-w-0 flex-col").children(
      Panel(h, {
        title: "Extracted candidate rows",
        icon: ListChecks,
        action: [`Low confidence below ${formatConfidence(threshold)}`],
        children: [
          h.div.class("border-b border-(--well-border) px-3 py-2").children(
            Segmented(h, "Candidate row filter").children(
              FILTERS.map(({ filter, label }) => Segment(h, { pressed: model.rowFilter === filter, onPress: ImportsMessage.PickedRowFilter({ filter }) }).key(filter).children(`${label} (${counts[filter]})`)),
            ),
          ),
          h.div.class("min-h-80 divide-y divide-(--well-border)").children(
            shown.length === 0 ? EmptyState(h, { icon: ListFilter, title: "No matching rows", description: "No candidate rows match this filter." }) : shown.map((row) => RowCard(h, context, model, row)),
          ),
          h.div.class("flex flex-col gap-1 border-t border-(--well-border) px-4 py-3 text-meta").children(
            h.div.class("text-body text-foreground tabular-nums").children(`${partition.eligible.length} clean ${partition.eligible.length === 1 ? "row" : "rows"} ready for governed promotion`),
            partition.quarantined.length + partition.withheld.length + partition.blockedByAlias.length === 0
              ? null
              : h.div.class("flex flex-wrap items-center gap-x-3 gap-y-1 tabular-nums").children(
                  partition.quarantined.length === 0 ? null : StatusChip(h, "danger").children(`${partition.quarantined.length} ${partition.quarantined.length === 1 ? "row stays" : "rows stay"} quarantined`),
                  partition.withheld.length === 0 ? null : StatusChip(h, "neutral").children(`${partition.withheld.length} withheld`),
                  partition.blockedByAlias.length === 0 ? null : StatusChip(h, "warning").children(`${partition.blockedByAlias.length} awaiting alias match`),
                ),
            h.p.class("text-muted-foreground").children("Extraction confidence is advisory: every promotion runs the row through cell laws and keeps conflicts in quarantine."),
          ),
        ],
      }),
    ),
  )
}
