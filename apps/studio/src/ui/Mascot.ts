import type { Html } from "@effect/ui/html"

export type MascotState = "idle" | "thinking" | "answered" | "unavailable" | "asking"

const BODY = "M16 7C23.6 7 27.5 10.6 27.5 18.2C27.5 25.2 23.4 28.4 16 28.4C8.6 28.4 4.5 25.2 4.5 18.2C4.5 10.6 8.4 7 16 7Z"
const THREAD = "M16 7.2V5.1M16 5.1C13.9 4.9 13.6 1.7 16 1.7C18.4 1.7 18.1 4.9 16 5.1"
const EYE_Y = 15.2

const eyes = <M>(h: Html.H<M>, state: MascotState) => {
  switch (state) {
    case "thinking":
      return h.g.attrs({ "data-part": "eyes", fill: "var(--mascot-eye)" }).children(
        h.rect.attrs({ x: "11.4", y: String(EYE_Y - 1.4), width: "3.4", height: "5", rx: "1.7" }),
        h.rect.attrs({ x: "19.2", y: String(EYE_Y - 1.4), width: "3.4", height: "5", rx: "1.7" }),
      )
    case "answered":
      return h.g.attrs({ "data-part": "eyes", fill: "none", stroke: "var(--mascot-eye)", "stroke-linecap": "round", "stroke-width": "2" }).children(
        h.path.attrs({ d: `M10.2 ${EYE_Y + 4.2}Q12.1 ${EYE_Y + 1.2} 14 ${EYE_Y + 4.2}` }),
        h.path.attrs({ d: `M18 ${EYE_Y + 4.2}Q19.9 ${EYE_Y + 1.2} 21.8 ${EYE_Y + 4.2}` }),
        h.path.attrs({ d: `M14.2 ${EYE_Y + 7.6}Q16 ${EYE_Y + 9} 17.8 ${EYE_Y + 7.6}`, "stroke-width": "1.5" }),
      )
    case "unavailable":
      return h.g.attrs({ "data-part": "eyes", fill: "var(--mascot-eye)" }).children(
        h.rect.attrs({ x: "10.2", y: String(EYE_Y + 3.2), width: "3.8", height: "1.8", rx: "0.9" }),
        h.rect.attrs({ x: "18", y: String(EYE_Y + 3.2), width: "3.8", height: "1.8", rx: "0.9" }),
      )
    case "asking":
      return h.g.attrs({ "data-part": "eyes", fill: "var(--mascot-eye)" }).children(
        h.circle.attrs({ cx: "12.1", cy: String(EYE_Y + 3), r: "2.2" }),
        h.circle.attrs({ cx: "19.9", cy: String(EYE_Y + 3), r: "2.2" }),
      )
    default:
      return h.g.attrs({ "data-part": "eyes", fill: "var(--mascot-eye)" }).children(
        h.rect.attrs({ x: "10.4", y: String(EYE_Y), width: "3.4", height: "6", rx: "1.7" }),
        h.rect.attrs({ x: "18.2", y: String(EYE_Y), width: "3.4", height: "6", rx: "1.7" }),
      )
  }
}

export interface MascotOptions {
  readonly state?: MascotState
  readonly size?: number
  readonly label?: string
  readonly class?: string
}

export const Mascot = <M>(h: Html.H<M>, options: MascotOptions = {}) => {
  const state = options.state ?? "idle"
  const size = options.size ?? 28
  const base = h.svg
    .attrs({
      "data-slot": "mascot",
      "data-state": state,
      viewBox: "0 0 32 32",
      width: String(size),
      height: String(size),
    })
    .attrs(options.label === undefined ? { "aria-hidden": "true" } : { role: "img", "aria-label": options.label })
    .class("shrink-0 overflow-visible text-(--mascot-body) rtl:-scale-x-100", options.class)
  return base.children(
    h.path.attrs({ d: THREAD, fill: "none", stroke: "currentColor", "stroke-width": "1.9", "stroke-linecap": "round", "stroke-linejoin": "round" }),
    h.path.attrs({ d: BODY, fill: "currentColor" }),
    eyes(h, state),
  )
}
