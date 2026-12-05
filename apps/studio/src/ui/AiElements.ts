import type { View } from "@effect/ui"
import type { Html } from "@effect/ui/html"
import { ArrowRight, Brain, Check, ChevronRight, FileText, ShieldAlert, Wrench } from "lucide"

import { Badge, StatusChip } from "./Badge.ts"
import { Button } from "./Button.ts"
import { Icon } from "./Icon.ts"
import { SeedAvatar } from "./Identity.ts"
import { Mascot, type MascotState } from "./Mascot.ts"

export type MessageRole = "user" | "assistant" | "system"

export const Conversation = <M>(h: Html.H<M>) =>
  h.div.attr("data-slot", "conversation").attr("role", "log").attr("aria-live", "polite").class("flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto")

export const Message = <M, C extends View.Children<M>>(
  h: Html.H<M>,
  options: {
    readonly key?: string
    readonly role: MessageRole
    readonly author?: string
    readonly mascotState?: MascotState
    readonly children: C
  },
) => {
  const isUser = options.role === "user"
  const row = h.div
    .attr("data-slot", "message")
    .attr("data-role", options.role)
    .class("flex items-start gap-2.5", isUser ? "flex-row-reverse" : "flex-row")
  const keyed = options.key === undefined ? row : row.key(options.key)
  return keyed.children(
    isUser
      ? SeedAvatar(h, options.author ?? "user", { size: 24 })
      : h.span.class("flex size-6 shrink-0 items-center justify-center rounded-full bg-tone-violet/12").children(Mascot(h, { size: 18, state: options.mascotState ?? "idle" })),
    h.div
      .class(
        "min-w-0 max-w-[85%] rounded-2xl px-3.5 py-2.5 text-body",
        isUser ? "bg-foreground text-background" : "border border-line/80 bg-background text-foreground",
      )
      .children(options.children),
  )
}

export const ReasoningBlock = <M>(
  h: Html.H<M>,
  options: { readonly title: string; readonly summary: string; readonly duration?: string },
) =>
  h.details
    .attr("data-slot", "reasoning")
    .class("group rounded-xl border border-line/80 bg-muted/40 text-meta")
    .children(
      h.summary.class("flex cursor-pointer list-none items-center gap-2 px-3 py-2 text-muted-foreground select-none hover:text-foreground").children(
        Icon(h, Brain, { class: "size-3.5 text-tone-violet" }),
        h.span.class("min-w-0 flex-1 truncate").children(options.title),
        options.duration === undefined ? null : h.span.class("text-subtle-foreground tabular-nums").children(options.duration),
        Icon(h, ChevronRight, { class: "size-3.5 transition-transform group-open:rotate-90 rtl:rotate-180" }),
      ),
      h.p.class("border-t border-line/60 px-3 py-2 text-pretty text-muted-foreground").children(options.summary),
    )

export type ToolCallStatus = "running" | "done" | "refused"

export const ToolCallCard = <M>(
  h: Html.H<M>,
  options: { readonly name: string; readonly status: ToolCallStatus; readonly summary: string },
) =>
  h.div
    .attr("data-slot", "tool-call")
    .class("flex flex-col gap-1.5 rounded-xl border border-line/80 bg-card px-3 py-2 text-meta")
    .children(
      h.div.class("flex items-center justify-between gap-2").children(
        h.span.class("inline-flex min-w-0 items-center gap-1.5 font-mono text-foreground").children(
          Icon(h, Wrench, { class: "size-3.5 text-tone-blue" }),
          h.span.class("truncate").children(options.name),
        ),
        StatusChip(h, options.status === "done" ? "success" : options.status === "refused" ? "danger" : "info").children(
          options.status === "done" ? "Done" : options.status === "refused" ? "Refused" : "Running",
        ),
      ),
      h.p.class("text-muted-foreground").children(options.summary),
    )

export const SourcesList = <M>(
  h: Html.H<M>,
  sources: readonly { readonly label: string; readonly href: string; readonly kind?: string }[],
) =>
  h.div.attr("data-slot", "sources").class("flex flex-wrap items-center gap-1.5").children(
    sources.map((source) =>
      h.a
        .key(source.href)
        .attr("href", source.href)
        .class("inline-flex h-6 items-center gap-1.5 rounded-full border border-tone-blue/25 bg-tone-blue/10 px-2.5 text-meta text-tone-blue transition-colors hover:bg-tone-blue/18")
        .children(
          Icon(h, FileText, { class: "size-3" }),
          source.label,
          source.kind === undefined ? null : h.span.class("text-muted-foreground").children(source.kind),
        ),
    ),
  )

export const SuggestionBar = <M>(
  h: Html.H<M>,
  suggestions: readonly { readonly label: string; readonly href: string }[],
) =>
  h.div.attr("data-slot", "suggestions").class("flex flex-col gap-1.5").children(
    suggestions.map((item) =>
      h.a
        .key(item.href)
        .attr("href", item.href)
        .class("flex min-h-9 items-center justify-between gap-2 rounded-xl border border-line/80 bg-background px-3 py-2 text-body text-foreground transition-colors hover:bg-muted/60")
        .children(h.span.class("truncate").children(item.label), Icon(h, ArrowRight, { class: "size-3.5 shrink-0 text-muted-foreground rtl:rotate-180" })),
    ),
  )

export const ApprovalCard = <M>(
  h: Html.H<M>,
  options: {
    readonly title: string
    readonly detail: string
    readonly actionLabel: string
    readonly onApprove: M
    readonly onDismiss: M
  },
) =>
  h.section
    .attr("data-slot", "approval")
    .class("flex flex-col gap-2.5 rounded-xl border border-tone-amber/35 bg-tone-amber/8 p-3 text-meta")
    .children(
      h.div.class("flex items-center gap-2").children(
        Icon(h, ShieldAlert, { class: "size-4 text-tone-amber" }),
        h.span.class("min-w-0 flex-1 text-body text-foreground").children(options.title),
        Badge(h, "warning").children("Approval"),
      ),
      h.p.class("text-muted-foreground").children(options.detail),
      h.div.class("flex items-center justify-end gap-2").children(
        Button(h, { onPress: options.onDismiss, size: "xs", variant: "ghost" }).children("Cancel"),
        Button(h, { onPress: options.onApprove, size: "xs", variant: "primary" }).children(Icon(h, Check, { class: "size-3" }), options.actionLabel),
      ),
    )
