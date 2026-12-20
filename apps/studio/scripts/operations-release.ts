import { screenPath } from "./work-sources.ts"
import { Database } from "bun:sqlite"
import { chmodSync, existsSync, mkdirSync, readFileSync, realpathSync } from "node:fs"
import { isAbsolute, relative, resolve, sep } from "node:path"
import { isDeepStrictEqual } from "node:util"
import * as Schema from "effect/Schema"
import { WorkPageSchema } from "../exact/studio-boundary.ts"
import { decodeStrict, type Mutable } from "../exact/studio-schema.ts"
import { hash } from "./screen-admission.ts"
import { admitWorkPage } from "./work-admission.ts"
import type { ViewWidget } from "../exact/view-widgets.ts"
import type { WorkAdapter } from "../exact/work-items.ts"
import type { WorkPage } from "../exact/work-pages.ts"

const PageSetSchema = Schema.Record(Schema.String,Schema.Struct({ source:Schema.String, page:WorkPageSchema }))
type PageSet = Mutable<typeof PageSetSchema.Type>

function assertPageSet(value: unknown): asserts value is PageSet {
  try { decodeStrict(PageSetSchema,value) } catch { throw Error("Invalid stored application page") }
}

type VersionRow = {
  revision: number
  parent_revision: number | null
  operation: "install" | "publish" | "rollback"
  page_id: string | null
  target_revision: number | null
  preview_digest: string
  generation_hash: string
  pages_json: string
  created_at: string
}
type Audit = Omit<VersionRow, "pages_json">
type Preview = {
  id: string
  digest: string
  expectedRevision: string
  currentHash: string
  page: WorkPage
  changes: string[]
  actions: string[]
  impact: {
    title: { before: string; after: string }
    queueSize: { before: number; after: number }
    accent: { before: string; after: string }
    widgets: { before: ViewWidget[]; after: ViewWidget[] }
    destinations: { action: string; before: string; after: string }[]
  }
}
type RollbackPreview = {
  targetRevision: string
  digest: string
  expectedRevision: string
  currentHash: string
  targetHash: string
  pages: WorkPage[]
  changedPages: string[]
}
type ReleaseResult = { revision: string; hash: string; page?: WorkPage; pages: WorkPage[] }

const versionLimit = 2147483647
const digestPattern = /^[a-f0-9]{64}$/
const receiptPattern = /^sha256:[a-f0-9]{64}$/
const asRevision = (value: number | string) => {
  const parsed = typeof value === "number" ? value : Number(value)
  if (!Number.isSafeInteger(parsed) || parsed < 1 || parsed > versionLimit) throw Error("Invalid release revision")
  return parsed
}
const inside = (parent: string, child: string) => {
  const path = relative(parent, child)
  return path === "" || (!path.startsWith(".." + sep) && path !== ".." && !isAbsolute(path))
}

function admit(appDir: string, adapter: WorkAdapter, code: string) {
  const result = admitWorkPage(appDir, adapter, code)
  if (!receiptPattern.test(result.receipt)) throw Error("Invalid page admission receipt")
  if (result.projection.widgets?.length) {
    if (!result.widgetReceipt || !receiptPattern.test(result.widgetReceipt))
      throw Error("Missing widget admission receipt")
  } else if (result.widgetReceipt !== undefined) {
    throw Error("Unexpected widget admission receipt")
  }
  return result
}

function immutableBindings(page: WorkPage) {
  return page.bindings.map(({ action, scope, ids, roles, inputs }) => ({ action, scope, ids, roles, inputs }))
}

function comparePage(before: WorkPage, after: WorkPage) {
  if (before.id !== after.id || before.source !== after.source || before.definition !== after.definition ||
      !digestPattern.test(after.definition) || !isDeepStrictEqual(immutableBindings(before),immutableBindings(after)))
    throw Error("Definitions and action bindings are fixed for this release")
  const beforeWidgets = structuredClone(before.widgets ?? [])
  const afterWidgets = structuredClone(after.widgets ?? [])
  const changes = [
    ...(before.title === after.title ? [] : ["title"]),
    ...(before.accent === after.accent ? [] : ["accent"]),
    ...(before.size === after.size ? [] : ["queueSize"]),
    ...(isDeepStrictEqual(beforeWidgets, afterWidgets) ? [] : ["widgets"]),
    ...(before.bindings.every((binding, i) => binding.after === after.bindings[i]?.after) ? [] : ["destinations"]),
  ]
  const destinations = before.bindings.flatMap((binding, i) => {
    const destination = after.bindings[i]!.after
    return binding.after === destination ? [] : [{ action: binding.action, before: binding.after, after: destination }]
  })
  return {
    changes,
    actions: before.bindings.map(binding => binding.action),
    impact: {
      title: { before: before.title, after: after.title },
      queueSize: { before: before.size, after: after.size },
      accent: { before: before.accent, after: after.accent },
      widgets: { before: beforeWidgets, after: afterWidgets },
      destinations,
    },
  }
}

