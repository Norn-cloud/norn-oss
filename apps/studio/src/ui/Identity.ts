import type { Html } from "@effect/ui/html"

const hashSeed = (seed: string): number => {
  let value = 2166136261
  for (let index = 0; index < seed.length; index += 1) {
    value ^= seed.charCodeAt(index)
    value = Math.imul(value, 16777619)
  }
  return value >>> 0
}

const pick = (items: readonly string[], hash: number, shift: number, fallback: string): string =>
  items[((hash >>> shift) + items.length) % items.length] ?? fallback

const BACKGROUNDS = ["#dbeafe", "#ede9fe", "#dcfce7", "#fef3c7", "#ffe4e6", "#cffafe", "#fae8ff", "#e0e7ff", "#ffedd5", "#d1fae5"] as const
const SKINS = ["#f8d5c2", "#f1c29b", "#e0a370", "#c68642", "#8d5524", "#fbdcc4"] as const
const HAIR = ["#1e1b2e", "#4a2c2a", "#854d27", "#d97706", "#334155", "#6d28d9"] as const
const SHIRTS = ["#2563eb", "#7c3aed", "#059669", "#d97706", "#e11d48", "#0891b2", "#4f46e5", "#0f172a"] as const

export interface SeedAvatarOptions {
  readonly size?: number
  readonly label?: string
  readonly class?: string
}

export const SeedAvatar = <M>(h: Html.H<M>, seed: string, options: SeedAvatarOptions = {}) => {
  const hash = hashSeed(seed.trim().toLowerCase() || "norn")
  const size = String(options.size ?? 28)
  const bg = pick(BACKGROUNDS, hash, 0, "#dbeafe")
  const skin = pick(SKINS, hash, 4, "#f1c29b")
  const hair = pick(HAIR, hash, 8, "#1e1b2e")
  const shirt = pick(SHIRTS, hash, 12, "#2563eb")
  const hairStyle = (hash >>> 16) % 5
  const eyewear = (hash >>> 20) % 4
  const smile = (hash >>> 23) % 3
  return h.svg
    .attr("data-slot", "seed-avatar")
    .attrs({ viewBox: "0 0 36 36", width: size, height: size })
    .attrs(options.label === undefined ? { "aria-hidden": "true" } : { role: "img", "aria-label": options.label })
    .class("shrink-0 overflow-hidden rounded-full ring-1 ring-black/8 dark:ring-white/12", options.class)
    .children(
      h.rect.attrs({ width: "36", height: "36", rx: "18", fill: bg }),
      h.path.attrs({ d: "M7 36C7.8 29.4 12.2 26.5 18 26.5C23.8 26.5 28.2 29.4 29 36Z", fill: shirt }),
      h.rect.attrs({ x: "15.5", y: "22.5", width: "5", height: "5", rx: "2.5", fill: skin }),
      hairStyle === 0
        ? h.path.attrs({ d: "M8.8 18.2C8.8 10.6 12.6 7.4 18 7.4C23.4 7.4 27.2 10.6 27.2 18.2L26 24.5H10L8.8 18.2Z", fill: hair })
        : hairStyle === 1
          ? h.g.children(
              h.circle.attrs({ cx: "11.5", cy: "11.5", r: "4.6", fill: hair }),
              h.circle.attrs({ cx: "18", cy: "9.4", r: "5.2", fill: hair }),
              h.circle.attrs({ cx: "24.5", cy: "11.5", r: "4.6", fill: hair }),
              h.circle.attrs({ cx: "10", cy: "16.5", r: "3.6", fill: hair }),
              h.circle.attrs({ cx: "26", cy: "16.5", r: "3.6", fill: hair }),
            )
          : null,
      h.circle.attrs({ cx: "18", cy: "17.2", r: "7.6", fill: skin }),
      hairStyle === 2
        ? h.path.attrs({ d: "M10.2 15.8C10.8 10.4 14 8.2 18.4 8.4C22.8 8.6 25.4 11.2 25.8 15.6C23.4 13.4 20.6 12.6 17 12.8C14 13 11.8 14.2 10.2 15.8Z", fill: hair })
        : hairStyle === 3
          ? h.path.attrs({ d: "M10 15.2C10.4 9.8 13.8 7.4 18 7.4C22.2 7.4 25.6 9.8 26 15.2H10Z", fill: hair })
          : hairStyle === 4
            ? h.path.attrs({ d: "M10.4 15.4C11.2 10.2 14.2 8.4 18 8.4C21.8 8.4 24.8 10.2 25.6 15.4C23.6 14 21 13.2 18 13.2C15 13.2 12.4 14 10.4 15.4Z", fill: hair })
            : h.path.attrs({ d: "M10.6 15.5C11.4 10.8 14.2 9.2 18 9.2C21.8 9.2 24.6 10.8 25.4 15.5C23.4 13.6 20.8 12.8 18 12.8C15.2 12.8 12.6 13.6 10.6 15.5Z", fill: hair }),
      eyewear === 1
        ? h.g.attrs({ fill: "none", stroke: "#18181b", "stroke-width": "1.2" }).children(
            h.circle.attrs({ cx: "14.8", cy: "17.4", r: "2.3" }),
            h.circle.attrs({ cx: "21.2", cy: "17.4", r: "2.3" }),
            h.path.attrs({ d: "M17.1 17.4H18.9" }),
            h.circle.attrs({ cx: "14.8", cy: "17.4", r: "0.9", fill: "#18181b", stroke: "none" }),
            h.circle.attrs({ cx: "21.2", cy: "17.4", r: "0.9", fill: "#18181b", stroke: "none" }),
          )
        : eyewear === 2
          ? h.g.children(
              h.rect.attrs({ x: "11.8", y: "15.5", width: "5.4", height: "3.6", rx: "1.4", fill: "#18181b" }),
              h.rect.attrs({ x: "18.8", y: "15.5", width: "5.4", height: "3.6", rx: "1.4", fill: "#18181b" }),
              h.path.attrs({ d: "M17.2 17H18.8", stroke: "#18181b", "stroke-width": "1.2" }),
            )
          : h.g.children(
              h.circle.attrs({ cx: "15", cy: "17.4", r: "1.1", fill: "#18181b" }),
              h.circle.attrs({ cx: "21", cy: "17.4", r: "1.1", fill: "#18181b" }),
            ),
      smile === 0
        ? h.path.attrs({ d: "M15.4 20.8Q18 22.8 20.6 20.8", fill: "none", stroke: "#18181b", "stroke-width": "1.3", "stroke-linecap": "round" })
        : smile === 1
          ? h.path.attrs({ d: "M15.8 21.2Q18 22.4 20.2 21.2", fill: "none", stroke: "#18181b", "stroke-width": "1.3", "stroke-linecap": "round" })
          : h.path.attrs({ d: "M16 21.2H20", fill: "none", stroke: "#18181b", "stroke-width": "1.3", "stroke-linecap": "round" }),
    )
}

