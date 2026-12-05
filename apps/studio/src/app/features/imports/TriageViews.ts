import type { Html } from "@effect/ui/html"

import type { Scope } from "#domain/Account"
import { FACT_STATUS, type FactStatus } from "#domain/ImportTriage"
import { Badge, StatusChip, type Tone } from "#ui"
import { TriageDecision } from "./TriageAction.ts"
import type { ImportsMessage } from "./TriageState.ts"

export type H = Html.H<ImportsMessage>

export const FactStatusChip = (h: H, status: FactStatus) =>
  StatusChip(h, FACT_STATUS[status].tone).attr("title", FACT_STATUS[status].description).attr("data-fact-status", status).children(FACT_STATUS[status].label)

export const Dot = (h: H, tone: Tone, text: string) => StatusChip(h, tone).children(text)

export const Mono = (h: H) => h.code.class("font-mono text-meta text-muted-foreground [overflow-wrap:anywhere]")

export const Digest = (h: H, label: string, value: string, length = 12) =>
  h.span.attr("title", value).class("inline-flex items-center gap-1").children(label, Mono(h).children(value.length > length ? `${value.slice(0, length)}…` : value))

export const SEGMENT =
  "inline-flex h-8 items-center gap-1.5 rounded-full px-3 text-meta text-muted-foreground tabular-nums outline-none transition-colors hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring disabled:pointer-events-none disabled:opacity-45 aria-pressed:bg-card aria-pressed:text-foreground aria-pressed:shadow-control aria-pressed:ring-1 aria-pressed:ring-(--panel-border) max-sm:min-h-[44px]"

export const Segmented = (h: H, label: string) => h.div.attr("role", "group").attr("aria-label", label).class("inline-flex max-w-full flex-wrap rounded-full bg-(--well) p-0.5 ring-1 ring-line ring-inset")

export const Segment = (h: H, options: { readonly pressed: boolean; readonly onPress: ImportsMessage; readonly disabled?: boolean }) =>
  h.button
    .attr("type", "button")
    .attr("aria-pressed", options.pressed ? "true" : "false")
    .disabled(options.disabled === true)
    .class(SEGMENT)
    .on("click", options.onPress)

export const Tag = (h: H, text: string) => Badge(h).children(text)

export interface Decision {
  readonly scope: Scope
  readonly offered: readonly string[] | undefined
  readonly actionId: string
  readonly key: string
  readonly input: Readonly<Record<string, unknown>>
  readonly label: string
  readonly busyLabel: string
  readonly disabled: boolean
  readonly variant?: "primary" | "outline"
}

export const DecisionControl = (h: H, decision: Decision) =>
  decision.offered === undefined
    ? h.span.attr("role", "status").class("text-meta text-muted-foreground").children("Reading what the cell offers you…")
    : decision.offered.includes(decision.actionId)
      ? TriageDecision(h, {
          key: `${decision.actionId}:${decision.key}`,
          props: { actionId: decision.actionId, scope: decision.scope, input: decision.input, label: decision.label, busyLabel: decision.busyLabel, disabled: decision.disabled, variant: decision.variant ?? "primary" },
        })
      : h.span.attr("data-not-offered", decision.actionId).class("text-meta text-muted-foreground").children("The cell does not offer you this decision.")
