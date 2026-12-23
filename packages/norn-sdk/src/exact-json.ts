export type ExactJson = null | boolean | string | readonly ExactJson[] | { readonly [key: string]: ExactJson }
type Json<N> = null | boolean | string | N | readonly Json<N>[] | { readonly [key: string]: Json<N> }

const NUMBER = /-?(?:0|[1-9]\d*)(?:\.\d+)?(?:e[+-]?\d+)?/iy
const HEX = /^[0-9a-f]{4}$/i
const ESCAPES = new Set(['"', "\\", "/", "b", "f", "n", "r", "t"])
const WORDS = [["true", true], ["false", false], ["null", null]] as const
const SPACE = /[ \t\n\r]*/y

export function parseExactJson(text: string): ExactJson | undefined {
  return readJson(text, (token) => token)
}

const MAX_DEPTH = 1_000

export function readJson<N>(text: string, number: (token: string, path: readonly string[]) => N): Json<N> | undefined {
  let at = 0
  const path: string[] = []
  const space = () => { SPACE.lastIndex = at; SPACE.exec(text); at = SPACE.lastIndex }
  const next = (character: string) => { if (text[at] !== character) return false; at++; return true }
  const string = (): string | undefined => {
    const start = at
    if (!next("\"")) return undefined
    for (;;) {
      const c = text.charCodeAt(at)
      if (Number.isNaN(c) || c < 0x20) return undefined
      if (c === 0x22) { at++; return JSON.parse(text.slice(start, at)) as string }
      if (c === 0x5c) {
        const escape = text[at + 1]
        if (escape === "u" && HEX.test(text.slice(at + 2, at + 6))) at += 6
        else if (escape !== undefined && ESCAPES.has(escape)) at += 2
        else return undefined
        continue
      }
      at++
    }
  }
  const child = (key: string): Json<N> | undefined => {
    path.push(key)
    const result = value()
    path.pop()
    return result
  }
  const object = (): Json<N> | undefined => {
    const members: Record<string, Json<N>> = {}
    space()
    if (next("}")) return members
    do {
      space()
      const name = string()
      space()
      if (name === undefined || !next(":")) return undefined
      const member = child(name)
      if (member === undefined) return undefined
      Object.defineProperty(members, name, { value: member, enumerable: true, writable: true, configurable: true })
      space()
    } while (next(","))
    return next("}") ? members : undefined
  }
  const list = (): Json<N> | undefined => {
    const items: Json<N>[] = []
    space()
    if (next("]")) return items
    do {
      const item = child(String(items.length))
      if (item === undefined) return undefined
      items.push(item)
      space()
    } while (next(","))
    return next("]") ? items : undefined
  }
  function value(): Json<N> | undefined {
    if (path.length > MAX_DEPTH) return undefined
    space()
    if (next("{")) return object()
    if (next("[")) return list()
    if (text[at] === "\"") return string()
    for (const [word, constant] of WORDS) {
      if (text.startsWith(word, at)) { at += word.length; return constant }
    }
    NUMBER.lastIndex = at
    const digits = NUMBER.exec(text)
    if (digits === null) return undefined
    at = NUMBER.lastIndex
    return number(digits[0], path)
  }
  const parsed = value()
  space()
  return at === text.length ? parsed : undefined
}
