import { UiSchema } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Schema } from "effect"

import { IconBadge, type IconTone } from "./Badge.ts"
import type { IconData } from "./Icon.ts"

export const ChartTone = Schema.Literals(["trend", "positive", "warning", "danger", "neutral"])
export type ChartTone = typeof ChartTone.Type

const STROKE: Readonly<Record<ChartTone, string>> = {
  trend: "stroke-(--chart-1)",
  positive: "stroke-tone-green",
  warning: "stroke-tone-amber",
  danger: "stroke-tone-red",
  neutral: "stroke-muted-foreground",
}

const FILL: Readonly<Record<ChartTone, string>> = {
  trend: "fill-(--chart-1)",
  positive: "fill-tone-green",
  warning: "fill-tone-amber",
  danger: "fill-tone-red",
  neutral: "fill-muted-foreground",
}

const STOP: Readonly<Record<ChartTone, string>> = {
  trend: "[stop-color:var(--chart-1)]",
  positive: "[stop-color:var(--tone-green)]",
  warning: "[stop-color:var(--tone-amber)]",
  danger: "[stop-color:var(--tone-red)]",
  neutral: "[stop-color:var(--muted-foreground)]",
}

const DOT: Readonly<Record<ChartTone, string>> = {
  trend: "bg-(--chart-1)",
  positive: "bg-tone-green",
  warning: "bg-tone-amber",
  danger: "bg-tone-red",
  neutral: "bg-muted-foreground",
}

export const SLICE_FILLS = ["fill-(--chart-1)", "fill-(--chart-2)", "fill-(--chart-3)", "fill-(--chart-4)", "fill-(--chart-5)"] as const
export const SLICE_SWATCHES = ["bg-(--chart-1)", "bg-(--chart-2)", "bg-(--chart-3)", "bg-(--chart-4)", "bg-(--chart-5)"] as const

export const ChartPoint = Schema.Struct({ label: Schema.String, position: Schema.NullOr(Schema.Number), shown: Schema.String, exact: Schema.String })
export type ChartPoint = typeof ChartPoint.Type

export const ChartProps = Schema.Struct({
  id: Schema.String,
  kind: Schema.Literals(["line", "area", "bar"]),
  name: Schema.String,
  points: Schema.Array(ChartPoint),
  scale: Schema.Tuple([Schema.Number, Schema.Number]),
  unit: Schema.String,
  tone: ChartTone,
  height: Schema.Literals(["sm", "md", "lg"]),
  highlight: Schema.NullOr(Schema.Number),
})
export type ChartProps = typeof ChartProps.Type

export const ChartMessage = UiSchema.TaggedEnum({
  EnteredPoint: { index: Schema.Number },
  LeftPlot: {},
})

const HEIGHT = { sm: "h-40", md: "h-56", lg: "h-64 sm:h-72" } as const

const shortLabel = (label: string): string => label.replace(/^\w+ of /, "")

const domainOf = (props: ChartProps): readonly [number, number] => {
  const [low, high] = props.scale
  const [from, to] = props.kind === "bar" ? [Math.min(0, low), Math.max(0, high)] : [low, high]
  return from === to ? [from - 1, to + 1] : [from, to]
}

const ticksOf = ([from, to]: readonly [number, number], unit: string): readonly { readonly at: number; readonly text: string }[] => {
  const steps = unit === "%" ? Math.min(4, Math.max(1, Math.round(to - from))) : 4
  return Array.from({ length: steps + 1 }, (_, index) => {
    const value = from + ((to - from) * index) / steps
    const rounded = Math.abs(to - from) >= 10 || unit === "%" ? Math.round(value) : Math.round(value * 100) / 100
    return { at: index / steps, text: `${rounded.toLocaleString("en")}${unit}` }
  })
}

const xOf = (props: ChartProps, index: number): number => {
  const count = props.points.length
  if (props.kind === "bar") return ((index + 0.5) / count) * 100
  return count <= 1 ? 50 : (index / (count - 1)) * 100
}

const yOf = ([from, to]: readonly [number, number], value: number): number => (1 - (value - from) / (to - from)) * 100

