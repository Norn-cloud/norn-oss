import { recordInitials } from "./work-items.ts"

export const identityTones = ["blue", "sky", "petrol", "violet", "plum", "clay", "slate"] as const
export type IdentityTone = typeof identityTones[number]

export type IdentityMark = { initials: string; icon: string; face: string }

type Held = { key: string; person: boolean }
const accounts = new Set(["user", "user_id", "account", "account_id", "principal", "principal_id", "subject", "login", "actor_id", "member_id"])

export const kindWords = (type: string) => type.slice(type.lastIndexOf(".") + 1).split(/(?=[A-Z])|_/).map(word => word.toLowerCase()).filter(Boolean)
export const faceKeys = (fields: readonly Held[], called: string) =>
  [...fields.filter(field => field.person && accounts.has(field.key)).slice(0, 1).map(field => field.key), called + "_code"]
export const faceId = (keys: readonly string[], values: Readonly<Record<string, unknown>>, id: string) =>
  keys.map(key => values[key]).find((value): value is string => typeof value === "string" && value !== "") ?? id

export const personMark = (person: { face: string; name: string }): IdentityMark =>
  ({ initials: recordInitials(person.name), icon: "person", face: person.face })
