import { fill, isolate } from "../exact/area-text.ts"
import { messages } from "./studio-text-ar.ts"

type Key = keyof typeof messages
type Slots<Text> = Text extends `${string}{${infer Name}}${infer Rest}` ? Name | Slots<Rest> : never
type Ours = { ours: string }
type Value = string | Ours

const limit = 4000
const kept = new Map<string, { key: Key; values: Readonly<Record<string, Value>> }>()
const read = (value: Value) => typeof value === "string" ? value : value.ours

export const ours = (text: string): Ours => ({ ours: text })

export function told<const K extends Key>(key: K, values: Readonly<Record<Slots<K>, Value>>): string {
  const held: Readonly<Record<string, Value>> = values
  const text = fill(key, Object.fromEntries(Object.entries(held).map(([name, value]) => [name, read(value)])))
  kept.delete(text)
  kept.set(text, { key, values: held })
  if (kept.size > limit) kept.delete(kept.keys().next().value!)
  return text
}

export function toldArabic(text: string, say: (text: string) => string, label: (name: string) => string): string | undefined {
  const known = kept.get(text)
  return known && fill(messages[known.key], Object.fromEntries(Object.entries(known.values).map(([name, value]) => [name, typeof value === "string" ? label(value) : say(value.ours)])), isolate)
}
