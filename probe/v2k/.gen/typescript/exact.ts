const malformed = (): never => { throw new Error("Source is not the JSON of one document") }

const space = (source: string, at: number): number => {
  while (at < source.length && " \t\n\r".includes(source[at] ?? "")) at += 1
  return at
}

function stringEnd(source: string, at: number): number {
  let index = at + 1
  while (source[index] !== '"') {
    if (index >= source.length) malformed()
    index += source[index] === "\\" ? 2 : 1
  }
  return index + 1
}

export const member = (key: string): string => key.replaceAll("~", "~0").replaceAll("/", "~1")

export function numberTexts(source: string): ReadonlyMap<string, string> {
  const texts = new Map<string, string>()
  const value = (start: number, pointer: string): number => {
    const at = space(source, start)
    const first = source[at]
    if (first === '"') return stringEnd(source, at)
    if (first === "{" || first === "[") {
      const close = first === "{" ? "}" : "]"
      const keys = new Set<string>()
      let index = space(source, at + 1)
      for (let position = 0; source[index] !== close; position += 1) {
        let token = String(position)
        if (first === "{") {
          if (source[index] !== '"') malformed()
          const keyEnd = stringEnd(source, index)
          token = member(JSON.parse(source.slice(index, keyEnd)) as string)
          if (keys.has(token)) malformed()
          keys.add(token)
          index = space(source, keyEnd)
          if (source[index] !== ":") malformed()
          index += 1
        }
        index = space(source, value(index, `${pointer}/${token}`))
        if (source[index] === ",") index = space(source, index + 1)
        else if (source[index] !== close) malformed()
      }
      return index + 1
    }
    let end = at
    while (end < source.length && !",}] \t\n\r".includes(source[end] ?? "")) end += 1
    if (end === at) malformed()
    const text = source.slice(at, end)
    if (text !== "true" && text !== "false" && text !== "null") texts.set(pointer, text)
    return end
  }
  value(0, "")
  return texts
}

export type Origin = "recorded" | "live"

export interface Read<T> {
  readonly document: T
  readonly numbers: ReadonlyMap<string, string>
  readonly origin: Origin
}

export const readDocument = <T,>(source: string, origin: Origin): Read<T> =>
  ({ document: JSON.parse(source) as T, numbers: numberTexts(source), origin })
