import type { Html } from "@effect/ui/html"

export type MascotState = "idle" | "thinking" | "answered" | "unavailable" | "asking"
export type MascotVariant = "pebble" | "loom" | "drop" | "dot"

export const MASCOT_STATES: readonly MascotState[] = ["idle", "thinking", "answered", "unavailable", "asking"]
export const MASCOT_VARIANTS: readonly MascotVariant[] = ["pebble", "loom", "drop", "dot"]

export interface MascotOptions {
  readonly state?: MascotState
  readonly variant?: MascotVariant
  readonly tone?: "brand" | "ink"
  readonly size?: number
  readonly label?: string
  readonly class?: string
}

const BODY: Readonly<Record<MascotVariant, { readonly body: string; readonly thread: string; readonly mark?: string; readonly eyeY: number }>> = {
  pebble: {
    body: "M16 7C23.6 7 27.5 10.6 27.5 18.2C27.5 25.2 23.4 28.4 16 28.4C8.6 28.4 4.5 25.2 4.5 18.2C4.5 10.6 8.4 7 16 7Z",
    thread: "M16 7.2V5.1M16 5.1C13.9 4.9 13.6 1.7 16 1.7C18.4 1.7 18.1 4.9 16 5.1",
    eyeY: 15.2,
  },
  loom: {
    body: "M16 4.6C23.4 4.6 28.6 9.8 28.6 17.2C28.6 24.6 23.4 29.4 16 29.4C8.6 29.4 3.4 24.6 3.4 17.2C3.4 9.8 8.6 4.6 16 4.6Z",
    thread: "M27.6 11.6C29.2 12.2 30.4 11.4 30.8 9.6",
    mark: "M5.6 11.6C10.8 9.4 21.2 9.4 27.6 11.6",
    eyeY: 15.6,
  },
  drop: {
    body: "M16 4.2C19.4 8.4 27.2 13.8 27.2 20.4C27.2 26 22.6 29.4 16 29.4C9.4 29.4 4.8 26 4.8 20.4C4.8 13.8 12.6 8.4 16 4.2Z",
    thread: "M16 4.4C16.6 2.6 18.4 1.6 20.2 2.2",
    eyeY: 17.6,
  },
  dot: {
    body: "M16 5.4C23.8 5.4 28.2 9.2 28.2 16.8C28.2 24.4 23.8 28.2 16 28.2C8.2 28.2 3.8 24.4 3.8 16.8C3.8 9.2 8.2 5.4 16 5.4Z",
    thread: "M16 5.6V3.4M13.6 3.2C14.8 2 17.2 2 18.4 3.2",
    eyeY: 13.8,
  },
}

const Eyes = <M>(h: Html.H<M>, state: MascotState, y: number, eyeClass: string) => {
  switch (state) {
    case "idle":
      return h.g.attr("data-part", "eyes").class(eyeClass).children(
        h.rect.attrs({ x: "10.4", y: String(y), width: "3.4", height: "6", rx: "1.7" }),
        h.rect.attrs({ x: "18.2", y: String(y), width: "3.4", height: "6", rx: "1.7" }),
      )
    case "thinking":
      return h.g.attr("data-part", "eyes").class(eyeClass).children(
        h.rect.attrs({ x: "11.4", y: String(y - 1.4), width: "3.4", height: "5", rx: "1.7" }),
        h.rect.attrs({ x: "19.2", y: String(y - 1.4), width: "3.4", height: "5", rx: "1.7" }),
      )
    case "answered":
      return h.g.attr("data-part", "eyes").attrs({ fill: "none", "stroke-linecap": "round", "stroke-width": "2" }).class(eyeClass).children(
        h.path.attrs({ d: `M10.2 ${y + 4.2}Q12.1 ${y + 1.2} 14 ${y + 4.2}` }),
        h.path.attrs({ d: `M18 ${y + 4.2}Q19.9 ${y + 1.2} 21.8 ${y + 4.2}` }),
        h.path.attrs({ d: `M14.2 ${y + 7.6}Q16 ${y + 9} 17.8 ${y + 7.6}`, "stroke-width": "1.5" }),
      )
    case "unavailable":
      return h.g.attr("data-part", "eyes").class(eyeClass).children(
        h.rect.attrs({ x: "10.2", y: String(y + 3.2), width: "3.8", height: "1.8", rx: "0.9" }),
        h.rect.attrs({ x: "18", y: String(y + 3.2), width: "3.8", height: "1.8", rx: "0.9" }),
      )
    case "asking":
      return h.g.attr("data-part", "eyes").class(eyeClass).children(
        h.circle.attrs({ cx: "12.1", cy: String(y + 3), r: "2.2" }),
        h.circle.attrs({ cx: "19.9", cy: String(y + 3), r: "2.2" }),
      )
  }
}

export const Mascot = <M>(h: Html.H<M>, options: MascotOptions = {}) => {
  const state = options.state ?? "idle"
  const variant = options.variant ?? "pebble"
  const tone = options.tone ?? "brand"
  const size = String(options.size ?? 28)
  const spec = BODY[variant]
  const ink = tone === "ink"
  const eyeClass = ink ? "fill-card stroke-card" : "fill-(--mascot-eye) stroke-(--mascot-eye)"
  return h.svg
    .attr("data-slot", "mascot")
    .attr("data-state", state)
    .attr("data-variant", variant)
    .attr("data-tone", tone)
    .attrs({ viewBox: "0 0 32 32", width: size, height: size })
    .attrs(options.label === undefined ? { "aria-hidden": "true" } : { role: "img", "aria-label": options.label })
    .class("shrink-0 overflow-visible rtl:-scale-x-100", ink ? "text-current" : "text-(--mascot-body)", options.class)
    .children(
      h.g.attr("data-part", "figure").children(
        h.path.attr("data-part", "thread").attrs({ d: spec.thread, fill: "none", stroke: "currentColor", "stroke-width": "1.7", "stroke-linecap": "round", "stroke-linejoin": "round" }),
        state === "asking"
          ? h.path.attr("data-part", "hand").attrs({ d: "M26.4 16.4L29.6 10.6", fill: "none", stroke: "currentColor", "stroke-width": "2.6", "stroke-linecap": "round" })
          : null,
        h.path.attr("data-part", "body").attrs({ d: spec.body, fill: "currentColor" }),
        spec.mark === undefined ? null : h.path.attr("data-part", "mark").attrs({ d: spec.mark, fill: "none", "stroke-width": "1.7", "stroke-linecap": "round" }).class(eyeClass),
        Eyes(h, state, spec.eyeY, eyeClass),
      ),
    )
}
