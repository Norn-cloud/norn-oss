import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import type { DraftDeclaration, DraftDomain } from "../exact/studio-schema.ts"
import type { ViewResult } from "../exact/studio-view.ts"
import { installedAction } from "../exact/installed.ts"
import { domainProgram } from "./domain-source.ts"
import { nativeCli } from "./native-cli.ts"
import { scenarioSteps } from "./studio-draft-scenario.ts"
import { columnPhrase, drillFilter, type ViewSpec } from "./studio-view-builder.ts"

type Cell = { base: string; token: string; stop: () => Promise<void> }
type Read = { ok: true; rows: Record<string, unknown>[] } | { ok: false; code: string; message: string }
const org = "studio_preview", env = "draft"

async function cell(dir: string): Promise<Cell> {
  const token = crypto.randomUUID()
  const child = Bun.spawn([nativeCli(), "dev", "--foundation", "--org", org, "--env", env, "--bind", "127.0.0.1:0",
    "--source", join(dir, "draft.ts"), "--db", join(dir, "draft.sqlite")], {
    cwd: dir, env: { HOME: process.env.HOME, PATH: process.env.PATH, NORN_DEV_TOKEN: token }, stdout: "pipe", stderr: "pipe",
  })
  const stop = async () => { child.kill(); await child.exited }
  const ready = Promise.withResolvers<string>()
  let tail = ""
  const read = async (pipe: ReadableStream<Uint8Array>) => {
    for await (const chunk of pipe) {
      tail = (tail + new TextDecoder().decode(chunk)).slice(-2048)
      const match = /norn dev listening on (http:\/\/127\.0\.0\.1:\d+) /.exec(tail)
      if (match) ready.resolve(match[1]!)
    }
  }
  void Promise.all([read(child.stdout), read(child.stderr)]).then(() => ready.reject(Error(tail.replaceAll(token, "[redacted]").replaceAll(dir, "draft") || "The draft cell stopped.")))
  const timer = setTimeout(() => ready.reject(Error("The draft cell did not start in time.")), 20000)
  try { return { base: await ready.promise, token, stop } }
  catch (error) { await stop(); throw error }
  finally { clearTimeout(timer) }
}

function client(c: Cell, actor: string, roles: string[]) {
  return (path: string, init: RequestInit) => fetch(c.base + path + (path.includes("?") ? "&" : "?") + "orgId=" + org + "&environmentId=" + env, {
    ...init, redirect: "error", signal: AbortSignal.timeout(8000),
    headers: { "content-type": "application/json", "x-norn-dev-token": c.token, "x-norn-actor": actor, "x-norn-roles": roles.join(",") },
  })
}

async function seed(c: Cell, scenario: DraftDeclaration | undefined) {
  let count = 0
  for (const step of scenario ? scenarioSteps(scenario) : []) {
    if (step.op !== "action" || "refusalCode" in step.expect) continue
    const result = await installedAction(client(c, step.actor.userId, step.actor.roles), step.actionId, step.input.ids,
      step.input.input as Parameters<typeof installedAction>[3], step.idempotencyKey)
    if (result.kind !== "committed") throw Error("Sample step " + step.actionId + " was not committed: " + JSON.stringify(result).slice(0, 200))
    count++
  }
  return count
}

export async function readDraftViews(domains: DraftDomain[], d: DraftDomain, views: string[], scenario?: DraftDeclaration) {
  const dir = mkdtempSync(join(tmpdir(), "studio-view-"))
  try {
    writeFileSync(join(dir, "draft.ts"), domainProgram(domains), { mode: 0o600 })
    const c = await cell(dir)
    try {
      const seeded = await seed(c, scenario)
      const reader = client(c, "studio-preview", d.readerRoles ?? [d.namespace.replaceAll(".", "_") + "_reader"])
      const results = new Map<string, Read>()
      for (const id of views) {
        const response = await reader("/v1/views/" + d.namespace + "." + id, {})
        const body = await response.json().catch(() => ({})) as { rows?: unknown; code?: string; message?: string }
        if (response.ok && Array.isArray(body.rows)) results.set(id, { ok: true, rows: body.rows as Record<string, unknown>[] })
        else results.set(id, { ok: false, code: body.code ?? "http_" + response.status, message: body.message ?? "The engine refused this read." })
      }
      return { seeded, results }
    } finally { await c.stop() }
  } finally { rmSync(dir, { recursive: true, force: true }) }
}

const show = (value: unknown) => value === null || value === undefined ? "—" : typeof value === "string" ? value : JSON.stringify(value)
export type Shape = { kind: ViewResult["kind"]; title: string; columns?: string[]; label?: string; value?: string }
export function resultFor(d: DraftDomain, shape: Shape, spec: ViewSpec, read: Read | undefined, stale: boolean, sample: string): ViewResult {
  const shown = spec.columns.filter(c => !shape.columns?.length || shape.columns.includes(c.name))
  const columns = shown.map(c => ({ id: c.name, label: c.label ?? c.name, detail: columnPhrase(c) }))
  const at = (name: string | undefined) => Math.max(0, shown.findIndex(c => c.name === name))
  const base = { kind: shape.kind, title: shape.title, labelColumn: at(shape.label), valueColumn: at(shape.value), columns, sample }
  if (!read) return { ...base, state: "idle", message: "Run a preview to read this from a draft cell.", rows: [] }
  if (!read.ok) return { ...base, state: "refused", message: read.code + " · " + read.message, rows: [] }
  const values = read.rows.map(row => Math.abs(Number(row[shape.value ?? ""] ?? 0)) || 0)
  const top = Math.max(0, ...values)
  const rows = read.rows.map((row, i) => {
    const drill = drillFilter(d, spec, row)
    return { id: String(i), cells: shown.map(c => show(row[c.name])), link: drill.object + (drill.filter ? " · " + drill.filter : ""),
      share: top ? Math.round(values[i]! / top * 100) / 100 : 0 }
  })
  return { ...base, state: stale ? "stale" : rows.length ? "ready" : "empty",
    message: stale ? "The draft changed after this preview. Run it again." : rows.length ? rows.length + (rows.length === 1 ? " row" : " rows") + " from the draft cell" : "The draft cell has no rows for this yet.",
    rows }
}

const previews = new Map<string, { source: string; sample: string; results: Map<string, Read> }>()
export function remember(key: string, domains: DraftDomain[], sample: string, results: Map<string, Read>) {
  previews.set(key, { source: domainProgram(domains), sample, results })
  if (previews.size > 64) previews.delete(previews.keys().next().value!)
}
export function recall(key: string, domains: DraftDomain[]) {
  const found = previews.get(key)
  if (!found) return undefined
  let source = ""
  try { source = domainProgram(domains) } catch { source = "" }
  return { ...found, stale: found.source !== source }
}
