import type { View } from "@effect/ui"
import type { Html } from "@effect/ui/html"
import { CircleHelp } from "lucide"

import { IconBadge, type IconTone } from "./Badge.ts"
import { Icon, type IconData } from "./Icon.ts"

export const Card = <M>(h: Html.H<M>) =>
  h.section.class("min-w-0 overflow-hidden rounded-2xl border border-(--panel-border) bg-card shadow-(--panel-shadow)")

export const Well = <M>(h: Html.H<M>) => h.div.class("overflow-hidden rounded-xl border border-(--well-border) bg-(--well)")

export const Panel = <M, C extends View.Children<M>, A extends View.Children<M> = readonly []>(
  h: Html.H<M>,
  options: { readonly title: string; readonly icon?: IconData; readonly iconTone?: IconTone; readonly action?: A; readonly children: C },
) =>
  Card(h).children(
    h.header.class("flex min-h-11 flex-wrap items-center gap-x-2.5 gap-y-1 border-b border-line/70 px-4 py-2.5 text-body").children(
      options.icon === undefined
        ? null
        : options.iconTone === undefined
          ? Icon(h, options.icon, { class: "size-4 text-muted-foreground" })
          : IconBadge(h, options.icon, options.iconTone, "sm"),
      h.h2.class("line-clamp-2 min-w-0 flex-1 basis-36 text-body font-normal tracking-[-0.01em] text-foreground").children(options.title),
      options.action === undefined ? null : h.div.class("ms-auto max-w-full text-meta text-muted-foreground").children(options.action),
    ),
    h.div.class("min-w-0 bg-card").children(options.children),
  )

export const PageHeader = <M, X extends View.Children<M> = readonly []>(
  h: Html.H<M>,
  options: { readonly title: string; readonly description?: string; readonly meta?: X },
) =>
  h.header.class("flex flex-wrap items-center justify-between gap-x-4 gap-y-2 pb-1").children(
    h.div.class("flex min-w-0 items-center gap-2").children(
      h.h1.class("text-title font-medium tracking-[-0.025em] text-foreground").children(options.title),
      options.description === undefined
        ? null
        : h.span
            .attr("title", options.description)
            .attr("aria-label", options.description)
            .attr("tabindex", "0")
            .class("inline-flex size-6 shrink-0 cursor-help items-center justify-center rounded-full text-subtle-foreground transition-colors hover:bg-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-ring")
            .children(Icon(h, CircleHelp, { class: "size-3.5" })),
    ),
    options.meta === undefined ? null : h.div.class("flex flex-wrap items-center gap-2").children(options.meta),
  )

const STAT_ICON: Readonly<Record<"neutral" | "success" | "warning" | "danger", IconTone>> = {
  neutral: "blue",
  success: "green",
  warning: "amber",
  danger: "rose",
}

export const Stat = <M>(
  h: Html.H<M>,
  options: { readonly label: string; readonly value: string; readonly sub?: string; readonly icon?: IconData; readonly iconTone?: IconTone; readonly tone?: "neutral" | "success" | "warning" | "danger" },
) =>
  h.section.class("flex h-full min-w-0 flex-col justify-between gap-3 rounded-2xl border border-(--panel-border) bg-card p-4 shadow-(--panel-shadow)").children(
    h.div.class("flex items-center justify-between gap-2").children(
      options.icon === undefined ? null : IconBadge(h, options.icon, options.iconTone ?? STAT_ICON[options.tone ?? "neutral"], "md"),
      h.h3.class("min-w-0 flex-1 truncate text-meta text-muted-foreground").children(options.label),
    ),
    h.div.class("flex flex-col gap-1").children(
      h.p
        .class(
          "text-figure tabular-nums [overflow-wrap:anywhere]",
          options.tone === "success" && "text-tone-green",
          options.tone === "warning" && "text-tone-amber",
          options.tone === "danger" && "text-tone-red",
        )
        .children(options.value),
      options.sub === undefined ? null : h.p.class("text-meta text-muted-foreground").children(options.sub),
    ),
  )

export const StatStrip = <M>(h: Html.H<M>) => h.div.class("grid gap-3 sm:grid-cols-2 lg:grid-cols-[repeat(auto-fit,minmax(13rem,1fr))]")

export const EmptyState = <M, A extends View.Children<M> = readonly []>(
  h: Html.H<M>,
  options: { readonly icon: IconData; readonly title: string; readonly description?: string; readonly action?: A },
) =>
  h.div.class("flex flex-col items-center gap-2 px-5 py-8 text-center").children(
    IconBadge(h, options.icon, "neutral", "md"),
    h.div.class("text-body text-foreground").children(options.title),
    options.description === undefined ? null : h.p.class("max-w-sm text-meta leading-relaxed text-muted-foreground").children(options.description),
    options.action === undefined ? null : h.div.class("flex flex-wrap justify-center gap-2 pt-1").children(options.action),
  )

export const Skeleton = <M>(h: Html.H<M>, shape = "h-4 w-full") =>
  h.div.attr("aria-hidden", "true").class("animate-pulse rounded-md bg-muted motion-reduce:animate-none", shape)
