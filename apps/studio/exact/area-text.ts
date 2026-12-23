export const months = "Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec".split(" ")
export type Values = Readonly<Record<string, string>>
export type Say<K extends string> = (key: K, values?: Values) => string

const mixed = /[\u0600-\u06ff]/, led = /^[^A-Za-z\u0600-\u06ff]*[A-Za-z]|[\u2066-\u2068]/
export const isolate = (value: string) => (mixed.test(value) && led.test(value) ? "\u2067" : "\u2068") + value + "\u2069"

export function fill(text: string, values: Values = {}, wrap: (value: string) => string = value => value) {
  return text.replace(/\{([a-z]+)\}/g, (slot, name: string) => Object.hasOwn(values, name) ? wrap(values[name]!) : slot)
}

export function joined(language: string | undefined, ...parts: string[]) {
  return parts.map(part => isArabic(language ?? "en") ? isolate(part) : part).join(" · ")
}

export const english = (key: string, values?: Values) => fill(key, values)

export const isArabic = (language: string) => /^ar(?:-|$)/i.test(language)

export function arabic<K extends string>(messages: Readonly<Record<K, string>>): Say<K> {
  return (key, values) => fill(messages[key], values, isolate)
}

export async function areaText<K extends string>(language: string,
  load: () => Promise<{ messages: Readonly<Record<K, string>> }>): Promise<Say<K>> {
  if (!isArabic(language)) return english
  const area = await load().catch(() => undefined)
  return area ? arabic(area.messages) : english
}

export const listed = (items: readonly string[]) => items.join(items.some(item => /[\u0600-\u06ff]/.test(item)) ? "، " : ", ")