export interface BrandIconOptions {
  readonly size?: number
  readonly label?: string
  readonly class?: string
}

const brandKey = (name: string): string => name.toLowerCase().replace(/[^a-z0-9]+/g, "")

export const BrandIcon = <M>(h: Html.H<M>, name: string, options: BrandIconOptions = {}) => {
  const key = brandKey(name)
  const size = String(options.size ?? 20)
  const svg = h.svg
    .attr("data-brand", key)
    .attrs({ viewBox: "0 0 24 24", width: size, height: size })
    .attrs(options.label === undefined ? { "aria-hidden": "true" } : { role: "img", "aria-label": options.label })
    .class("shrink-0", options.class)

  if (key.includes("shopify")) {
    return svg.children(
      h.rect.attrs({ width: "24", height: "24", rx: "6", fill: "#95BF47" }),
      h.path.attrs({ d: "M15.9 7.8C15.8 7.6 15.6 7.5 15.4 7.5L14.2 7.4C13.9 6.2 13.1 5.4 12 5.4C10.9 5.4 10.1 6.2 9.8 7.4L8.6 7.5C8.4 7.5 8.2 7.6 8.1 7.8L6.8 17.6C6.7 18.1 7.1 18.5 7.6 18.5H16.4C16.9 18.5 17.3 18.1 17.2 17.6L15.9 7.8Z", fill: "#ffffff", "fill-opacity": "0.95" }),
      h.path.attrs({ d: "M13.5 11.1C13 10.8 12.4 10.7 11.9 10.9C11.4 11.1 11.4 11.6 11.9 11.9L12.9 12.4C13.9 12.9 14.3 13.8 13.9 14.8C13.5 15.8 12.2 16.3 10.8 15.9L10.3 15.7L10.7 14.5L11.2 14.7C11.9 14.9 12.5 14.8 12.6 14.3C12.8 13.9 12.5 13.6 11.9 13.3L11.1 12.9C10.1 12.4 9.8 11.5 10.2 10.6C10.6 9.7 11.8 9.3 13.1 9.6L13.7 9.8L13.5 11.1Z", fill: "#5E8E3E" }),
    )
  }
  if (key.includes("erpnext") || key.includes("frappe")) {
    return svg.children(
      h.rect.attrs({ width: "24", height: "24", rx: "6", fill: "#0089FF" }),
      h.path.attrs({ d: "M8 7.5H16.5V9.8H10.5V11.2H15.5V13.4H10.5V14.8H16.5V17H8V7.5Z", fill: "#ffffff" }),
    )
  }
  if (key.includes("odoo")) {
    return svg.children(
      h.rect.attrs({ width: "24", height: "24", rx: "6", fill: "#714B67" }),
      h.circle.attrs({ cx: "12", cy: "12", r: "5.2", fill: "none", stroke: "#ffffff", "stroke-width": "2.6" }),
    )
  }
  if (key.includes("stripe")) {
    return svg.children(
      h.rect.attrs({ width: "24", height: "24", rx: "6", fill: "#635BFF" }),
      h.path.attrs({ d: "M15.4 10.3C14.3 9.7 13.1 9.5 12.1 9.8C11.5 10 11.4 10.5 12 10.8L13.8 11.6C15.5 12.3 16.2 13.4 15.8 15C15.3 16.6 13.6 17.5 11.3 17.2C10.2 17.1 9.2 16.7 8.4 16.2L9.2 14.1C10 14.6 10.9 14.9 11.8 15C12.7 15.1 13.2 14.8 13.3 14.3C13.4 13.8 13 13.5 12.1 13.1L10.5 12.4C9 11.7 8.4 10.7 8.8 9.2C9.2 7.6 10.9 6.8 13.1 7.1C14.1 7.2 15.1 7.6 15.9 8.1L15.4 10.3Z", fill: "#ffffff" }),
    )
  }
  if (key.includes("postgres")) {
    return svg.children(
      h.rect.attrs({ width: "24", height: "24", rx: "6", fill: "#336791" }),
      h.ellipse.attrs({ cx: "12", cy: "8.2", rx: "5.5", ry: "2.4", fill: "none", stroke: "#ffffff", "stroke-width": "1.8" }),
      h.path.attrs({ d: "M6.5 8.2V15.8C6.5 17.1 9 18.2 12 18.2C15 18.2 17.5 17.1 17.5 15.8V8.2", fill: "none", stroke: "#ffffff", "stroke-width": "1.8" }),
      h.path.attrs({ d: "M6.5 12C6.5 13.3 9 14.4 12 14.4C15 14.4 17.5 13.3 17.5 12", fill: "none", stroke: "#ffffff", "stroke-width": "1.6" }),
    )
  }
  if (key.includes("slack")) {
    return svg.children(
      h.rect.attrs({ width: "24", height: "24", rx: "6", fill: "#4A154B" }),
      h.rect.attrs({ x: "6.5", y: "10.6", width: "4.4", height: "2.2", rx: "1.1", fill: "#36C5F0" }),
      h.rect.attrs({ x: "13.1", y: "10.6", width: "4.4", height: "2.2", rx: "1.1", fill: "#2EB67D" }),
      h.rect.attrs({ x: "10.6", y: "6.5", width: "2.2", height: "4.4", rx: "1.1", fill: "#E01E5A" }),
      h.rect.attrs({ x: "10.6", y: "13.1", width: "2.2", height: "4.4", rx: "1.1", fill: "#ECB22E" }),
    )
  }
  if (key.includes("chrome")) {
    return svg.children(
      h.circle.attrs({ cx: "12", cy: "12", r: "9", fill: "none", stroke: "currentColor", "stroke-width": "1.6" }),
      h.circle.attrs({ cx: "12", cy: "12", r: "3.4", fill: "none", stroke: "currentColor", "stroke-width": "1.6" }),
      h.path.attrs({ d: "M12 8.6H20.2M9.1 13.7L5 6.6M14.9 13.7L10.8 20.8", stroke: "currentColor", "stroke-width": "1.5", "stroke-linecap": "round" }),
    )
  }
  if (key.includes("safari")) {
    return svg.children(
      h.circle.attrs({ cx: "12", cy: "12", r: "9", fill: "none", stroke: "currentColor", "stroke-width": "1.6" }),
      h.polygon.attrs({ points: "16.2,7.8 13.5,13.5 7.8,16.2 10.5,10.5", fill: "none", stroke: "currentColor", "stroke-width": "1.5", "stroke-linejoin": "round" }),
    )
  }
  if (key.includes("apple") || key.includes("mac")) {
    return svg.children(
      h.path.attrs({ d: "M15.4 12.6C15.4 10.6 17 9.6 17.1 9.5C16.1 8.1 14.6 7.9 14.1 7.9C12.8 7.8 11.6 8.6 11 8.6C10.3 8.6 9.3 7.9 8.3 7.9C6.9 7.9 5.6 8.7 4.9 10C3.4 12.6 4.5 16.4 6 18.5C6.7 19.5 7.6 20.7 8.7 20.6C9.8 20.6 10.2 19.9 11.5 19.9C12.8 19.9 13.2 20.6 14.3 20.6C15.5 20.6 16.2 19.6 16.9 18.5C17.8 17.3 18.1 16.1 18.1 16C18 16 15.4 15 15.4 12.6Z", fill: "currentColor" }),
      h.path.attrs({ d: "M13.5 6.4C14.1 5.6 14.5 4.6 14.4 3.5C13.5 3.6 12.4 4.1 11.8 4.9C11.2 5.5 10.8 6.6 10.9 7.6C11.9 7.7 12.9 7.1 13.5 6.4Z", fill: "currentColor" }),
    )
  }
  if (key.includes("windows")) {
    return svg.children(
      h.rect.attrs({ x: "4.5", y: "4.5", width: "6.8", height: "6.8", rx: "1", fill: "currentColor" }),
      h.rect.attrs({ x: "12.7", y: "4.5", width: "6.8", height: "6.8", rx: "1", fill: "currentColor" }),
      h.rect.attrs({ x: "4.5", y: "12.7", width: "6.8", height: "6.8", rx: "1", fill: "currentColor" }),
      h.rect.attrs({ x: "12.7", y: "12.7", width: "6.8", height: "6.8", rx: "1", fill: "currentColor" }),
    )
  }
  const initials = name.trim().split(/\s+/).map((part) => part.charAt(0).toUpperCase()).join("").slice(0, 2) || "N"
  const bg = pick(SHIRTS, hashSeed(key || "norn"), 2, "#2563eb")
  return h.span
    .attr("data-brand", key)
    .attrs(options.label === undefined ? { "aria-hidden": "true" } : { role: "img", "aria-label": options.label })
    .style({ width: `${size}px`, height: `${size}px`, backgroundColor: bg })
    .class("inline-flex shrink-0 items-center justify-center rounded-md text-meta text-white", options.class)
    .children(initials)
}

