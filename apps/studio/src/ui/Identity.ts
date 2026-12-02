import { createAvatar } from "@dicebear/core"
import * as micah from "@dicebear/micah"
import type { Html } from "@effect/ui/html"
import {
  siAndroid,
  siApple,
  siCloudflare,
  siDatabricks,
  siErpnext,
  siFirefox,
  siGithub,
  siGoogle,
  siGooglechrome,
  siHubspot,
  siLinear,
  siLinux,
  siNotion,
  siOdoo,
  siPostgresql,
  siQuickbooks,
  siSafari,
  siShopify,
  siSnowflake,
  siStripe,
  siXero,
  type SimpleIcon,
} from "simple-icons"

const AVATAR_BACKGROUNDS = ["dbeafe", "ede9fe", "dcfce7", "fef3c7", "ffe4e6", "cffafe", "fae8ff", "e0e7ff", "ffedd5", "d1fae5"]
const AVATAR_CACHE = new Map<string, string>()

const avatarUri = (seed: string): string => {
  const key = seed.trim().toLowerCase() || "norn"
  const cached = AVATAR_CACHE.get(key)
  if (cached !== undefined) return cached
  const uri = createAvatar(micah, {
    seed: key,
    size: 64,
    radius: 50,
    backgroundColor: AVATAR_BACKGROUNDS,
  }).toDataUri()
  AVATAR_CACHE.set(key, uri)
  return uri
}

export interface SeedAvatarOptions {
  readonly size?: number
  readonly label?: string
  readonly class?: string
}

export const SeedAvatar = <M>(h: Html.H<M>, seed: string, options: SeedAvatarOptions = {}) => {
  const size = options.size ?? 28
  return h.img
    .attr("data-slot", "seed-avatar")
    .attr("src", avatarUri(seed))
    .attr("alt", options.label ?? "")
    .attr("width", String(size))
    .attr("height", String(size))
    .attrs(options.label === undefined ? { "aria-hidden": "true" } : {})
    .style({ width: `${size}px`, height: `${size}px` })
    .class("shrink-0 rounded-full object-cover ring-1 ring-black/10 dark:ring-white/15", options.class)
}

export interface BrandIconOptions {
  readonly size?: number
  readonly label?: string
  readonly monochrome?: boolean
  readonly class?: string
}

const BRANDS: readonly (readonly [string, SimpleIcon])[] = [
  ["shopify", siShopify],
  ["erpnext", siErpnext],
  ["frappe", siErpnext],
  ["odoo", siOdoo],
  ["stripe", siStripe],
  ["postgres", siPostgresql],
  ["github", siGithub],
  ["googlechrome", siGooglechrome],
  ["chrome", siGooglechrome],
  ["google", siGoogle],
  ["linear", siLinear],
  ["notion", siNotion],
  ["cloudflare", siCloudflare],
  ["xero", siXero],
  ["quickbooks", siQuickbooks],
  ["hubspot", siHubspot],
  ["snowflake", siSnowflake],
  ["databricks", siDatabricks],
  ["safari", siSafari],
  ["firefox", siFirefox],
  ["apple", siApple],
  ["mac", siApple],
  ["linux", siLinux],
  ["android", siAndroid],
]

const brandKey = (name: string): string => name.toLowerCase().replace(/[^a-z0-9]+/g, "")

const findBrand = (key: string): SimpleIcon | undefined => {
  for (const [token, icon] of BRANDS) {
    if (key.includes(token)) return icon
  }
  return undefined
}

export const BrandIcon = <M>(h: Html.H<M>, name: string, options: BrandIconOptions = {}) => {
  const key = brandKey(name)
  const size = options.size ?? 20
  const icon = findBrand(key)
  if (icon !== undefined) {
    if (options.monochrome === true) {
      return h.svg
        .attr("data-brand", icon.slug)
        .attrs({ viewBox: "0 0 24 24", width: String(size), height: String(size) })
        .attrs(options.label === undefined ? { "aria-hidden": "true" } : { role: "img", "aria-label": options.label })
        .class("shrink-0 fill-current", options.class)
        .children(h.path.attrs({ d: icon.path }))
    }
    const inner = Math.max(10, Math.round(size * 0.62))
    return h.span
      .attr("data-brand", icon.slug)
      .attrs(options.label === undefined ? { "aria-hidden": "true" } : { role: "img", "aria-label": options.label })
      .style({ width: `${size}px`, height: `${size}px`, backgroundColor: `#${icon.hex}` })
      .class("inline-flex shrink-0 items-center justify-center rounded-md text-white shadow-xs", options.class)
      .children(
        h.svg
          .attrs({ viewBox: "0 0 24 24", width: String(inner), height: String(inner), "aria-hidden": "true" })
          .class("fill-current")
          .children(h.path.attrs({ d: icon.path })),
      )
  }
  const initials = name.trim().split(/\s+/).map((part) => part.charAt(0).toUpperCase()).join("").slice(0, 2) || "N"
  return h.span
    .attr("data-brand", key)
    .attrs(options.label === undefined ? { "aria-hidden": "true" } : { role: "img", "aria-label": options.label })
    .style({ width: `${size}px`, height: `${size}px` })
    .class("inline-flex shrink-0 items-center justify-center rounded-md bg-muted text-meta text-foreground ring-1 ring-line", options.class)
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