const segments = (props: ChartProps, domain: readonly [number, number]): readonly (readonly (readonly [number, number])[])[] => {
  const runs: (readonly [number, number])[][] = []
  let run: (readonly [number, number])[] = []
  props.points.forEach((point, index) => {
    if (point.position === null) {
      if (run.length > 0) runs.push(run)
      run = []
      return
    }
    run.push([xOf(props, index), yOf(domain, point.position)])
  })
  if (run.length > 0) runs.push(run)
  return runs
}

const pathOf = (run: readonly (readonly [number, number])[]): string => run.map(([x, y], index) => `${index === 0 ? "M" : "L"}${x.toFixed(3)},${y.toFixed(3)}`).join(" ")

const areaOf = (run: readonly (readonly [number, number])[], base: number): string => {
  const first = run[0]
  const last = run.at(-1)
  if (first === undefined || last === undefined) return ""
  return `${pathOf(run)} L${last[0].toFixed(3)},${base.toFixed(3)} L${first[0].toFixed(3)},${base.toFixed(3)} Z`
}

const labelEvery = (count: number): number => Math.max(1, Math.ceil(count / 6))

export const Chart = Html.component({
  name: "Chart",
  props: ChartProps,
  model: Schema.Struct({ hover: Schema.NullOr(Schema.Number) }),
  message: ChartMessage,
  restore: false,
}).make({
  init: () => ({ hover: null }),
  update: ($, message) =>
    ChartMessage.match(message, {
      EnteredPoint: ({ index }) => $.evolve({ hover: index }),
      LeftPlot: () => $.evolve({ hover: null }),
    }),
  view: (h, model) => {
    const props = h.props
    const domain = domainOf(props)
    const ticks = ticksOf(domain, props.unit)
    const runs = segments(props, domain)
    const base = yOf(domain, Math.max(domain[0], Math.min(domain[1], 0)))
    const active = model.hover ?? props.highlight
    const focus = active === null ? undefined : props.points[active]
    const width = props.points.length === 0 ? 100 : 100 / props.points.length
    const every = labelEvery(props.points.length)
    const gradient = `chart-fill-${props.id}`
    return h.figure.attr("aria-label", props.name).class("flex min-w-0 flex-col gap-1.5").children(
      h.div.class("grid min-w-0 grid-cols-[auto_minmax(0,1fr)] gap-x-2").children(
        h.div.attr("aria-hidden", "true").class("relative w-12", HEIGHT[props.height]).children(
          ticks.map((tick) =>
            h.span
              .key(String(tick.at))
              .class("absolute end-0 -translate-y-1/2 text-meta text-muted-foreground tabular-nums")
              .style({ top: `${(1 - tick.at) * 100}%` })
              .children(tick.text),
          ),
        ),
        h.div.class("relative min-w-0", HEIGHT[props.height]).children(
          h.svg
            .attrs({ viewBox: "0 0 100 100", preserveAspectRatio: "none", role: "img", "aria-hidden": "true" })
            .class("absolute inset-0 size-full overflow-visible")
            .on("pointerleave", ChartMessage.LeftPlot())
            .children(
              h.defs.children(
                h.linearGradient.attrs({ id: gradient, x1: "0", y1: "0", x2: "0", y2: "1" }).children(
                  h.stop.attrs({ offset: "0%", "stop-opacity": "0.28" }).class(STOP[props.tone]),
                  h.stop.attrs({ offset: "100%", "stop-opacity": "0" }).class(STOP[props.tone]),
                ),
              ),
              h.g.children(
                ticks.map((tick) =>
                  h.line
                    .key(String(tick.at))
                    .attrs({ x1: "0", x2: "100", y1: String((1 - tick.at) * 100), y2: String((1 - tick.at) * 100), "vector-effect": "non-scaling-stroke", "stroke-dasharray": "2 4" })
                    .class("stroke-line"),
                ),
              ),
              props.kind === "bar"
                ? h.g.children(
                    props.points.map((point, index) => {
                      const top = point.position === null ? base : yOf(domain, point.position)
                      const y = Math.min(top, base)
                      const lead = index === active || (active === null && index === props.points.length - 1)
                      return point.position === null
                        ? h.rect.key(String(index)).attrs({ x: String(xOf(props, index) - width * 0.35), y: String(base - 2), width: String(width * 0.7), height: "2" }).class("fill-muted")
                        : h.rect
                            .key(String(index))
                            .attrs({ x: String(xOf(props, index) - width * 0.35), y: String(y), width: String(width * 0.7), height: String(Math.max(0.6, Math.abs(base - top))), rx: "0.6", "fill-opacity": lead ? "1" : "0.55" })
                            .class(FILL[props.tone], "transition-[fill-opacity] duration-150")
                    }),
                  )
                : h.g.children(
                    runs.map((run, index) => h.path.key(`area-${index}`).attrs({ d: areaOf(run, base), fill: `url(#${gradient})`, stroke: "none", "fill-opacity": props.kind === "area" ? "1" : "0.55" })),
                    runs.map((run, index) =>
                      h.path
                        .key(`line-${index}`)
                        .attrs({ d: pathOf(run), fill: "none", "stroke-width": "2", "stroke-linejoin": "round", "stroke-linecap": "round", "vector-effect": "non-scaling-stroke" })
                        .class(STROKE[props.tone]),
                    ),
                  ),
              focus === undefined || active === null || props.kind === "bar"
                ? null
                : h.line
                    .attrs({ x1: String(xOf(props, active)), x2: String(xOf(props, active)), y1: "0", y2: "100", "vector-effect": "non-scaling-stroke", "stroke-dasharray": "3 3" })
                    .class("stroke-muted-foreground/50"),
              h.g.children(
                props.points.map((_, index) =>
                  h.rect
                    .key(String(index))
                    .attrs({ x: String(props.kind === "bar" ? xOf(props, index) - width / 2 : xOf(props, index) - width / 2), y: "0", width: String(width), height: "100", fill: "transparent" })
                    .on("pointerenter", ChartMessage.EnteredPoint({ index })),
                ),
              ),
            ),
          focus === undefined || active === null || focus.position === null || props.kind === "bar"
            ? null
            : h.span
                .attr("aria-hidden", "true")
                .class("pointer-events-none absolute size-2.5 -translate-x-1/2 -translate-y-1/2 rounded-full ring-2 ring-card", DOT[props.tone])
                .style({ left: `${xOf(props, active)}%`, top: `${yOf(domain, focus.position)}%` }),
          focus === undefined || active === null || model.hover === null
            ? null
            : h.div
                .attr("role", "status")
                .class("pointer-events-none absolute top-1 z-10 min-w-36 -translate-x-1/2 rounded-(--radius-row) border border-(--panel-border) bg-popover px-2.5 py-1.5 text-meta shadow-popup")
                .style({ left: `${Math.min(88, Math.max(12, xOf(props, active)))}%` })
                .children(
                  h.div.class("text-muted-foreground").children(focus.label),
                  h.div.class("flex items-baseline justify-between gap-3").children(
                    h.span.class("text-muted-foreground").children(props.name),
                    h.span.class("font-mono text-foreground tabular-nums").children(focus.shown, focus.position === null || focus.shown === focus.exact ? "" : h.span.class("text-muted-foreground").children(` (${focus.exact})`)),
                  ),
                ),
        ),
      ),
      h.div.attr("aria-hidden", "true").class("relative ms-14 h-5").children(
        props.points.flatMap((point, index) =>
          index % every === 0 || index === props.points.length - 1
            ? [
                h.span
                  .key(String(index))
                  .class(
                    "absolute text-meta whitespace-nowrap text-muted-foreground",
                    index === 0 ? "translate-x-0" : index === props.points.length - 1 ? "-translate-x-full" : "-translate-x-1/2",
                  )
                  .style({ left: `${xOf(props, index)}%` })
                  .children(shortLabel(point.label)),
              ]
            : [],
        ),
      ),
      h.table.class("sr-only").children(
        h.caption.children(props.name),
        h.tbody.children(props.points.map((point, index) => h.tr.key(String(index)).children(h.th.attr("scope", "row").children(point.label), h.td.children(point.shown)))),
      ),
    )
  },
})

