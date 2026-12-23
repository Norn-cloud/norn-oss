import { requirePresentation } from "./cardinality.ts"
import { ArtifactListSchema, ArtifactResultSchema, inOrder, legible, readArtifact, titleIn, type Artifact, type ArtifactCommand, type ArtifactContent, type ArtifactRefusal, type ArtifactTitle } from "./artifact-model.ts"
import { localDate, localDayOf } from "./record-model.ts"
import { decodeStrict } from "./studio-schema.ts"
import { needsYou } from "./work-actions.ts"
import { currentWork, openWork, type Send } from "./work-session.ts"
import { metricOf, money, type WorkAdapter, type WorkItem, type WorkList } from "./work-items.ts"

type Session = { session: string; revision: string }
type Source = { page: string; filter: string; term: string }
export type ArtifactAsk = Source & { op: string; id: string; version: number; title: ArtifactTitle; space: string; pinned: boolean; layout: string; sort: string; down: boolean; tiles: readonly (Source & { title: ArtifactTitle; figure: string })[] }
const path = "/api/work/artifacts"
const options = ({ session, revision }: Session): RequestInit => ({ cache: "no-store", credentials: "same-origin", redirect: "error", headers: { "x-norn-session": session, "x-norn-revision": revision } })
const icons = { view: "list", chart: "chart", dashboard: "dashboards" } as const
const none: Source & { layout: string; sort: string; down: boolean } = { page: "", filter: "", term: "", layout: "", sort: "", down: false }

function shown(item: Artifact, titles: ReadonlyMap<string, string>, priced: ReadonlySet<string>, locale: string) {
  const { content, id, version, space, title, partial, reach, pinned, maker, mine, at } = item
  const single = content.kind === "dashboard" ? none : { ...none, ...content }
  return { id, version, space, title: titleIn(title, locale), partial, reach, pinned, maker, mine, priced: content.kind === "view" && priced.has(content.page), kind: content.kind, icon: icons[content.kind], source: "symbol:" + icons[content.kind], day: localDate(localDayOf(at), locale),
    page: single.page, filter: single.filter, term: single.term, layout: single.layout, sort: single.sort, down: single.down, from: titles.get(single.page) ?? "",
    tiles: content.kind === "dashboard" ? content.tiles.map((tile, at) => ({ id: String(at), title: titleIn(tile.title, locale), figure: tile.figure, page: tile.page, filter: tile.filter, term: tile.term, from: titles.get(tile.page) ?? "" })) : [] }
}

async function loadArtifacts(send: Send, adapters: readonly WorkAdapter[], pin: string, locale: string) {
  const active = await currentWork(send, adapters, pin, { locale })
  const response = await send(path, options(active))
  if (response.status === 404) return []
  if (!response.ok) throw Error("Artifacts unavailable")
  const { items, revision } = decodeStrict(ArtifactListSchema, await response.json())
  if (revision !== active.revision) throw Error("Workspace changed")
  const titles = new Map(active.pages.map(page => [page.id, page.title]))
  const priced = new Set(active.installed.filter(adapter => adapter.priced).map(adapter => adapter.id))
  return inOrder(items.flatMap(item => legible(() => readArtifact(item)) ?? [])).map(item => shown(item, titles, priced, locale))
}

function commandOf(ask: ArtifactAsk, locale: string): ArtifactCommand {
  const { op, id, version, title, space, pinned, page, filter, term } = ask
  if (op === "rename") return { op, id, version, locale: locale === "ar" ? "ar" : "en", title: titleIn(title, locale) }
  if (op === "move") return { op, id, version, space }
  if (op === "pin") return { op, id, version, pinned }
  if (op === "delete" || op === "restore") return { op, id, version }
  const content: Record<string, () => unknown> = {
    view: () => ({ kind: "view", page, filter, term, layout: ask.layout, sort: ask.sort, down: ask.down }),
    chart: () => ({ kind: "chart", page, filter, term }),
    dashboard: () => ({ kind: "dashboard", tiles: ask.tiles.map(tile => ({ title: tile.title, figure: tile.figure, page: tile.page, filter: tile.filter, term: tile.term })) }),
  }
  const made = content[op]
  if (!made) throw Error("Unknown artifact change")
  return { op: "save", space, title, content: made() as ArtifactContent }
}

