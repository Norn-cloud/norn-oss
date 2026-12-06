import { Link2, Plus, Search, UserX } from "lucide"

import type { Scope } from "#domain/Account"
import { formatConfidence, type AliasCandidate, type AliasMode, type TriageBatch } from "#domain/ImportTriage"
import { Combobox, EmptyState, Icon, Input, Panel, StatusChip } from "#ui"
import { readableTime } from "../../../lib/format.ts"
import { ImportsMessage, aliasDraftOf, type AliasDraft, type ImportsModel } from "./TriageState.ts"
import { DecisionControl, Digest, FactStatusChip, Mono, Segment, Segmented, Tag, type H } from "./TriageViews.ts"

const MODES: readonly { readonly mode: AliasMode; readonly label: string; readonly icon: typeof Link2 }[] = [
  { mode: "match", label: "Match record", icon: Link2 },
  { mode: "create", label: "Create", icon: Plus },
  { mode: "ignore", label: "Ignore", icon: UserX },
]

const matches = (alias: AliasCandidate, text: string): boolean => {
  const query = text.trim().toLowerCase()
  if (query === "") return true
  return [alias.externalHandle, alias.sourceChannel, alias.sampleExcerpt, alias.suggestedTargetLabel ?? ""].some((value) => value.toLowerCase().includes(query))
}

export const visibleAliases = (model: ImportsModel, aliases: readonly AliasCandidate[]): readonly AliasCandidate[] =>
  aliases.filter((alias) => {
    if (model.aliasStatus === "unresolved" && alias.resolution !== null) return false
    if (model.aliasStatus === "resolved" && alias.resolution === null) return false
    return matches(alias, model.aliasFilter)
  })

const Resolved = (h: H, alias: AliasCandidate) => {
  const resolution = alias.resolution
  if (resolution === null) return null
  return h.div.attr("role", "status").attr("data-alias-resolved", resolution.kind).class("flex flex-col gap-1 text-body").children(
    h.div.class("flex flex-wrap items-center gap-2 text-foreground").children(
      resolution.kind === "ignored"
        ? [Icon(h, UserX, { class: "size-3.5 text-muted-foreground" }), h.span.children("Ignored handle"), resolution.note === undefined ? null : h.span.attr("dir", "auto").class("text-muted-foreground").children(`· ${resolution.note}`)]
        : [
            Icon(h, resolution.kind === "bound" ? Link2 : Plus, { class: "size-3.5 text-muted-foreground" }),
            h.span.children(`${resolution.kind === "bound" ? "Bound to" : "Created and bound"} ${resolution.targetLabel}`),
            Mono(h).children(`(${resolution.targetId})`),
          ],
    ),
    h.div.class("flex flex-wrap items-center gap-2 text-meta text-muted-foreground tabular-nums").children(
      h.span.children(`commit ${resolution.receipt.receipt.commitSeq}`),
      Digest(h, "receipt", resolution.receipt.receipt.receiptHash),
    ),
  )
}

interface Context {
  readonly scope: Scope
  readonly batch: TriageBatch
  readonly offered: readonly string[] | undefined
}