export interface SparklineOptions {
  readonly values: readonly (number | null)[]
  readonly tone?: ChartTone
  readonly label: string
  readonly class?: string
}

export const Sparkline = <M>(h: Html.H<M>, options: SparklineOptions) => {
  const known = options.values.flatMap((value) => (value === null ? [] : [value]))
  const low = Math.min(...known)
  const high = Math.max(...known)
  const span = high - low === 0 ? 1 : high - low
  const count = options.values.length
  const points = options.values.flatMap((value, index) => (value === null ? [] : [`${count <= 1 ? 50 : (index / (count - 1)) * 100},${(1 - (value - low) / span) * 90 + 5}`]))
  const last = points.at(-1)
  const tone = options.tone ?? "trend"
  return h.svg
    .attrs({ viewBox: "0 0 100 100", preserveAspectRatio: "none", role: "img", "aria-label": options.label })
    .class("overflow-visible", options.class ?? "h-8 w-24")
    .children(
      known.length < 2 ? null : h.polyline.attrs({ points: points.join(" "), fill: "none", "stroke-width": "1.75", "stroke-linejoin": "round", "stroke-linecap": "round", "vector-effect": "non-scaling-stroke" }).class(STROKE[tone]),
      last === undefined ? null : h.circle.attrs({ cx: last.split(",")[0] ?? "100", cy: last.split(",")[1] ?? "50", r: "3.5", "vector-effect": "non-scaling-stroke" }).class(FILL[tone]),
    )
}

