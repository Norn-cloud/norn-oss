import type { View } from "@effect/ui"
import type { Html } from "@effect/ui/html"

import { Icon, type IconData } from "./Icon.ts"

export const Card = <M>(h: Html.H<M>) =>
  h.section.class("min-w-0 overflow-hidden rounded-(--radius-panel) border border-(--panel-border) bg-card shadow-(--panel-shadow)")

export const Well = <M>(h: Html.H<M>) => h.div.class("overflow-hidden border-t border-(--well-border) bg-(--well)")

export const Panel = <M, C extends View.Children<M>, A extends View.Children<M> = readonly []>(
  h: Html.H<M>,
  options: { readonly title: string; readonly icon?: IconData; readonly action?: A; readonly children: C },
) =>
  Card(h).children(
    h.header.class("flex min-h-11 flex-wrap items-center gap-x-2 gap-y-0.5 px-3.5 py-2 text-body").children(
      options.icon === undefined ? null : Icon(h, options.icon, { class: "size-4 text-muted-foreground" }),
      h.h2.class("line-clamp-2 min-w-0 flex-1 basis-40 text-body font-normal tracking-[-0.01em] text-foreground").children(options.title),
      options.action === undefined ? null : h.div.class("ms-auto max-w-full text-meta text-muted-foreground").children(options.action),
    ),
    Well(h).children(options.children),
  )

export const PageHeader = <M, X extends View.Children<M> = readonly []>(
  h: Html.H<M>,
  options: { readonly title: string; readonly description?: string; readonly meta?: X },
) =>
  h.header.class("flex flex-col gap-1.5 pb-1").children(
    h.div.class("flex flex-wrap items-center gap-2").children(
      h.h1.class("text-title tracking-[-0.02em] text-foreground").children(options.title),
      options.meta === undefined ? null : options.meta,
    ),
    options.description === undefined ? null : h.p.class("max-w-3xl text-body text-pretty text-muted-foreground").children(options.description),
  )

export const Stat = <M>(h: Html.H<M>, options: { readonly label: string; readonly value: string; readonly sub?: string; readonly icon?: IconData; readonly tone?: "neutral" | "success" | "warning" | "danger" }) =>
  h.section.class("flex h-full min-w-0 flex-col rounded-(--radius-panel) border border-(--panel-border) bg-card p-(--panel-inset) shadow-(--panel-shadow)").children(
    h.h3.class("flex h-9 min-w-0 items-center gap-2 px-3.5 text-body text-foreground").children(
      options.icon === undefined ? null : Icon(h, options.icon, { class: "size-4 text-muted-foreground" }),
      h.span.class("truncate").children(options.label),
    ),
    h.div.class("flex flex-1 flex-col justify-between gap-1.5 rounded-(--radius-well) border border-(--well-border) bg-(--well) px-4 pt-3.5 pb-3").children(
      h.p
        .class(
          "text-figure tabular-nums [overflow-wrap:anywhere]",
          options.tone === "success" && "text-success",
          options.tone === "warning" && "text-warning",
          options.tone === "danger" && "text-destructive-text",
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
  h.div.class("flex flex-col items-center gap-2.5 px-6 py-12 text-center").children(
    h.span.attr("aria-hidden", "true").class("flex size-10 items-center justify-center rounded-(--radius-well) bg-card text-muted-foreground ring-1 ring-line").children(
      Icon(h, options.icon, { class: "size-[18px]" }),
    ),
    h.div.class("text-body text-foreground").children(options.title),
    options.description === undefined ? null : h.p.class("max-w-xs text-meta leading-relaxed text-muted-foreground").children(options.description),
    options.action === undefined ? null : h.div.class("flex flex-wrap justify-center gap-2 pt-1.5").children(options.action),
  )

export const Skeleton = <M>(h: Html.H<M>, shape = "h-4 w-full") =>
  h.div.attr("aria-hidden", "true").class("animate-pulse rounded-md bg-muted motion-reduce:animate-none", shape)
