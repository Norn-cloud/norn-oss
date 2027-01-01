import { readDocument } from "../src/lib/exact.ts"

export type LabelReview = "needs_review" | "reviewed"

export type ResolvedLabel = {
  label: string
  description?: string
  review: LabelReview
  aliases: string[]
  plural: Record<string, string>
}

export type GlossaryLock = {
  term: string
  kind: "do_not_translate" | "fixed"
  translation?: string
  caseSensitive: boolean
}

export type LabelCatalog = {
  definitionsVersion: number
  locale: string
  direction: "ltr" | "rtl"
  rtl: boolean
  etag: string
  entries: Record<string, ResolvedLabel>
  uiStrings: Record<string, ResolvedLabel>
  glossary: GlossaryLock[]
  requiredLocales: string[]
}

export type PresentationTone = "neutral" | "info" | "positive" | "warning" | "critical"

export type ValuePresentation = {
  label: string
  tone?: PresentationTone
}

export type FieldPresentation = {
  label?: string
  hidden: boolean
  technical: boolean
  values: Record<string, ValuePresentation>
}

export type ViewPresentation = {
  title?: string
  description?: string
  titleProperty?: string
  summaryColumns?: string[]
  fields: Record<string, FieldPresentation>
}

type LabelTransport = (path: string, init: RequestInit) => Promise<Response>

const record = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value)

const unsafeText = /[\u0000-\u001f\u007f\u202a-\u202e\u2066-\u2069]/
const validTones = new Set<PresentationTone>(["neutral", "info", "positive", "warning", "critical"])
const irregularLocales = new Set([
  "en-gb-oed", "i-ami", "i-bnn", "i-default", "i-enochian", "i-hak", "i-klingon",
  "i-lux", "i-mingo", "i-navajo", "i-pwn", "i-tao", "i-tay", "i-tsu",
  "sgn-be-fr", "sgn-be-nl", "sgn-ch-de",
])

export function isValidLocaleTag(tag: string): boolean {
  if (!tag || !/^[\x21-\x7e]+$/.test(tag)) return false
  const lower = tag.toLowerCase()
  if (irregularLocales.has(lower)) return true
  const parts = lower.split("-")
  let index = 0
  const peek = () => parts[index]
  const next = () => parts[index++]
  const alnum = (s: string) => s.length >= 1 && s.length <= 8 && /^[a-z0-9]+$/.test(s)
  const alpha = (s: string) => /^[a-z]+$/.test(s)
  const digits = (s: string) => /^[0-9]+$/.test(s)
  const language = next()
  if (!language) return false
  if (language === "x") {
    return index < parts.length && parts.slice(index).every(alnum)
  }
  if (language.length < 2 || language.length > 8 || !alpha(language)) return false
  if (language.length <= 3) {
    for (let i = 0; i < 3; i++) {
      const p = peek()
      if (p !== undefined && p.length === 3 && alpha(p)) next()
      else break
    }
  }
  const script = peek()
  if (script !== undefined && script.length === 4 && alpha(script)) next()
  const region = peek()
  if (region !== undefined && ((region.length === 2 && alpha(region)) || (region.length === 3 && digits(region)))) next()
  const variants = new Set<string>()
  while (true) {
    const p = peek()
    if (p === undefined || !alnum(p) || !(p.length >= 5 || (p.length === 4 && /^[0-9]/.test(p)))) break
    const v = next()!
    if (variants.has(v)) return false
    variants.add(v)
  }
  const extensions = new Set<string>()
  while (index < parts.length) {
    const singleton = next()!
    if (singleton === "x") {
      return index < parts.length && parts.slice(index).every(alnum)
    }
    if (singleton.length !== 1 || !alnum(singleton) || extensions.has(singleton)) return false
    extensions.add(singleton)
    let hasSubtag = false
    while (true) {
      const p = peek()
      if (p === undefined || p.length < 2 || !alnum(p)) break
      next()
      hasSubtag = true
    }
    if (!hasSubtag) return false
  }
  return true
}

function charCount(value: string): number {
  return Array.from(value).length
}

function plainText(value: unknown, limit: number): string | undefined {
  if (typeof value !== "string") return undefined
  const trimmed = value.trim()
  if (!trimmed || charCount(trimmed) > limit || unsafeText.test(trimmed)) return undefined
  return trimmed
}

export function humanizeIdentifier(id: string): string {
  return id
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .replace(/[_-]+/g, " ")
    .replace(/^[a-z]/, c => c.toUpperCase())
    .replace(/\bid\b/gi, "ID")
}