export interface DonutSlice {
  readonly label: string
  readonly value: number
  readonly exact: string
  readonly share: string
}

const arc = (from: number, to: number): string => {
  const point = (turn: number, radius: number) => [50 + radius * Math.sin(turn * 2 * Math.PI), 50 - radius * Math.cos(turn * 2 * Math.PI)] as const
  const sweep = to - from
  if (sweep >= 0.9999) return "M50,4 A46,46 0 1,1 49.99,4 L49.99,26 A24,24 0 1,0 50,26 Z"
  const large = sweep > 0.5 ? 1 : 0
  const [x1, y1] = point(from, 46)
  const [x2, y2] = point(to, 46)
  const [x3, y3] = point(to, 26)
  const [x4, y4] = point(from, 26)
  return `M${x1},${y1} A46,46 0 ${large},1 ${x2},${y2} L${x3},${y3} A26,26 0 ${large},0 ${x4},${y4} Z`
}

export const Donut = <M>(h: Html.H<M>, options: { readonly label: string; readonly slices: readonly DonutSlice[] }) => {
  const total = options.slices.reduce((sum, slice) => sum + slice.value, 0)
  let at = 0
  const arcs = options.slices.map((slice, index) => {
    const from = at
    at += total === 0 ? 0 : slice.value / total
    return h.path
      .key(slice.label)
      .attrs({ d: arc(from, at), "stroke-width": "1" })
      .class(SLICE_FILLS[index % SLICE_FILLS.length] ?? "fill-(--chart-1)", "stroke-card")
  })
  return h.div.attr("data-view", "pie").class("grid items-center gap-4 sm:grid-cols-[minmax(0,12rem)_minmax(0,1fr)]").children(
    h.svg.attrs({ viewBox: "0 0 100 100", role: "img", "aria-label": options.label }).class("mx-auto size-44").children(arcs),
    h.table.attr("aria-label", `${options.label}, by part`).class("w-full text-meta tabular-nums").children(
      h.tbody.children(
        options.slices.map((slice, index) =>
          h.tr.key(slice.label).class("border-b border-line last:border-b-0").children(
            h.th.attr("scope", "row").class("py-1.5 pe-2 text-start font-normal").children(
              h.span.class("flex min-w-0 items-center gap-2").children(
                h.span.attr("aria-hidden", "true").class("size-2.5 shrink-0 rounded-[3px]", SLICE_SWATCHES[index % SLICE_SWATCHES.length] ?? ""),
                h.span.class("truncate").children(slice.label),
              ),
            ),
            h.td.class("py-1.5 text-end").children(slice.exact),
            h.td.class("w-16 py-1.5 text-end text-muted-foreground").children(slice.share),
          ),
        ),
      ),
    ),
  )
}

