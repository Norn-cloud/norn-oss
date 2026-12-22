export type Values = Readonly<Record<string, string>>
export type Say<K extends string> = (key: K, values?: Values) => string

export const isolate = (value: string) => "\u2068" + value + "\u2069"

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
