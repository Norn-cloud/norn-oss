import { Mount, type View } from "@effect/ui"
import type { Html } from "@effect/ui/html"
import { Effect, Schema, Stream } from "effect"
import { Maximize, Minus, Plus } from "lucide"

import type { Layout } from "#domain/GraphLayout"
import { Icon } from "#ui"

const MIN = 0.2
const MAX = 2.5
const PAD = 32

const clamp = (value: number, low: number, high: number): number => Math.min(Math.max(value, low), high)

export const PanZoom = Mount.makeStream(
  "PanZoom",
  { args: { fitKey: Schema.String, width: Schema.Number, height: Schema.Number } },
  (node: HTMLElement, initial, changes) =>
    Stream.callback<never>(() =>
      Effect.gen(function* () {
        const window = node.ownerDocument.defaultView
        let args = initial
        let scale = 1
        let x = 0
        let y = 0
        let touched = false
        let pan: { readonly id: number; readonly x: number; readonly y: number; readonly fromX: number; readonly fromY: number } | null = null
        const viewport = () => node.querySelector<HTMLElement>("[data-viewport]")
        const apply = () => {
          const target = viewport()
          if (target === null) return
          target.style.transform = `translate(${x}px, ${y}px) scale(${scale})`
          node.dataset["zoom"] = String(Math.round(scale * 100))
        }
        const fit = () => {
          const width = node.clientWidth
          const height = node.clientHeight
          if (width === 0 || height === 0) return
          scale = clamp(Math.min((width - PAD * 2) / Math.max(args.width, 1), (height - PAD * 2) / Math.max(args.height, 1)), MIN, 1.25)
          x = (width - args.width * scale) / 2
          y = (height - args.height * scale) / 2
          apply()
        }
        const zoomAt = (px: number, py: number, factor: number) => {
          const next = clamp(scale * factor, MIN, MAX)
          x = px - ((px - x) * next) / scale
          y = py - ((py - y) * next) / scale
          scale = next
          touched = true
          apply()
        }
        const center = (factor: number) => zoomAt(node.clientWidth / 2, node.clientHeight / 2, factor)
        const onWheel = (event: WheelEvent) => {
          event.preventDefault()
          const rect = node.getBoundingClientRect()
          zoomAt(event.clientX - rect.left, event.clientY - rect.top, Math.exp(-event.deltaY * 0.0015))
        }
        const onDown = (event: PointerEvent) => {
          if (event.button !== 0 || !(event.target instanceof Element) || event.target.closest("[data-graph-node], button, a, input") !== null) return
          pan = { id: event.pointerId, x: event.clientX, y: event.clientY, fromX: x, fromY: y }
          node.setPointerCapture(event.pointerId)
          node.dataset["panning"] = ""
        }
        const onMove = (event: PointerEvent) => {
          if (pan === null || event.pointerId !== pan.id) return
          x = pan.fromX + event.clientX - pan.x
          y = pan.fromY + event.clientY - pan.y
          touched = true
          apply()
        }
        const onUp = (event: PointerEvent) => {
          if (pan === null || event.pointerId !== pan.id) return
          pan = null
          delete node.dataset["panning"]
          if (node.hasPointerCapture(event.pointerId)) node.releasePointerCapture(event.pointerId)
        }
        const onClick = (event: MouseEvent) => {
          if (!(event.target instanceof Element)) return
          const control = event.target.closest<HTMLElement>("[data-zoom]")
          if (control === null || !node.contains(control)) return
          const kind = control.dataset["zoom"]
          if (kind === "in") center(1.25)
          else if (kind === "out") center(0.8)
          else {
            touched = false
            fit()
          }
        }
        const onKey = (event: KeyboardEvent) => {
          if (event.target !== node) return
          const step = 48
          const moves: Readonly<Record<string, () => void>> = {
            "+": () => center(1.25),
            "=": () => center(1.25),
            "-": () => center(0.8),
            "0": () => {
              touched = false
              fit()
            },
            ArrowLeft: () => {
              x += step
              apply()
            },
            ArrowRight: () => {
              x -= step
              apply()
            },
            ArrowUp: () => {
              y += step
              apply()
            },
            ArrowDown: () => {
              y -= step
              apply()
            },
          }
          const move = moves[event.key]
          if (move === undefined) return
          event.preventDefault()
          move()
        }
        const observer = window === null ? null : new window.ResizeObserver(() => {
          if (!touched) fit()
        })
        yield* Effect.acquireRelease(
          Effect.sync(() => {
            node.addEventListener("wheel", onWheel, { passive: false })
            node.addEventListener("pointerdown", onDown)
            node.addEventListener("pointermove", onMove)
            node.addEventListener("pointerup", onUp)
            node.addEventListener("pointercancel", onUp)
            node.addEventListener("click", onClick)
            node.addEventListener("keydown", onKey)
            observer?.observe(node)
            fit()
          }),
          () =>
            Effect.sync(() => {
              node.removeEventListener("wheel", onWheel)
              node.removeEventListener("pointerdown", onDown)
              node.removeEventListener("pointermove", onMove)
              node.removeEventListener("pointerup", onUp)
              node.removeEventListener("pointercancel", onUp)
              node.removeEventListener("click", onClick)
              node.removeEventListener("keydown", onKey)
              observer?.disconnect()
            }),
        )
        yield* Stream.runForEach(changes, (next) =>
          Effect.sync(() => {
            const refit = next.fitKey !== args.fitKey
            args = next
            if (refit) {
              touched = false
              fit()
            }
          }),
        )
      }),
    ),
)