export function activeLocale(explicit?: string): string {
  const candidate = explicit?.trim()
  if (candidate && isValidLocaleTag(candidate)) return candidate
  const doc = (globalThis as { document?: { documentElement?: { lang?: unknown } } }).document
  const docLang = typeof doc?.documentElement?.lang === "string" ? doc.documentElement.lang.trim() : ""
  if (docLang && isValidLocaleTag(docLang)) return docLang
  return "en"
}

function parseResolvedLabel(raw: unknown): ResolvedLabel {
  if (!record(raw)) throw Error("Invalid label entry")
  const label = plainText(raw.label, 400)
  if (!label) throw Error("Invalid label text")
  const description = raw.description === undefined ? undefined : plainText(raw.description, 1024)
  if (raw.description !== undefined && !description) throw Error("Invalid label description")
  const review = raw.review
  if (review !== "needs_review" && review !== "reviewed") throw Error("Invalid label review")
  const aliases: string[] = []
  if (raw.aliases !== undefined) {
    if (!Array.isArray(raw.aliases)) throw Error("Invalid label aliases")
    for (const item of raw.aliases) {
      const text = plainText(item, 160)
      if (!text) throw Error("Invalid label alias")
      aliases.push(text)
    }
  }
  const plural: Record<string, string> = {}
  if (raw.plural !== undefined) {
    if (!record(raw.plural)) throw Error("Invalid plural map")
    for (const [key, value] of Object.entries(raw.plural)) {
      const text = plainText(value, 400)
      if (!text) throw Error("Invalid plural text")
      plural[key] = text
    }
  }
  return { label, ...(description ? { description } : {}), review, aliases, plural }
}

function parseLabelMap(raw: unknown): Record<string, ResolvedLabel> {
  if (!record(raw)) throw Error("Invalid label map")
  const out: Record<string, ResolvedLabel> = {}
  for (const [key, value] of Object.entries(raw)) {
    if (!key || unsafeText.test(key)) throw Error("Invalid label key")
    out[key] = parseResolvedLabel(value)
  }
  return out
}

function parseGlossary(raw: unknown): GlossaryLock[] {
  if (raw === undefined) return []
  if (!Array.isArray(raw)) throw Error("Invalid glossary")
  return raw.map(item => {
    if (!record(item)) throw Error("Invalid glossary entry")
    const term = plainText(item.term, 160)
    const kind = item.kind
    if (!term || (kind !== "do_not_translate" && kind !== "fixed") || typeof item.caseSensitive !== "boolean")
      throw Error("Invalid glossary entry")
    const translation = item.translation === undefined ? undefined : plainText(item.translation, 160)
    if (item.translation !== undefined && !translation) throw Error("Invalid glossary translation")
    return { term, kind, ...(translation ? { translation } : {}), caseSensitive: item.caseSensitive }
  })
}

export function parseLabelCatalog(raw: unknown): LabelCatalog {
  if (!record(raw)) throw Error("Invalid label catalog")
  const definitionsVersion = raw.definitionsVersion
  const locale = typeof raw.locale === "string" ? raw.locale.trim() : ""
  const direction = raw.direction
  const rtl = raw.rtl
  const etag = typeof raw.etag === "string" ? raw.etag.trim() : ""
  if (
    typeof definitionsVersion !== "number" ||
    !Number.isSafeInteger(definitionsVersion) ||
    definitionsVersion < 0 ||
    !isValidLocaleTag(locale) ||
    (direction !== "ltr" && direction !== "rtl") ||
    typeof rtl !== "boolean" ||
    rtl !== (direction === "rtl") ||
    !etag ||
    unsafeText.test(etag)
  ) {
    throw Error("Invalid label catalog")
  }
  const entries = parseLabelMap(raw.entries)
  const uiStrings = parseLabelMap(raw.uiStrings ?? {})
  const glossary = parseGlossary(raw.glossary)
  const requiredLocales: string[] = []
  if (raw.requiredLocales !== undefined) {
    if (!Array.isArray(raw.requiredLocales)) throw Error("Invalid required locales")
    for (const tag of raw.requiredLocales) {
      if (typeof tag !== "string" || !isValidLocaleTag(tag)) throw Error("Invalid required locale")
      requiredLocales.push(tag.trim())
    }
  }
  return { definitionsVersion, locale, direction, rtl, etag, entries, uiStrings, glossary, requiredLocales }
}

const maxCachedCatalogs = 32
const catalogCache = new Map<string, { etag: string; catalog: LabelCatalog }>()
let cacheEpoch = 0

export function clearLabelCatalogCache(): void {
  cacheEpoch++
  catalogCache.clear()
}