const Controls = (h: H, context: Context, alias: AliasCandidate, draft: AliasDraft) => {
  const { batch } = context
  const base = { batchId: batch.batchId, aliasId: alias.id, externalHandle: alias.externalHandle }
  const items = batch.availableEntities.map((entity) => ({
    value: entity.id,
    label: `${entity.label} (${entity.id})${entity.id === alias.suggestedTargetId ? " · Suggested" : ""}${entity.subtitle === undefined ? "" : ` · ${entity.subtitle}`}`,
  }))
  const label = draft.label.trim()
  const externalKey = draft.externalKey.trim()
  const note = draft.note.trim()
  return h.div.class("flex flex-col gap-2").children(
    Segmented(h, `Resolution mode for ${alias.externalHandle}`).children(
      MODES.map(({ mode, label: text, icon }) =>
        Segment(h, { pressed: draft.mode === mode, onPress: ImportsMessage.PickedAliasMode({ aliasId: alias.id, mode }) }).key(mode).children(Icon(h, icon, { class: "size-3.5" }), text),
      ),
    ),
    draft.mode === "match"
      ? h.div.key("match").class("flex flex-wrap items-end gap-2").children(
          h.div.class("min-w-0 flex-1 basis-56").children(
            Combobox(h, {
              key: alias.id,
              label: `Pick canonical record for ${alias.externalHandle}`,
              open: draft.pickerOpen,
              value: draft.target === "" ? null : draft.target,
              text: draft.pickerText,
              items,
              empty: "No matching records.",
              onRequestOpen: ImportsMessage.RequestedOpenTargetPicker({ aliasId: alias.id }),
              onRequestClose: ImportsMessage.RequestedCloseTargetPicker({ aliasId: alias.id }),
              onPick: (target) => ImportsMessage.PickedTarget({ aliasId: alias.id, target }),
              onText: (text) => ImportsMessage.UpdatedTargetPickerText({ aliasId: alias.id, text }),
            }),
          ),
          DecisionControl(h, {
            scope: context.scope,
            offered: context.offered,
            actionId: batch.actions.bindAlias,
            key: alias.id,
            input: { ...base, targetRecordId: draft.target },
            label: "Bind alias",
            busyLabel: "Binding…",
            disabled: draft.target === "",
          }),
        )
      : draft.mode === "create"
        ? h.div.key("create").class("flex flex-col gap-2").children(
            h.div.class("grid gap-2 sm:grid-cols-2").children(
              Input(h, { value: draft.label, onUpdate: (text) => ImportsMessage.UpdatedCreateLabel({ aliasId: alias.id, text }) }).attr("aria-label", `New record label for ${alias.externalHandle}`).attr("placeholder", "Canonical record label").attr("dir", "auto"),
              Input(h, { value: draft.externalKey, onUpdate: (text) => ImportsMessage.UpdatedCreateKey({ aliasId: alias.id, text }) }).attr("aria-label", `External key for ${alias.externalHandle}`).attr("placeholder", "External key (optional)").attr("dir", "auto"),
            ),
            h.div.class("flex justify-end").children(
              DecisionControl(h, {
                scope: context.scope,
                offered: context.offered,
                actionId: batch.actions.createEntity,
                key: alias.id,
                input: { ...base, label, ...(externalKey === "" ? {} : { externalKey }) },
                label: "Create and bind",
                busyLabel: "Creating…",
                disabled: label === "",
              }),
            ),
          )
        : h.div.key("ignore").class("flex flex-wrap items-center gap-2").children(
            h.div.class("min-w-0 flex-1 basis-56").children(
              Input(h, { value: draft.note, onUpdate: (text) => ImportsMessage.UpdatedIgnoreNote({ aliasId: alias.id, text }) }).attr("aria-label", `Reason to ignore ${alias.externalHandle}`).attr("placeholder", "Reason (optional, recorded in the receipt)").attr("dir", "auto"),
            ),
            DecisionControl(h, {
              scope: context.scope,
              offered: context.offered,
              actionId: batch.actions.ignoreAlias,
              key: alias.id,
              input: { ...base, ...(note === "" ? {} : { note }) },
              label: "Confirm ignore",
              busyLabel: "Saving…",
              disabled: false,
              variant: "outline",
            }),
          ),
  )
}