export interface GraphEdgeView {
  readonly id: string
  readonly label: string | null
  readonly emphasis: "normal" | "strong" | "faint"
}

const ZoomButton = <M>(h: Html.H<M>, kind: "in" | "out" | "fit", label: string) =>
  h.button
    .attr("type", "button")
    .attr("data-zoom", kind)
    .attr("aria-label", label)
    .attr("title", label)
    .class("flex size-8 items-center justify-center rounded-full text-foreground outline-none hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring max-sm:size-11")
    .children(Icon(h, kind === "in" ? Plus : kind === "out" ? Minus : Maximize))

export const GraphCanvas = <M, C extends View.Children<M>>(
  h: Html.H<M>,
  options: {
    readonly label: string
    readonly layout: Layout
    readonly fitKey: string
    readonly edges: ReadonlyMap<string, GraphEdgeView>
    readonly nodes: C
    readonly class?: string
  },
) =>
  h.div
    .attr("role", "group")
    .attr("aria-label", `${options.label}. Drag the background to pan, scroll to zoom; with focus here, use the arrow keys, plus, minus and 0 to fit.`)
    .attr("tabindex", "0")
    .attr("data-graph", "")
    .class(
      "relative cursor-grab touch-none overflow-hidden rounded-(--radius-well) border border-(--well-border) bg-(--well) bg-[radial-gradient(var(--line)_1px,transparent_1px)] bg-size-[18px_18px] outline-none select-none focus-visible:outline-2 focus-visible:outline-ring data-panning:cursor-grabbing",
      options.class ?? "h-[min(70dvh,640px)] min-h-[360px]",
    )
    .onMount(PanZoom({ fitKey: options.fitKey, width: options.layout.width, height: options.layout.height }))
    .children(
      h.div
        .attr("data-viewport", "")
        .class("absolute top-0 origin-top-left")
        .style({ left: "0px", width: `${options.layout.width}px`, height: `${options.layout.height}px` })
        .children(
          h.svg
            .attr("aria-hidden", "true")
            .attr("width", String(options.layout.width))
            .attr("height", String(options.layout.height))
            .class("pointer-events-none absolute inset-0 overflow-visible")
            .children(
              h.defs.children(
                h.marker
                  .attr("id", "graph-arrow")
                  .attr("viewBox", "0 0 10 10")
                  .attr("refX", "9")
                  .attr("refY", "5")
                  .attr("markerWidth", "7")
                  .attr("markerHeight", "7")
                  .attr("orient", "auto-start-reverse")
                  .children(h.path.attr("d", "M 0 0 L 10 5 L 0 10 z").class("fill-(--edge)")),
              ),
              options.layout.edges.map((edge) => {
                const view = options.edges.get(edge.id)
                const emphasis = view?.emphasis ?? "normal"
                return h.g.key(edge.id).children(
                  h.path
                    .attr("d", edge.path)
                    .attr("fill", "none")
                    .attr("marker-end", "url(#graph-arrow)")
                    .class(emphasis === "strong" ? "stroke-(--edge-active) stroke-2" : emphasis === "faint" ? "stroke-(--edge) opacity-35" : "stroke-(--edge) stroke-[1.5]"),
                  view?.label === null || view?.label === undefined
                    ? null
                    : h.svgText
                        .attr("x", String(edge.labelX))
                        .attr("y", String(edge.labelY))
                        .attr("text-anchor", "middle")
                        .attr("dominant-baseline", "middle")
                        .class("fill-muted-foreground text-meta [paint-order:stroke] stroke-(--well) stroke-[4px]", emphasis === "faint" && "opacity-50")
                        .children(view.label),
                )
              }),
            ),
          options.nodes,
        ),
      h.div.class("absolute end-3 bottom-3 flex items-center gap-0.5 rounded-full border border-(--panel-border) bg-card p-0.5 shadow-control").children(
        ZoomButton(h, "out", "Zoom out"),
        ZoomButton(h, "fit", "Fit to view"),
        ZoomButton(h, "in", "Zoom in"),
      ),
    )

export const nodeStyle = (layout: Layout, id: string): { readonly left: string; readonly top: string } | null => {
  const placed = layout.nodes.get(id)
  return placed === undefined ? null : { left: `${placed.x}px`, top: `${placed.y}px` }
}
