export type Words = Map<string, Record<string, string>>

const dict = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const text = (value: unknown) => typeof value === "string" ? value.trim() : ""
const primary = (tag: string) => tag.toLowerCase().split("-")[0]!
const layers = ["base", "industry", "tenant"]

export const sameLanguage = (a: string, b: string) => primary(a) === primary(b)

export function pickText(copy: Readonly<Record<string, string>> | undefined, locale: string) {
  if (!copy) return undefined
  const tags = Object.keys(copy)
  const tag = tags.find(item => item.toLowerCase() === locale.toLowerCase()) ?? tags.find(item => item.toLowerCase() === primary(locale)) ??
    tags.sort().find(item => sameLanguage(item, locale))
  return tag === undefined ? undefined : copy[tag]
}

function targetKey(target: Record<string, unknown>) {
  const [type, property] = [text(target.objectType), text(target.property)]
  if (target.kind === "objectType" && type) return "objectType:" + type
  if (target.kind === "property" && type && property) return "property:" + type + "." + property
  if (target.kind === "enumValue" && type && property && text(target.value)) return "enumValue:" + type + "." + property + "=" + text(target.value)
  if (target.kind === "action" && text(target.actionId)) return "action:" + text(target.actionId)
  if (target.kind === "refusal" && text(target.code)) return "refusal:" + text(target.code)
  return ""
}

function layerOf(payload: Record<string, unknown>) {
  const extensions = dict(payload.extensions) ? payload.extensions : {}
  const ext = extensions["norn.v2/1.0.0"]
  return Math.max(0, layers.indexOf(dict(ext) ? text(ext.layer) : ""))
}

export function labelWords(artifacts: readonly Record<string, unknown>[], applets: readonly (readonly [string, string | Readonly<Record<string, string>>])[]): Words {
  const words: Words = new Map()
  const add = (key: string, locale: string, value: string) => {
    if (!value) return
    const copy = words.get(key) ?? {}
    for (const tag of Object.keys(copy)) if (tag.toLowerCase() === locale.toLowerCase()) delete copy[tag]
    copy[locale] = value
    words.set(key, copy)
  }
  const catalogs = artifacts.flatMap(artifact => artifact.kind === "labels" && dict(artifact.payload)
    ? [{ id: text(artifact.artifactId), payload: artifact.payload, layer: layerOf(artifact.payload) }] : [])
    .sort((a, b) => a.layer - b.layer || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0))
  for (const { payload } of catalogs) for (const entry of Array.isArray(payload.entries) ? payload.entries : []) {
    if (!dict(entry) || !dict(entry.target)) continue
    const key = targetKey(entry.target)
    if (!key) continue
    if (dict(entry.label)) for (const [locale, value] of Object.entries(entry.label)) add(key, locale, text(value))
    if (key.startsWith("objectType:") && dict(entry.plural)) for (const [locale, forms] of Object.entries(entry.plural)) {
      if (!dict(forms)) continue
      const plain = [forms.other, forms.few, forms.many].map(text).find(form => form && !form.includes("{"))
      if (plain) add("plural:" + key.slice("objectType:".length), locale, plain)
    }
  }
  for (const [key, label] of applets) for (const [locale, value] of Object.entries(typeof label === "string" ? { en: label } : label)) add(key, locale, text(value))
  return words
}

export function wordLocales(words: Words) {
  return [...new Set([...words.values()].flatMap(copy => Object.keys(copy)))].filter(tag => !sameLanguage(tag, "en")).sort()
}
