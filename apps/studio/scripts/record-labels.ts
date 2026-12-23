type Labels = { name: string; own: string; fields: ReadonlyMap<string, string> }

const dict = (value: unknown): Record<string, unknown> => value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {}
const joined = (value: unknown) => Array.isArray(value) ? [...new Set(value.map(String))].sort().join() : ""

function labelled(artifacts: readonly unknown[]) {
  return new Map(artifacts.flatMap((artifact): [string, Labels][] => {
    const object = dict(dict(dict(dict(dict(artifact).payload).extensions)["norn.v2/1.0.0"]).object)
    return typeof object.name !== "string" ? [] : [[object.name, { name: object.name.slice(object.name.indexOf(".") + 1), own: joined(object.markings),
      fields: new Map(Object.entries(dict(object.properties)).map(([key, value]) => [key, joined(dict(value).markings)])) }]]
  }))
}

export type LabelChange = { type: string; name: string; field: string; removed: boolean }

export function labelChanges(before: readonly unknown[], after: readonly unknown[]): LabelChange[] {
  const next = labelled(after)
  const change = (type: string, name: string, field: string, was: string, now: string): LabelChange[] => was === now ? [] : [{ type, name, field, removed: !now }]
  return [...labelled(before)].flatMap(([type, { name, own, fields }]) => {
    const now = next.get(type)
    if (!now) return own || [...fields.values()].some(Boolean) ? [{ type, name, field: "", removed: true }] : []
    return [...change(type, name, "", own, now.own), ...[...fields].flatMap(([field, was]) => change(type, name, field, was, now.fields.get(field) ?? ""))]
  })
}