const AliasRow = (h: H, context: Context, model: ImportsModel, alias: AliasCandidate) => {
  const draft = aliasDraftOf(model, alias)
  const resolution = alias.resolution
  return h.li.key(alias.id).attr("data-alias-row", alias.id).class("grid gap-3 px-3.5 py-3.5 lg:grid-cols-[minmax(0,1fr)_minmax(22rem,28rem)] lg:items-start").children(
    h.div.class("flex min-w-0 flex-col gap-1.5").children(
      h.div.class("flex flex-wrap items-center gap-x-3 gap-y-1.5").children(
        h.code.class("min-w-0 font-mono text-body text-foreground [overflow-wrap:anywhere]").children(h.bdi.children(alias.externalHandle)),
        resolution === null
          ? FactStatusChip(h, "imported_unverified")
          : resolution.kind === "ignored"
            ? StatusChip(h, "neutral").attr("data-alias-status", "ignored").attr("title", "Handle explicitly ignored through a governed action; not linked to a canonical record.").children("Ignored")
            : FactStatusChip(h, "verified_fact"),
        Tag(h, alias.sourceChannel),
        h.span.class("text-meta text-muted-foreground tabular-nums").children(`${alias.occurrences} ${alias.occurrences === 1 ? "occurrence" : "occurrences"} · first seen ${readableTime(alias.firstObservedAt)}`),
      ),
      h.p.class("text-meta text-muted-foreground").children("Context: ", h.span.attr("dir", "auto").class("text-foreground").children(`“${alias.sampleExcerpt}”`)),
      resolution !== null || alias.suggestedTargetId === null
        ? null
        : h.div.class("flex flex-wrap items-center gap-x-3 gap-y-1 pt-0.5").children(
            StatusChip(h, "warning").attr("data-advisory-badge", "").attr("title", "Advisory extraction hint only. Never auto-linked: you decide.").children("Suggested, you decide"),
            h.span.class("text-meta text-muted-foreground").children(
              "Candidate: ",
              h.span.class("text-foreground").children(alias.suggestedTargetLabel ?? alias.suggestedTargetId),
              ` (${alias.suggestedTargetId})`,
              alias.suggestionConfidenceBps === null ? "" : ` · ${formatConfidence(alias.suggestionConfidenceBps)}`,
            ),
            draft.mode === "match" && draft.target !== alias.suggestedTargetId
              ? h.button
                  .attr("type", "button")
                  .on("click", ImportsMessage.ClickedSelectSuggestion({ aliasId: alias.id, target: alias.suggestedTargetId }))
                  .class("text-meta text-foreground underline decoration-border underline-offset-4 outline-none hover:decoration-foreground focus-visible:outline-2 focus-visible:outline-ring max-sm:min-h-[44px]")
                  .children("Select suggestion")
              : null,
          ),
    ),
    h.div.class("min-w-0").children(resolution === null ? Controls(h, context, alias, draft) : Resolved(h, alias)),
  )
}

export const AliasMatcher = (h: H, context: Context, model: ImportsModel) => {
  const aliases = context.batch.aliases
  const unresolved = aliases.filter((alias) => alias.resolution === null).length
  const visible = visibleAliases(model, aliases)
  return Panel(h, {
    title: "Match aliases and entities",
    icon: Link2,
    action: [`${unresolved} unresolved`],
    children: [
      h.div.class("flex flex-wrap items-center gap-2 border-b border-(--well-border) px-3.5 py-2.5").children(
        h.div.class("min-w-52 flex-1 sm:max-w-xs").children(
          Input(h, { value: model.aliasFilter, onUpdate: (text) => ImportsMessage.UpdatedAliasFilter({ text }) }).attr("aria-label", "Filter external handles").attr("placeholder", "Filter handles, channels, excerpts…").attr("type", "search"),
        ),
        Segmented(h, "Alias status filter").children(
          Segment(h, { pressed: model.aliasStatus === "all", onPress: ImportsMessage.PickedAliasStatus({ status: "all" }) }).key("all").children(`All (${aliases.length})`),
          Segment(h, { pressed: model.aliasStatus === "unresolved", onPress: ImportsMessage.PickedAliasStatus({ status: "unresolved" }) }).key("unresolved").children(`Unresolved (${unresolved})`),
          Segment(h, { pressed: model.aliasStatus === "resolved", onPress: ImportsMessage.PickedAliasStatus({ status: "resolved" }) }).key("resolved").children(`Resolved (${aliases.length - unresolved})`),
        ),
        h.span.class("ms-auto text-meta text-muted-foreground").children("Suggestions never auto-link: every alias binding commits as a governed action."),
      ),
      visible.length === 0
        ? EmptyState(h, { icon: Search, title: "No matching handles", description: "No external handles match this filter." })
        : h.ul.attr("aria-label", "External alias candidates").class("divide-y divide-(--well-border)").children(visible.map((alias) => AliasRow(h, context, model, alias))),
    ],
  })
}
