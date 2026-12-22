import { readRefused } from "../exact/activity.ts"
import { missingDuties } from "../exact/generated-model.ts"

const accepted = new Set(["actor", "from", "to", "limit", "cursor"])

export async function dutiesOnPage(asked: URLSearchParams, read: (query: URLSearchParams) => Promise<Response>, artifacts: readonly unknown[],
  held: ReadonlyMap<string, readonly string[]>): Promise<{ status: number } | { missing: { action: string; actor: string; roles: string[] }[] }> {
  const names = [...asked.keys()]
  if (names.some(name => !accepted.has(name)) || new Set(names).size !== names.length || [...asked.values()].some(text => text.length > 4096)) return { status: 400 }
  const page = await read(asked)
  if (!page.ok) return { status: page.status === 400 || page.status === 403 ? page.status : 503 }
  const text = await page.text(), entries = readRefused(text).entries
  if (typeof (JSON.parse(text) as { intact?: unknown }).intact !== "boolean") return { status: 403 }
  const tries = new Map(entries.filter(item => item.reason === "not_allowed").map(item => [item.action + " " + item.actor, item]))
  return { missing: [...tries.values()].flatMap(({ action, actor }) => {
    const roles = held.has(actor) ? missingDuties(artifacts, action, held.get(actor)!) : []
    return roles.length ? [{ action, actor, roles }] : []
  }) }
}
