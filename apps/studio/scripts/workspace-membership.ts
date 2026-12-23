import * as Schema from "effect/Schema"
import { projectModel } from "../exact/generated-model.ts"
import { businessDay } from "../exact/work-items.ts"
import { userSubject } from "./work-identity.ts"

const Property = Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}$/))
const Zone = Schema.String.check(Schema.makeFilter<string>(name => {
  try { return !!businessDay(name, new Date()) }
  catch { return "Name a time zone such as Africa/Cairo" }
}))
export const MembershipSchema = Schema.Struct({
  record: Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}\.[A-Z][A-Za-z0-9_]{0,63}$/)),
  person: Property, state: Property, active: Schema.Array(Schema.String).check(Schema.isMinLength(1)),
  where: Schema.optionalKey(Schema.Record(Property, Schema.String)),
  from: Schema.optionalKey(Property), until: Schema.optionalKey(Property), timezone: Zone,
})
export type Membership = typeof MembershipSchema.Type
export type Standing = "active" | "inactive" | "unknown"

const Held = Schema.Struct({ id: Schema.String, objectType: Schema.String, withheld: Schema.Boolean,
  withheldProperties: Schema.Array(Schema.String), values: Schema.NullOr(Schema.Record(Schema.String, Schema.Unknown)) })
const Page = Schema.Struct({ records: Schema.Array(Held) })
const day = /^\d{4}-\d{2}-\d{2}$/

function holds({ state, active, where = {}, from, until }: Membership, values: Readonly<Record<string, unknown>>, today: string) {
  const bound = (key: string | undefined, fits: (date: string) => boolean) => {
    const date = key === undefined ? undefined : values[key]
    return date === undefined || date === null || (typeof date === "string" && day.test(date) && fits(date))
  }
  const held = values[state]
  return typeof held === "string" && active.includes(held) && Object.entries(where).every(([key, value]) => values[key] === value) && bound(from, date => date <= today) && bound(until, date => date >= today)
}

type Source = {
  membership: Membership
  scope: string
  origin: string
  release: () => string
  definitions: () => Promise<readonly unknown[]>
  token: (roles: string[], seconds: number) => string
}

export async function membershipReader({ membership, scope, origin, release, definitions, token }: Source) {
  const { record, person, state, active, where = {}, from, until, timezone } = membership
  const judged = [state, ...Object.keys(where), ...from === undefined ? [] : [from], ...until === undefined ? [] : [until]]
  let bearer = "", renew = 0, roles: string[] = [], admitted = "", admission: { release: string; done: Promise<void> } | undefined
  const readers = async () => {
    const model = projectModel(await definitions()), object = model.objects.find(item => item.type === record)
    if (!object) throw Error(record + " holds the company's roles and is not installed")
    const typed = (key: string, ...kinds: string[]) => {
      const field = object.fields.find(item => item.key === key), type = field?.type.kind === "option" ? field.type.inner : field?.type
      if (!field || !type || !kinds.includes(type.kind)) throw Error(`${record} has no ${kinds.join(" or ")} property named ${key}`)
      return field
    }
    typed(person, "text")
    for (const [key, value] of Object.entries(where)) {
      const field = typed(key, "text", "enum")
      if (field.type.kind === "enum" && !field.type.values.includes(value)) throw Error(`${record} never has ${value} as its ${key}`)
    }
    for (const key of [from, until]) if (key !== undefined) typed(key, "date")
    const states = object.lifecycle?.property === state ? object.lifecycle.states : Object.keys(typed(state, "enum").values)
    const missing = active.find(name => !states.includes(name))
    if (missing !== undefined) throw Error(`${record} is never ${missing}`)
    return [...model.access.reads.get(record) ?? []].sort()
  }
  const admit = async () => {
    const current = release()
    if (current !== admitted) {
      if (admission?.release !== current) admission = { release: current, done: readers().then(found => {
        roles = found
        admitted = current
        renew = 0
      }).finally(() => { admission = undefined }) }
      await admission.done
    }
    if (Date.now() < renew) return
    bearer = token(roles, 240)
    renew = Date.now() + 180_000
  }
  await admit()
  const known = new Map<string, string>()
  const read = async <S extends Schema.ConstraintDecoder<unknown>>(schema: S, path: string): Promise<S["Type"] | null> => {
    for (let left = 3; left; left--) {
      await admit()
      const response = await fetch(`${origin}/v1/objects/${encodeURIComponent(record)}${path}${scope}`, {
        headers: { authorization: "Bearer " + bearer }, cache: "no-store", redirect: "error", signal: AbortSignal.timeout(5_000),
      })
      if (response.ok) return Schema.decodeUnknownSync(schema)(await response.json())
      await response.body?.cancel()
      if (response.status === 404) return null
      if (response.status !== 409) throw Error(`${record} could not be read: ${response.status}`)
    }
    throw Error(record + " kept changing while it was read")
  }
  const fits = (held: typeof Held.Type | null, id: string) => held !== null && held.objectType === record && !held.withheld && held.values !== null &&
    held.values[person] === id && !judged.some(key => held.withheldProperties.includes(key)) &&
    holds(membership, held.values, businessDay(timezone, new Date()))
  return async (user: string): Promise<Standing> => {
    try {
      const id = userSubject(user).principal, last = known.get(id)
      if (last !== undefined && fits(await read(Held, "/" + encodeURIComponent(last) + "?"), id)) return "active"
      const page = await read(Page, "?limit=200&filter=" + encodeURIComponent(JSON.stringify({ all: [{ property: person, op: "eq", value: id }] })) + "&")
      const held = page?.records.find(item => fits(item, id))
      if (!held) return "inactive"
      known.set(id, held.id)
      return "active"
    } catch (error) {
      console.error(error instanceof Error ? error.message : error)
      return "unknown"
    }
  }
}
