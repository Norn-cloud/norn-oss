import type { Blueprint } from "../exact/blueprint.ts"
import type { MemberModel } from "../exact/generated-model.ts"
import type { ValueLimit } from "../exact/value-limit.ts"
import type { SourceModule } from "./source-modules.ts"
import { editedRow, readSourceRules, type SourceRow } from "./source-rules.ts"

type Release = { revision: number; author: string; at: string; blueprint: Blueprint }
type Row = { object: string; row: SourceRow }

const placed = ({ object, row }: Row) => object + "/" + row.key

export function limitHistory(sources: (project: Blueprint) => SourceModule[]) {
  const bySource = new Map<string, Row[]>(), series = new Map<string, ValueLimit>()
  let start: ValueLimit["start"] = "installed"
  function rowsOf(project: Blueprint): Row[] {
    const key = (project.modules ?? []).map(module => module.digest).join(" ")
    let written = bySource.get(key)
    if (!written) bySource.set(key, written = readSourceRules(sources(project)).flatMap(object => object.rows.map(row => ({ object: object.id, row }))))
    const edits = (project.sourceRules ?? []).map((edit): Row => ({ object: edit.object, row: editedRow(edit) })), edited = new Set(edits.map(placed))
    return [...written.filter(item => !edited.has(placed(item))), ...edits]
  }
  function add({ revision, author, at, blueprint }: Release) {
    let rows: Row[]
    try { rows = rowsOf(blueprint) } catch { series.clear(); start = "unread"; return }
    const found = new Map<string, Omit<ValueLimit, "versions"> & { most: string | null }>()
    for (const { object, row } of rows) {
      const [part, ...others] = row.parts
      if (row.off || !part || others.length || part.other || part.operator !== "gt") continue
      for (const name of row.on.split("+")) {
        const action = object.split(".")[0] + "." + name, key = JSON.stringify([object, part.field, action])
        found.set(key, { object, field: part.field, action, start, most: found.has(key) ? null : part.value })
      }
    }
    for (const key of new Set([...series.keys(), ...found.keys()])) {
      const now = found.get(key), before = series.get(key), most = now ? now.most : ""
      if (before && before.versions.at(-1)!.most === most) continue
      const { most: _, ...named } = now ?? { ...before!, most: "" }
      series.set(key, { ...named, start: before?.start ?? start, versions: [...before?.versions ?? [], { release: revision, at, by: author, most }] })
    }
    start = "added"
  }
  return { add, all: (): readonly ValueLimit[] => [...series.values()] }
}

export function limitsFor(model: MemberModel, limits: readonly ValueLimit[], people: readonly { id: string; name: string }[]): ValueLimit[] {
  const actions = new Set(model.actions.map(action => action.id))
  const open = new Set(model.objects.flatMap(object => object.fields.filter(field => !field.marking).map(field => object.type + "/" + field.key)))
  return limits.filter(limit => actions.has(limit.action) && open.has(limit.object + "/" + limit.field)).map(limit => ({ ...limit,
    versions: limit.versions.map(version => ({ ...version, by: people.find(person => person.id === version.by)?.name ?? "" })) }))
}