function storeCachedCatalog(epoch: number, key: string, etag: string, catalog: LabelCatalog): void {
  if (epoch !== cacheEpoch) return
  if (catalogCache.has(key)) catalogCache.delete(key)
  else if (catalogCache.size >= maxCachedCatalogs) {
    const oldest = catalogCache.keys().next().value
    if (oldest !== undefined) catalogCache.delete(oldest)
  }
  catalogCache.set(key, { etag, catalog })
}

export async function fetchLabelCatalog(
  send: LabelTransport,
  pathPrefix: string,
  query: string,
  scopeKey: string,
  locale?: string,
  version?: number,
): Promise<LabelCatalog | undefined> {
  const tag = activeLocale(locale)
  const params = new URLSearchParams(query)
  params.set("locale", tag)
  if (version !== undefined && Number.isSafeInteger(version) && version >= 0) {
    params.set("version", String(version))
  }
  const epoch = cacheEpoch
  const key = JSON.stringify([pathPrefix, scopeKey, query, version ?? "active", tag.toLowerCase()])
  const cached = catalogCache.get(key)
  const init: RequestInit = {
    credentials: "same-origin",
    cache: "no-store",
    redirect: "error",
    ...(cached ? { headers: { "if-none-match": cached.etag } } : {}),
  }
  const prefix = pathPrefix.endsWith("/") ? pathPrefix.slice(0, -1) : pathPrefix
  let response: Response
  try {
    response = await send(`${prefix}/v1/labels?${params.toString()}`, init)
  } catch {
    return undefined
  }
  if (response.status === 304 && cached) return epoch === cacheEpoch ? cached.catalog : undefined
  if (!response.ok) {
    await response.body?.cancel().catch(() => {})
    return undefined
  }
  try {
    const text = await response.text()
    const { document: doc } = readDocument<unknown>(text, "live")
    const catalog = parseLabelCatalog(doc)
    if (version !== undefined && catalog.definitionsVersion !== version) return undefined
    const headerEtag = response.headers.get("etag")?.trim()
    const etag = headerEtag && !unsafeText.test(headerEtag) ? headerEtag : catalog.etag
    storeCachedCatalog(epoch, key, etag, catalog)
    return catalog
  } catch {
    return undefined
  }
}

export async function fetchOptionalWorkLabels(
  request: LabelTransport,
  scopeKey: string,
  locale?: string,
): Promise<LabelCatalog | undefined> {
  const tag = activeLocale(locale)
  const epoch = cacheEpoch
  const key = JSON.stringify(["work", scopeKey, tag.toLowerCase()])
  const cached = catalogCache.get(key)
  try {
    const response = await request(`/v1/labels?locale=${encodeURIComponent(tag)}`, {
      ...(cached ? { headers: { "if-none-match": cached.etag } } : {}),
    })
    if (response.status === 304 && cached) return epoch === cacheEpoch ? cached.catalog : undefined
    if (!response.ok) {
      await response.body?.cancel()
      return undefined
    }
    const { document: doc } = readDocument<unknown>(await response.text(), "live")
    const catalog = parseLabelCatalog(doc)
    const headerEtag = response.headers.get("etag")?.trim()
    const etag = headerEtag && !unsafeText.test(headerEtag) ? headerEtag : catalog.etag
    storeCachedCatalog(epoch, key, etag, catalog)
    return catalog
  } catch {
    return undefined
  }
}

export function objectCatalogLabel(catalog: LabelCatalog | undefined, objectType: string): string | undefined {
  return catalog?.entries[`objectType:${objectType}`]?.label
}

export function propertyCatalogLabel(
  catalog: LabelCatalog | undefined,
  objectType: string,
  property: string,
): string | undefined {
  return catalog?.entries[`property:${objectType}.${property}`]?.label
}

export function enumCatalogLabel(
  catalog: LabelCatalog | undefined,
  objectType: string,
  property: string,
  value: string,
): string | undefined {
  return catalog?.entries[`enumValue:${objectType}.${property}=${value}`]?.label
}

export function refusalCatalogMessage(catalog: LabelCatalog | undefined, code: string): string | undefined {
  const entry = catalog?.entries[`refusal:${code}`]
  if (!entry) return undefined
  return [entry.label, entry.description].filter(Boolean).join(" ")
}

