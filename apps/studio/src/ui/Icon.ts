import type { Html } from "@effect/ui/html"
import type { IconNode } from "lucide"

export type IconData = IconNode

const shapeOf = <M>(h: Html.H<M>, tag: string) => {
  switch (tag) {
    case "circle":
      return h.circle
    case "rect":
      return h.rect
    case "line":
      return h.line
    case "polyline":
      return h.polyline
    case "polygon":
      return h.polygon
    case "ellipse":
      return h.ellipse
    default:
      return h.path
  }
}

const textAttributes = (attributes: Readonly<Record<string, string | number | undefined>>): Record<string, string> =>
  Object.fromEntries(Object.entries(attributes).flatMap(([name, value]) => value === undefined ? [] : [[name, String(value)]]))

export const Icon = <M>(h: Html.H<M>, icon: IconData, options: { readonly class?: string; readonly label?: string } = {}) =>
  h.svg
    .attrs({
      viewBox: "0 0 24 24",
      fill: "none",
      stroke: "currentColor",
      "stroke-width": "1.75",
      "stroke-linecap": "round",
      "stroke-linejoin": "round",
    })
    .attrs(options.label === undefined ? { "aria-hidden": "true" } : { role: "img", "aria-label": options.label })
    .class("shrink-0", options.class ?? "size-4")
    .children(icon.map(([tag, attributes]) => shapeOf(h, tag).attrs(textAttributes(attributes))))