export async function changeArtifact(send: Send, adapters: readonly WorkAdapter[], pin: string, raw: unknown, locale = "en"): Promise<{ outcome: "done" | "offline" | "invalid" | ArtifactRefusal; id: string; version: number }> {
  const failed = (outcome: "offline" | "invalid" | ArtifactRefusal) => ({ outcome, id: "", version: 0 })
  try {
    const active = await currentWork(send, adapters, pin), base = options(active)
    const response = await send(path, { ...base, method: "POST", headers: { ...base.headers as Record<string, string>, "content-type": "application/json" }, body: JSON.stringify(commandOf(raw as ArtifactAsk, locale)) })
    if (response.status === 409) {
      const { refused } = await response.json() as { refused?: string }
      return failed(refused === "missing" || refused === "full" || refused === "page" ? refused : "changed")
    }
    if (!response.ok) return failed(response.status === 400 ? "invalid" : "offline")
    const { id, version } = decodeStrict(ArtifactResultSchema, await response.json())
    return { outcome: "done", id, version }
  } catch { return failed("offline") }
}

const number = (value: number) => new Intl.NumberFormat("en").format(value)
requirePresentation({ kind: "groups", series: 1 }, "bars")

function totalOf(rows: readonly WorkItem[]) {
  const currency = rows[0]?.worth?.currency
  if (!currency || rows.some(row => row.worth?.currency !== currency)) return ""
  return money(rows.reduce((total, row) => total + BigInt(row.worth!.minor), 0n), currency)
}

function unsure(gaps: ReadonlySet<string>, { uses }: WorkList, { filter, term, figure }: Source & { figure: string }) {
  if (!uses) return gaps.size > 0
  return [...uses.rows, ...filter === "attention" ? uses.attention : filter === "all" ? [] : uses.status,
    ...figure === "amount" ? uses.amount : figure === "status" ? uses.status : [], ...term.trim() ? uses.search : []].some(use => use.endsWith(".") ? [...gaps].some(gap => gap.startsWith(use)) : gaps.has(use))
}

async function loadFigure(send: Send, adapters: readonly WorkAdapter[], pin: string, source: Source & { id: string; figure: string }, locale: string) {
  const { id, page, filter, term, figure } = source
  const work = await openWork(send, adapters, page, pin, { locale })
  const list = await work.adapter.load(work.context), query = term.trim().toLowerCase()
  const metric = metricOf(list, filter), known = !!metric || filter === "attention" || filter === "all"
  await work.check()
  if (!known || unsure(work.gaps, list, source)) return { id, state: known ? "partial" : "gone", count: "", points: [] }
  const rows = list.rows.filter(row => (metric ? Object.hasOwn(row.contributions, filter) : filter === "all" || needsYou(row, work)) &&
    (!query || [row.title, row.id, row.code ?? "", row.status, row.owner].some(item => item.toLowerCase().includes(query))))
  if (figure === "amount") {
    const total = totalOf(rows)
    return { id, state: total || !rows.length ? "ready" : "mixed", count: total || number(rows.length), points: [] }
  }
  if (figure !== "status") return { id, state: "ready", count: number(rows.length), points: [] }
  const counts = new Map<string, number>(), tones = new Map(rows.map(row => [row.status, row.tone]))
  for (const item of list.lanes ?? list.metrics.filter(metric => metric.id.startsWith("state:"))) counts.set(item.label, 0)
  for (const row of rows) if (row.status) counts.set(row.status, (counts.get(row.status) ?? 0) + 1)
  const peak = Math.max(0, ...counts.values())
  const points = [...counts].filter(([, value]) => value > 0).map(([label, value]) => ({ id: label, label, value, display: number(value), tone: tones.get(label) ?? "neutral", share: value / peak * 100 }))
  return { id, state: "ready", count: number(rows.length), points }
}

export async function loadShelf(send: Send, adapters: readonly WorkAdapter[], pin: string, raw: unknown, locale: string) {
  const sources = raw as readonly (Source & { id: string; figure: string })[]
  if (!sources.length) return { items: await loadArtifacts(send, adapters, pin, locale), figures: [] }
  return { items: [], figures: await Promise.all(sources.map(source => loadFigure(send, adapters, pin, source, locale)
    .catch(() => ({ id: source.id, state: "failed", count: "", points: [] })))) }
}