export const Meter = <M>(h: Html.H<M>, options: { readonly ratio: number; readonly lead?: boolean; readonly tone?: ChartTone }) =>
  h.span.attr("aria-hidden", "true").class("relative hidden h-1.5 w-24 overflow-hidden rounded-full bg-muted sm:inline-block").children(
    h.span
      .class("absolute inset-y-0 start-0 rounded-full", options.lead === true ? DOT[options.tone ?? "trend"] : "bg-muted-foreground/45")
      .style({ width: `${Math.max(2, Math.min(100, options.ratio * 100))}%` }),
  )

export type KpiTone = "neutral" | "trend" | "positive" | "warning" | "danger"

const KPI_RAIL: Readonly<Record<KpiTone, string>> = {
  neutral: "bg-line",
  trend: "bg-(--chart-1)",
  positive: "bg-tone-green",
  warning: "bg-tone-amber",
  danger: "bg-tone-red",
}

const KPI_TEXT: Readonly<Record<KpiTone, string>> = {
  neutral: "text-foreground",
  trend: "text-foreground",
  positive: "text-success",
  warning: "text-warning",
  danger: "text-destructive-text",
}

export interface KpiTileOptions {
  readonly label: string
  readonly value: string
  readonly unit?: string
  readonly sub?: string
  readonly icon?: IconData
  readonly tone?: KpiTone
  readonly trend?: readonly (number | null)[]
}

const KPI_ICON_TONE: Readonly<Record<KpiTone, IconTone>> = {
  neutral: "blue",
  trend: "violet",
  positive: "green",
  warning: "amber",
  danger: "rose",
}

export const KpiTile = <M>(h: Html.H<M>, options: KpiTileOptions) => {
  const tone = options.tone ?? "neutral"
  return h.section.attr("data-kpi", options.label).class("relative flex h-full min-w-0 flex-col justify-between gap-3 overflow-hidden rounded-2xl border border-(--panel-border) bg-card p-4 shadow-(--panel-shadow)").children(
    h.span.attr("aria-hidden", "true").class("absolute inset-y-3 start-0 w-0.5 rounded-full", KPI_RAIL[tone]),
    h.div.class("flex min-w-0 items-center gap-2.5").children(
      options.icon === undefined ? null : IconBadge(h, options.icon, KPI_ICON_TONE[tone], "md"),
      h.h3.class("min-w-0 flex-1 truncate text-meta text-muted-foreground").children(options.label),
    ),
    h.div.class("flex flex-col gap-1").children(
      h.div.class("flex items-end justify-between gap-3").children(
        h.p.class("text-figure tabular-nums [overflow-wrap:anywhere]", KPI_TEXT[tone]).children(options.value, options.unit === undefined ? null : h.span.class("ms-1 text-body tracking-normal text-muted-foreground").children(options.unit)),
        options.trend === undefined || options.trend.filter((value) => value !== null).length < 2 ? null : Sparkline(h, { values: options.trend, tone: tone === "neutral" ? "trend" : tone, label: `${options.label} trend`, class: "mb-1 h-8 w-20 shrink-0" }),
      ),
      options.sub === undefined ? null : h.p.class("truncate text-meta text-muted-foreground tabular-nums").children(options.sub),
    ),
  )
}

export const LiveDot = <M>(h: Html.H<M>, tone: "live" | "quiet" = "live") =>
  h.span.attr("aria-hidden", "true").class("relative flex size-2").children(
    tone === "live" ? h.span.class("absolute inline-flex size-full animate-ping rounded-full bg-tone-green opacity-60 motion-reduce:animate-none") : null,
    h.span.class("relative inline-flex size-2 rounded-full", tone === "live" ? "bg-tone-green" : "bg-muted-foreground"),
  )