export function parsePresentation(raw: unknown): ViewPresentation | undefined {
  if (raw === undefined) return undefined
  if (!record(raw)) throw Error("Invalid presentation")
  const title = raw.title === undefined ? undefined : plainText(raw.title, 160)
  if (raw.title !== undefined && !title) throw Error("Invalid presentation title")
  const description = raw.description === undefined ? undefined : plainText(raw.description, 1024)
  if (raw.description !== undefined && !description) throw Error("Invalid presentation description")
  const titleProperty = raw.titleProperty === undefined ? undefined : plainText(raw.titleProperty, 160)
  if (raw.titleProperty !== undefined && !titleProperty) throw Error("Invalid presentation titleProperty")
  let summaryColumns: string[] | undefined
  if (raw.summaryColumns !== undefined) {
    if (!Array.isArray(raw.summaryColumns) || !raw.summaryColumns.length)
      throw Error("Invalid presentation summaryColumns")
    summaryColumns = raw.summaryColumns.map(item => {
      const col = plainText(item, 160)
      if (!col) throw Error("Invalid presentation summaryColumn")
      return col
    })
  }
  const fields: Record<string, FieldPresentation> = {}
  if (raw.fields !== undefined) {
    if (!record(raw.fields)) throw Error("Invalid presentation fields")
    for (const [fieldName, rawField] of Object.entries(raw.fields)) {
      if (!record(rawField)) throw Error("Invalid field presentation")
      const label = rawField.label === undefined ? undefined : plainText(rawField.label, 160)
      if (rawField.label !== undefined && !label) throw Error("Invalid field presentation label")
      if (rawField.hidden !== undefined && typeof rawField.hidden !== "boolean")
        throw Error("Invalid field presentation hidden")
      if (rawField.technical !== undefined && typeof rawField.technical !== "boolean")
        throw Error("Invalid field presentation technical")
      const values: Record<string, ValuePresentation> = {}
      if (rawField.values !== undefined) {
        if (!record(rawField.values)) throw Error("Invalid field value presentation")
        for (const [valueKey, rawVal] of Object.entries(rawField.values)) {
          if (!record(rawVal)) throw Error("Invalid value presentation")
          const valueLabel = plainText(rawVal.label, 160)
          if (!valueLabel) throw Error("Invalid value presentation label")
          let tone: PresentationTone | undefined
          if (rawVal.tone !== undefined) {
            if (typeof rawVal.tone !== "string" || !validTones.has(rawVal.tone as PresentationTone))
              throw Error("Invalid value presentation tone")
            tone = rawVal.tone as PresentationTone
          }
          values[valueKey] = { label: valueLabel, ...(tone ? { tone } : {}) }
        }
      }
      fields[fieldName] = {
        ...(label ? { label } : {}),
        hidden: rawField.hidden === true,
        technical: rawField.technical === true,
        values,
      }
    }
  }
  return {
    ...(title ? { title } : {}),
    ...(description ? { description } : {}),
    ...(titleProperty ? { titleProperty } : {}),
    ...(summaryColumns ? { summaryColumns } : {}),
    fields,
  }
}

export function mergePresentations(
  objectPres: ViewPresentation | undefined,
  viewPres: ViewPresentation | undefined,
  columns: readonly { name: string; source: { kind: string; field: string } }[],
): ViewPresentation | undefined {
  if (!objectPres) return viewPres
  const mappedFields: Record<string, FieldPresentation> = {}
  let mappedTitleProperty: string | undefined
  for (const col of columns) {
    if (col.source.kind !== "field") continue
    const inherited = objectPres.fields[col.source.field]
    if (inherited) mappedFields[col.name] = inherited
    if (objectPres.titleProperty === col.source.field && mappedTitleProperty === undefined) {
      mappedTitleProperty = col.name
    }
  }
  const fields: Record<string, FieldPresentation> = { ...mappedFields }
  for (const [key, value] of Object.entries(viewPres?.fields ?? {})) {
    const prior = fields[key]
    fields[key] = prior
      ? {
          ...(value.label ?? prior.label ? { label: value.label ?? prior.label } : {}),
          hidden: value.hidden || prior.hidden,
          technical: value.technical || prior.technical,
          values: { ...prior.values, ...value.values },
        }
      : value
  }
  const title = viewPres?.title
  const description = viewPres?.description
  const titleProperty = viewPres?.titleProperty ?? mappedTitleProperty
  const summaryColumns = viewPres?.summaryColumns
  if (!title && !description && !titleProperty && !summaryColumns && !Object.keys(fields).length) {
    return undefined
  }
  return {
    ...(title ? { title } : {}),
    ...(description ? { description } : {}),
    ...(titleProperty ? { titleProperty } : {}),
    ...(summaryColumns ? { summaryColumns } : {}),
    fields,
  }
}

export function studioTone(tone?: PresentationTone): "neutral" | "indigo" | "emerald" | "amber" | "rose" {
  switch (tone) {
    case "info":
      return "indigo"
    case "positive":
      return "emerald"
    case "warning":
      return "amber"
    case "critical":
      return "rose"
    default:
      return "neutral"
  }
}