export const FlagIcon = <M>(h: Html.H<M>, code: string, options: BrandIconOptions = {}) => {
  const key = code.trim().toLowerCase()
  const size = String(options.size ?? 18)
  const svg = h.svg
    .attr("data-flag", key)
    .attrs({ viewBox: "0 0 24 24", width: size, height: size })
    .attrs(options.label === undefined ? { "aria-hidden": "true" } : { role: "img", "aria-label": options.label })
    .class("shrink-0 overflow-hidden rounded-full ring-1 ring-black/10 dark:ring-white/15", options.class)

  switch (key) {
    case "fr":
      return svg.children(
        h.rect.attrs({ x: "0", y: "0", width: "8", height: "24", fill: "#1d4ed8" }),
        h.rect.attrs({ x: "8", y: "0", width: "8", height: "24", fill: "#ffffff" }),
        h.rect.attrs({ x: "16", y: "0", width: "8", height: "24", fill: "#dc2626" }),
      )
    case "de":
      return svg.children(
        h.rect.attrs({ x: "0", y: "0", width: "24", height: "8", fill: "#18181b" }),
        h.rect.attrs({ x: "0", y: "8", width: "24", height: "8", fill: "#dc2626" }),
        h.rect.attrs({ x: "0", y: "16", width: "24", height: "8", fill: "#facc15" }),
      )
    case "nl":
      return svg.children(
        h.rect.attrs({ x: "0", y: "0", width: "24", height: "8", fill: "#dc2626" }),
        h.rect.attrs({ x: "0", y: "8", width: "24", height: "8", fill: "#ffffff" }),
        h.rect.attrs({ x: "0", y: "16", width: "24", height: "8", fill: "#1d4ed8" }),
      )
    case "se":
      return svg.children(
        h.rect.attrs({ width: "24", height: "24", fill: "#1d4ed8" }),
        h.rect.attrs({ x: "7", y: "0", width: "4", height: "24", fill: "#facc15" }),
        h.rect.attrs({ x: "0", y: "10", width: "24", height: "4", fill: "#facc15" }),
      )
    case "jp":
      return svg.children(
        h.rect.attrs({ width: "24", height: "24", fill: "#ffffff" }),
        h.circle.attrs({ cx: "12", cy: "12", r: "5.2", fill: "#dc2626" }),
      )
    case "us":
      return svg.children(
        h.rect.attrs({ width: "24", height: "24", fill: "#dc2626" }),
        h.rect.attrs({ y: "3", width: "24", height: "3", fill: "#ffffff" }),
        h.rect.attrs({ y: "9", width: "24", height: "3", fill: "#ffffff" }),
        h.rect.attrs({ y: "15", width: "24", height: "3", fill: "#ffffff" }),
        h.rect.attrs({ y: "21", width: "24", height: "3", fill: "#ffffff" }),
        h.rect.attrs({ width: "12", height: "12", fill: "#1d4ed8" }),
      )
    case "gb":
      return svg.children(
        h.rect.attrs({ width: "24", height: "24", fill: "#1d4ed8" }),
        h.path.attrs({ d: "M0 0L24 24M24 0L0 24", stroke: "#ffffff", "stroke-width": "4" }),
        h.path.attrs({ d: "M0 0L24 24M24 0L0 24", stroke: "#dc2626", "stroke-width": "2" }),
        h.rect.attrs({ x: "9.5", y: "0", width: "5", height: "24", fill: "#ffffff" }),
        h.rect.attrs({ x: "0", y: "9.5", width: "24", height: "5", fill: "#ffffff" }),
        h.rect.attrs({ x: "10.5", y: "0", width: "3", height: "24", fill: "#dc2626" }),
        h.rect.attrs({ x: "0", y: "10.5", width: "24", height: "3", fill: "#dc2626" }),
      )
    case "ae":
      return svg.children(
        h.rect.attrs({ x: "7", y: "0", width: "17", height: "8", fill: "#16a34a" }),
        h.rect.attrs({ x: "7", y: "8", width: "17", height: "8", fill: "#ffffff" }),
        h.rect.attrs({ x: "7", y: "16", width: "17", height: "8", fill: "#18181b" }),
        h.rect.attrs({ x: "0", y: "0", width: "7", height: "24", fill: "#dc2626" }),
      )
    case "eg":
      return svg.children(
        h.rect.attrs({ x: "0", y: "0", width: "24", height: "8", fill: "#dc2626" }),
        h.rect.attrs({ x: "0", y: "8", width: "24", height: "8", fill: "#ffffff" }),
        h.rect.attrs({ x: "0", y: "16", width: "24", height: "8", fill: "#18181b" }),
        h.circle.attrs({ cx: "12", cy: "12", r: "2", fill: "#ca8a04" }),
      )
    default:
      return h.span
        .attr("data-flag", key)
        .attrs(options.label === undefined ? { "aria-hidden": "true" } : { role: "img", "aria-label": options.label })
        .style({ width: `${size}px`, height: `${size}px` })
        .class("inline-flex shrink-0 items-center justify-center rounded-full bg-muted text-meta text-muted-foreground ring-1 ring-line", options.class)
        .children(key.slice(0, 2).toUpperCase() || "--")
  }
}