export function openReleases(home: string, dir: string, adapters: readonly WorkAdapter[]) {
  if (!isAbsolute(home) || !isAbsolute(dir) || !adapters.length) throw Error("Release paths and adapters are required")
  const appDir = realpathSync(dir)
  mkdirSync(home, { recursive: true, mode: 0o700 })
  const dataDir = realpathSync(home)
  chmodSync(dataDir, 0o700)
  const path = resolve(dataDir, "operations-releases.sqlite")
  if (inside(appDir, path) || (existsSync(path) && inside(appDir, realpathSync(path))))
    throw Error("Release database must stay outside the web root")
  const byId = new Map<string, WorkAdapter>()
  for (const adapter of adapters) {
    if (!/^[a-z][a-z0-9-]{0,39}$/.test(adapter.id) || byId.has(adapter.id)) throw Error("Duplicate or invalid application")
    byId.set(adapter.id, adapter)
  }
  const ids = [...byId.keys()].sort()
  const db = new Database(path, { create: true })
  let closed = false
  try {
    db.exec(`PRAGMA busy_timeout=3000;
      PRAGMA journal_mode=WAL;
      PRAGMA synchronous=FULL;
      CREATE TABLE IF NOT EXISTS operations_release (
        revision INTEGER PRIMARY KEY,
        parent_revision INTEGER,
        operation TEXT NOT NULL CHECK (operation IN ('install','publish','rollback')),
        page_id TEXT,
        target_revision INTEGER,
        preview_digest TEXT NOT NULL,
        generation_hash TEXT NOT NULL,
        pages_json TEXT NOT NULL,
        created_at TEXT NOT NULL
      );`)
    chmodSync(path, 0o600)

    const readHead = () => db.query<VersionRow, []>(`SELECT revision,parent_revision,operation,page_id,target_revision,
      preview_digest,generation_hash,pages_json,created_at FROM operations_release ORDER BY revision DESC LIMIT 1`).get()

    function parseSnapshot(row: VersionRow): PageSet {
      let set: unknown
      try { set = JSON.parse(row.pages_json) } catch { throw Error("Invalid stored release") }
      if (hash(set) !== row.generation_hash) throw Error("Release generation hash mismatch")
      assertPageSet(set)
      if (!isDeepStrictEqual(Object.keys(set).sort(),ids)) throw Error("Installed applications changed")
      for (const id of ids) {
        const entry = set[id]!
        const current = admit(appDir,byId.get(id)!,entry.source).projection
        if (!isDeepStrictEqual(current,entry.page)) throw Error("Published page dependencies changed")
      }
      return set
    }

    const now = () => new Date().toISOString()
    const put = db.query(`INSERT INTO operations_release
      (revision,parent_revision,operation,page_id,target_revision,preview_digest,generation_hash,pages_json,created_at)
      VALUES (?,?,?,?,?,?,?,?,?)`)
    const install = db.transaction(() => {
      if (readHead()) throw Error("Release store changed during installation")
      const pages: PageSet = {}
      for (const id of ids) {
        const adapter = byId.get(id)!
        const code = requireSource(screenPath(appDir,id), id)
        pages[id] = { source: code, page: admit(appDir, adapter, code).projection }
      }
      const generationHash = hash(pages)
      const previewDigest = hash({ operation: "install", generationHash, revision: 1 })
      put.run(1, null, "install", null, null, previewDigest, generationHash, JSON.stringify(pages), now())
    })

    function requireSource(path: string, id: string): string {
      const code = readFileSync(path, "utf8")
      if (!code || Buffer.byteLength(code) > 16384) throw Error("Missing or oversized initial application page " + id)
      return code
    }

    const initial = readHead()
    if (!initial) install.immediate()
    if (inside(appDir, realpathSync(path))) throw Error("Release database must stay outside the web root")
    let cached: { revision: number; hash: string; pages: PageSet } | undefined

    function active() {
      const row = readHead()
      if (!row) throw Error("Release store is empty")
      if (!cached || cached.revision !== row.revision || cached.hash !== row.generation_hash) {
        const pages = parseSnapshot(row)
        cached = { revision: row.revision, hash: row.generation_hash, pages }
      }
      return cached
    }

    function candidate(id: string, source: string, before: WorkPage) {
      const adapter = byId.get(id)
      if (!adapter || typeof source !== "string" || Buffer.byteLength(source) > 16384) throw Error("Unknown application or oversized source")
      const admitted = admit(appDir, adapter, source).projection
      const comparison = comparePage(before, admitted)
      return { admitted, comparison }
    }

    function preview(id: string, source: string): Preview {
      const current = active()
      const baseline = current.pages[id]?.page
      if (!baseline) throw Error("Missing active application")
      const { admitted, comparison } = candidate(id, source, baseline)
      const digest = hash({ operation: "publish", id, source: hash(source), page: admitted,
        expectedRevision: current.revision, currentHash: current.hash })
      return { id, digest, expectedRevision: String(current.revision), currentHash: current.hash,
        page: admitted, ...comparison }
    }

    function previewRollback(target: number | string): RollbackPreview {
      const targetRevision = asRevision(target)
      const current = active()
      if (targetRevision >= current.revision) throw Error("Rollback must target an earlier release")
      const row = db.query<VersionRow, [number]>(`SELECT revision,parent_revision,operation,page_id,target_revision,
        preview_digest,generation_hash,pages_json,created_at FROM operations_release WHERE revision=?`).get(targetRevision)
      if (!row) throw Error("Unknown rollback revision")
      const targetPages = parseSnapshot(row)
      const changedPages = ids.filter(id => !isDeepStrictEqual(current.pages[id]?.page,targetPages[id]?.page))
      const digest = hash({ operation: "rollback", targetRevision, expectedRevision: current.revision,
        currentHash: current.hash, targetHash: row.generation_hash })
      return { targetRevision: String(targetRevision), digest, expectedRevision: String(current.revision),
        currentHash: current.hash, targetHash: row.generation_hash,
        pages: ids.map(id => structuredClone(targetPages[id]!.page)), changedPages }
    }

    function guard(revision: string, generationHash: string, digest: string) {
      if (!digestPattern.test(digest) || !digestPattern.test(generationHash)) throw Error("Invalid approval digest")
      const expected = asRevision(revision)
      const row = readHead()
      if (!row || row.revision !== expected || row.generation_hash !== generationHash) throw Error("Release changed after preview")
      return row
    }

    function persist(operation: "publish" | "rollback", expected: string, expectedHash: string,
      digest: string, snapshot: PageSet, pageId: string | null, targetRevision: number | null): ReleaseResult {
      const run = db.transaction(() => {
        const current = guard(expected, expectedHash, digest)
        if (current.revision >= versionLimit) throw Error("Release revision limit reached")
        const revision = current.revision + 1
        const generationHash = hash(snapshot)
        put.run(revision, current.revision, operation, pageId, targetRevision, digest,
          generationHash, JSON.stringify(snapshot), now())
        cached = undefined
        return { revision: String(revision), hash: generationHash, pages: ids.map(id => structuredClone(snapshot[id]!.page)) }
      })
      return run.immediate()
    }

    function publish(id: string, source: string, digest: string, expectedRevision: string, expectedHash: string): ReleaseResult {
      const approval = preview(id, source)
      if (approval.expectedRevision !== expectedRevision || approval.currentHash !== expectedHash || approval.digest !== digest)
        throw Error("Page preview approval is stale")
      if (!approval.changes.length) throw Error("Page has no changes")
      const base = active()
      const pages = structuredClone(base.pages)
      pages[id] = { source, page: approval.page }
      return persist("publish", expectedRevision, expectedHash, digest, pages, id, null)
    }

    function rollback(target: number | string, digest: string, expectedRevision: string, expectedHash: string): ReleaseResult {
      const approval = previewRollback(target)
      if (approval.expectedRevision !== expectedRevision || approval.currentHash !== expectedHash || approval.digest !== digest)
        throw Error("Rollback preview approval is stale")
      const targetRevision = asRevision(target)
      const row = db.query<VersionRow, [number]>(`SELECT revision,parent_revision,operation,page_id,target_revision,
        preview_digest,generation_hash,pages_json,created_at FROM operations_release WHERE revision=?`).get(targetRevision)
      if (!row) throw Error("Unknown rollback revision")
      const pages = parseSnapshot(row)
      const result = persist("rollback", expectedRevision, expectedHash, digest, pages, null, targetRevision)
      cached = { revision: Number(result.revision), hash: result.hash, pages }
      return result
    }

    function history(): Audit[] {
      return db.query<Audit, []>(`SELECT revision,parent_revision,operation,page_id,target_revision,
        preview_digest,generation_hash,created_at FROM operations_release ORDER BY revision`).all()
    }

    function snapshot() {
      const current = active()
      return { revision: String(current.revision), hash: current.hash,
        pages: ids.map(id => structuredClone(current.pages[id]!.page)) }
    }

    active()

    return {
      revision: () => String(active().revision),
      pages: () => snapshot().pages,
      snapshot,
      preview,
      previewRollback,
      publish,
      rollback,
      history,
      close() { if (!closed) { db.close(); closed = true } },
    }
  } catch (error) {
    db.close()
    throw error
  }
}
