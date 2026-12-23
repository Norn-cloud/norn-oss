import { recordInitials } from "./work-items.ts"

export const identityTones = ["blue", "sky", "petrol", "violet", "plum", "clay", "slate"] as const
export type IdentityTone = typeof identityTones[number]

export type IdentityMark = { initials: string; icon: string; tone: IdentityTone | "neutral" }

function hash(value: string) {
  let sum = 2166136261
  for (let at = 0; at < value.length; at++) sum = Math.imul(sum ^ value.charCodeAt(at), 16777619)
  return sum >>> 0
}

const seededTone = (id: string): IdentityTone => identityTones[hash(id) % identityTones.length]!

export const personMark = (person: { id: string; name: string }): IdentityMark =>
  ({ initials: recordInitials(person.name), icon: "person", tone: seededTone(person.id) })
