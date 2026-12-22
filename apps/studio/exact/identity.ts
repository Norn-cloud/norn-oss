import { recordInitials } from "./work-items.ts"

export const identityTones = ["blue", "sky", "petrol", "violet", "plum", "clay", "slate"] as const
export type IdentityTone = typeof identityTones[number]

export type IdentityMark = { shape: "circle" | "square"; picture: string; initials: string; icon: string; tone: IdentityTone | "neutral" }

function hash(value: string) {
  let sum = 2166136261
  for (let at = 0; at < value.length; at++) sum = Math.imul(sum ^ value.charCodeAt(at), 16777619)
  return sum >>> 0
}

export const seededTone = (id: string): IdentityTone => identityTones[hash(id) % identityTones.length]!

export const hiddenMark: IdentityMark = Object.freeze({ shape: "square", picture: "", initials: "", icon: "hidden", tone: "neutral" })

const ownPicture = (value: string) => /^\/(?!\/)[^\\\s]*$/.test(value) || /^data:image\/(png|jpeg|webp|gif);base64,[A-Za-z0-9+/=]+$/.test(value) ? value : ""

export function personMark(person: { id: string; name: string; picture?: string }): IdentityMark {
  const picture = ownPicture(person.picture ?? "")
  const initials = recordInitials(person.name)
  return { shape: "circle", picture, initials: picture ? "" : initials, icon: "person", tone: seededTone(person.id) }
}
