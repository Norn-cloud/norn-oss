import type { Html } from "@effect/ui/html"

import { Icon, type IconData } from "./Icon.ts"

export type Tone = "neutral" | "success" | "warning" | "danger" | "info" | "accent"
export type IconTone = "neutral" | "blue" | "green" | "amber" | "violet" | "rose" | "teal"

const CHIP: Readonly<Record<Tone, string>> = {
  neutral: "bg-muted text-muted-foreground ring-line",
  success: "bg-tone-green/12 text-tone-green ring-tone-green/25",
  warning: "bg-tone-amber/14 text-tone-amber ring-tone-amber/30",
  danger: "bg-tone-red/12 text-tone-red ring-tone-red/25",
  info: "bg-tone-blue/12 text-tone-blue ring-tone-blue/25",
  accent: "bg-tone-violet/12 text-tone-violet ring-tone-violet/25",
}

const ICON_BG: Readonly<Record<IconTone, string>> = {
  neutral: "bg-muted text-muted-foreground",
  blue: "bg-tone-blue/12 text-tone-blue",
  green: "bg-tone-green/12 text-tone-green",
  amber: "bg-tone-amber/14 text-tone-amber",
  violet: "bg-tone-violet/12 text-tone-violet",
  rose: "bg-tone-red/12 text-tone-red",
  teal: "bg-tone-teal/12 text-tone-teal",
}

export const IconBadge = <M>(h: Html.H<M>, icon: IconData, tone: IconTone = "neutral", size: "sm" | "md" = "md") =>
  h.span
    .attr("aria-hidden", "true")
    .class(
      "inline-flex shrink-0 items-center justify-center",
      size === "sm" ? "size-7 rounded-lg" : "size-8 rounded-xl",
      ICON_BG[tone],
    )
    .children(Icon(h, icon, { class: size === "sm" ? "size-3.5" : "size-4" }))

export const Badge = <M>(h: Html.H<M>, tone: Tone = "neutral") =>
  h.span.class(
    "inline-flex h-[1.35rem] w-fit shrink-0 items-center gap-1.5 rounded-(--radius-chip) px-2 text-meta whitespace-nowrap ring-1 ring-inset",
    tone === "neutral" ? "bg-muted/60 text-muted-foreground ring-line" : CHIP[tone],
  )

export const StatusChip = <M>(h: Html.H<M>, tone: Tone) =>
  h.span
    .class("inline-flex h-6 w-fit shrink-0 items-center gap-1.5 rounded-(--radius-chip) px-2.5 text-meta whitespace-nowrap tabular-nums ring-1 ring-inset", CHIP[tone])
    .children(h.span.attr("aria-hidden", "true").class("size-1.5 shrink-0 rounded-full bg-current"))
