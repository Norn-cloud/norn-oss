import type { Html } from "@effect/ui/html"

export type Tone = "neutral" | "success" | "warning" | "danger" | "info" | "accent"

const CHIP: Readonly<Record<Tone, string>> = {
  neutral: "bg-muted text-muted-foreground ring-line",
  success: "bg-tone-green/12 text-success ring-tone-green/25",
  warning: "bg-tone-amber/14 text-warning ring-tone-amber/30",
  danger: "bg-destructive/10 text-destructive-text ring-destructive/25",
  info: "bg-tone-blue/12 text-foreground ring-tone-blue/25",
  accent: "bg-tone-violet/12 text-foreground ring-tone-violet/25",
}

export const Badge = <M>(h: Html.H<M>, tone: Tone = "neutral") =>
  h.span.class(
    "inline-flex h-[1.2rem] w-fit shrink-0 items-center gap-1.5 rounded-(--radius-chip) px-1.5 text-meta whitespace-nowrap ring-1 ring-inset",
    tone === "neutral" ? "text-muted-foreground ring-line" : CHIP[tone],
  )

export const StatusChip = <M>(h: Html.H<M>, tone: Tone) =>
  h.span
    .class("inline-flex h-6 w-fit shrink-0 items-center gap-1.5 rounded-(--radius-chip) px-2 text-meta whitespace-nowrap tabular-nums ring-1 ring-inset", CHIP[tone])
    .children(h.span.attr("aria-hidden", "true").class("size-1.5 shrink-0 rounded-full bg-current"))
