import { createHash } from "node:crypto"
import * as Schema from "effect/Schema"
import { decodeStrict } from "../exact/studio-schema.ts"

const key = /^[a-z][a-z0-9-]{0,47}$/
const set = Schema.Array(Schema.String.check(Schema.isPattern(key))).check(Schema.isMaxLength(64))
const grants = Schema.Struct({
  spaces: set, steward: Schema.optionalKey(Schema.Boolean),
  memberships: Schema.optionalKey(set), writers: Schema.optionalKey(set),
  requests: Schema.optionalKey(set), desks: Schema.optionalKey(set),
  audience: Schema.optionalKey(set), publishers: Schema.optionalKey(set), voters: Schema.optionalKey(set),
})
export const RoomDirectory = Schema.Record(Schema.String, grants)
export type RoomDirectory = typeof RoomDirectory.Type

export function roomClaims(directory: RoomDirectory | undefined, user: string) {
  if (!directory || !Object.hasOwn(directory,user)) return
  const {steward,...sets} = decodeStrict(grants,directory[user])
  if (sets.writers?.some(id => !sets.memberships?.includes(id)) || sets.voters?.some(id => !sets.audience?.includes(id)))
    throw Error("Room grants require membership")
  const attributes: Record<string,string[]> = {}
  for (const [name,ids] of Object.entries(sets)) {
    if (new Set(ids).size !== ids.length) throw Error("Duplicate room assignment")
    if (ids.length) attributes["room_"+name] = [...ids].sort()
  }
  const roles = Object.keys(attributes)
  if (steward) roles.push("room_steward","room_creator")
  if (!roles.length) return
  const revision = createHash("sha256").update(JSON.stringify([roles,attributes])).digest("hex")
  return {roles,attributes,revision}
}

const objects = /^\/v1\/objects\/rooms\.(Space|Room|WorkThread|ThreadEntry|TriageState|Vote)(?:\/[A-Za-z0-9_-]+)?$/
const actions = /^\/v2\/actions\/rooms\.(create_space|create_room|post|reply|queue|mark|change|vote)(?:\/preflight)?$/

export function invalidRoomRoute(path:string) {
  try {
    return /^\/(?:v1\/objects|v2\/actions)\/rooms[.]/.test(decodeURIComponent(path)) && !roomRoute(path)
  } catch { return true }
}

export function roomRoute(path: string) {
  return objects.test(path) || actions.test(path)
}

export function roomCommand(path: string, user: string, bytes: Uint8Array | undefined) {
  const operation = actions.exec(path)?.[1]
  if (!bytes || !operation) return
  try {
    const body = JSON.parse(new TextDecoder("utf-8",{fatal:true}).decode(bytes))
    const { ids, input, idempotencyKey } = body
    if (typeof idempotencyKey !== "string" || !idempotencyKey.trim() || idempotencyKey.length > 128 ||
        !ids || !input || !Object.values(ids).every(id => typeof id === "string" && /^[A-Za-z0-9_-]{1,128}$/.test(id))) return
    const created = new Map([["post","thread"],["reply","entry"],["mark","state"],["vote","vote"]]).get(operation)
    if (created && !ids[created]?.startsWith(roomPrefix(user))) return
    if (operation === "create_space" || operation === "create_room" || operation === "post") {
      const id = operation === "create_space" ? ids.space : operation === "create_room" ? ids.room : ids.thread
      if (id !== input.id || (operation !== "post" && !key.test(id)) || !input.title.trim()) return
    }
    if (operation === "reply" && !input.body.trim()) return
    if (["mark","change","queue"].includes(operation) && (input.attention === "snoozed") !== (input.snooze_until != null)) return
    body.idempotencyKey = createHash("sha256").update(JSON.stringify([user,operation,idempotencyKey])).digest("hex")
    return Buffer.from(JSON.stringify(body))
  } catch { return }
}

export function roomPrefix(user: string) {
  return Buffer.from(user).toString("base64url") + "_"
}
