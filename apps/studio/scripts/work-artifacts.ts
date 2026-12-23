import { Database } from "bun:sqlite"
import { randomUUID } from "node:crypto"
import { chmodSync, existsSync, lstatSync, realpathSync } from "node:fs"
import { join } from "node:path"
import { inOrder, legible, openTo, readContent, readTitle, renamed, trimmed, type OpenPages, type Artifact, type ArtifactCommand, type ArtifactContent, type ArtifactRefusal } from "../exact/artifact-model.ts"

type Row = { id: string; version: number; space: string; title: string; content: string; pinned: number; maker: string; at: string; removed: string | null }
export type Reader = { workspace: string; person: string; pages: OpenPages; names: ReadonlyMap<string, string> }
export type ArtifactChange = { id: string; version: number } | { refused: ArtifactRefusal }
const most = 500, keptDays = 30
const partsOf = (content: ArtifactContent) => content.kind === "dashboard" ? content.tiles.length : 1

export function openArtifacts(home: string) {
  const path = join(home, "artifacts.sqlite")
  if (existsSync(path) && (!lstatSync(path).isFile() || realpathSync(path) !== path)) throw Error("Use a private artifact database.")
  const db = new Database(path, { create: true, strict: true })
  chmodSync(path, 0o600)
  db.exec("PRAGMA busy_timeout=3000; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL")
  db.exec("CREATE TABLE IF NOT EXISTS artifact (workspace TEXT NOT NULL, id TEXT NOT NULL, version INTEGER NOT NULL, space TEXT NOT NULL, title TEXT NOT NULL, content TEXT NOT NULL, pinned INTEGER NOT NULL CHECK (pinned IN (0,1)), maker TEXT NOT NULL, at TEXT NOT NULL, removed TEXT, PRIMARY KEY (workspace, id)) STRICT")
  const kept = db.query<Row, [string]>("SELECT * FROM artifact WHERE workspace=? AND removed IS NULL")
  const one = db.query<Row, [string, string]>("SELECT * FROM artifact WHERE workspace=? AND id=?")
  const add = db.query("INSERT INTO artifact (workspace,id,version,space,title,content,pinned,maker,at) VALUES (?,?,1,?,?,?,0,?,?)")
  const write = db.query("UPDATE artifact SET version=version+1, space=?, title=?, pinned=?, removed=? WHERE workspace=? AND id=? AND version=?")
  const clear = db.query("DELETE FROM artifact WHERE workspace=? AND removed IS NOT NULL AND removed<?")

  function list({ workspace, person, pages, names }: Reader): Artifact[] {
    return inOrder(kept.all(workspace).flatMap((row): Artifact[] => {
      const held = legible(() => ({ content: readContent(JSON.parse(row.content)), title: readTitle(JSON.parse(row.title)) }))
      if (!held) return []
      const { content, title } = held, mine = row.maker === person, open = openTo(content, pages, mine), others = mine ? openTo(content, pages, false) : null
      return open ? [{ id: row.id, version: row.version, space: row.space, title, content: open.content, partial: mine && open.partial, reach: !mine ? "" : !others ? "none" : partsOf(others.content) < partsOf(open.content) ? "part" : "all", pinned: row.pinned === 1, maker: names.get(row.maker) ?? "", mine, at: row.at }] : []
    }))
  }
  const change = db.transaction(({ workspace, person, pages }: Reader, command: ArtifactCommand, now: Date): ArtifactChange => {
    if (command.op === "save") {
      const open = openTo(command.content, pages, true)
      if (!open || open.partial) return { refused: "page" }
      clear.run(workspace, new Date(now.getTime() - keptDays * 86400000).toISOString())
      if (kept.all(workspace).length >= most) return { refused: "full" }
      const id = randomUUID()
      add.run(workspace, id, command.space, JSON.stringify(trimmed(command.title)), JSON.stringify(command.content), person, now.toISOString())
      return { id, version: 1 }
    }
    const row = one.get(workspace, command.id)
    if (!row || row.maker !== person || (row.removed !== null) !== (command.op === "restore")) return { refused: "missing" }
    const content = legible(() => readContent(JSON.parse(row.content)))
    if (command.op !== "delete" && (!content || !openTo(content, pages, true))) return { refused: "missing" }
    if (row.version !== command.version) return { refused: "changed" }
    write.run(command.op === "move" ? command.space : row.space, command.op === "rename" ? JSON.stringify(renamed(legible(() => readTitle(JSON.parse(row.title))), command.title, command.locale)) : row.title,
      command.op === "pin" ? Number(command.pinned) : row.pinned, command.op === "delete" ? now.toISOString() : null, workspace, row.id, row.version)
    return { id: row.id, version: row.version + 1 }
  })
  return { list, change: (reader: Reader, command: ArtifactCommand, now = new Date()) => change.immediate(reader, command, now), close: () => db.close() }
}
