import { Effect, Result } from "effect"
/**
 * JSON text read with every number kept as its exact source token (a string), never a binary64
 * `number`: the cell's runtime values are exact decimals (`norn_ir::RuntimeValue`), and
 * `JSON.parse` rounds `9007199254740993` and drops the scale of `12.500`. Pure TypeScript, so it
 * reads the same in every engine. Strings are decoded by `JSON.parse` on their own token; objects
 * own every member (a `__proto__` key is a member, not a prototype). Anything that is not JSON
 * (RFC 8259) returns `undefined`.
 */

export type ExactJson = null | boolean | string | readonly ExactJson[] | { readonly [key: string]: ExactJson }
type Json<N> = null | boolean | string | N | readonly Json<N>[] | { readonly [key: string]: Json<N> }

const NUMBER = /-?(?:0|[1-9]\d*)(?:\.\d+)?(?:e[+-]?\d+)?/iy
const HEX = /^[0-9a-f]{4}$/i
const ESCAPES = new Set(['"', "\\", "/", "b", "f", "n", "r", "t"])
const SPACE = /[ \t\n\r]*/y

export function parseExactJson(text: string): ExactJson | undefined {
  return readJson(text, (token) => token)
}

/** Decode numbers using their position in the wire document. */
export function readJson<N>(text: string, number: (token: string, path: readonly string[]) => N): Json<N> | undefined {
  let at = 0
  const path: string[] = []
  const fail = (): never => Result.getOrThrowWith(Result.gen(function* () { return yield* Result.fail(new SyntaxError(`not JSON at ${at}`)) }), error => error)
  const space = () => { SPACE.lastIndex = at; SPACE.exec(text); at = SPACE.lastIndex }
  const token = (pattern: RegExp): string | null => {
    pattern.lastIndex = at
    const match = pattern.exec(text)
    if (match === null) return null
    at = pattern.lastIndex
    return match[0]
  }
  /** One string token, scanned in one pass (no regex backtracking): its raw text, quotes included. */
  const string = (): string => {
    const start = at
    if (text[at] !== "\"") fail()
    at++
    for (;;) {
      const c = text.charCodeAt(at)
      if (Number.isNaN(c) || c < 0x20) fail()
      if (c === 0x22) { at++; return text.slice(start, at) }
      if (c === 0x5c) {
        const escape = text[at + 1]
        if (escape === "u") { if (!HEX.test(text.slice(at + 2, at + 6))) fail(); at += 6 } else if (escape !== undefined && ESCAPES.has(escape)) at += 2
        else fail()
        continue
      }
      at++
    }
  }
  const keyword = (word: string) => { if (text.startsWith(word, at)) { at += word.length; return true } return false }
  const child = (key: string): Json<N> => {
    path.push(key)
    const result = value()
    path.pop()
    return result
  }
  function value(): Json<N> {
    space()
    const c = text[at]
    if (c === "{") {
      at++
      const object: Record<string, Json<N>> = {}
      space()
      if (text[at] === "}") { at++; return object }
      for (;;) {
        space()
        const key = string()
        space()
        if (text[at] !== ":") fail()
        at++
        const name = JSON.parse(key) as string
        Object.defineProperty(object, name, { value: child(name), enumerable: true, writable: true, configurable: true })
        space()
        if (text[at] === ",") { at++; continue }
        if (text[at] === "}") { at++; return object }
        return fail()
      }
    }
    if (c === "[") {
      at++
      const list: Json<N>[] = []
      space()
      if (text[at] === "]") { at++; return list }
      for (;;) {
        list.push(child(String(list.length)))
        space()
        if (text[at] === ",") { at++; continue }
        if (text[at] === "]") { at++; return list }
        return fail()
      }
    }
    if (c === "\"") return JSON.parse(string()) as string
    if (keyword("true")) return true
    if (keyword("false")) return false
    if (keyword("null")) return null
    const digits = token(NUMBER) ?? fail()
    return number(digits, path)
  }
  const parsed = Result.try(() => {
    const result = value()
    space()
    return at === text.length ? result : undefined
  })
  if (Result.isSuccess(parsed)) return parsed.success
  if (parsed.failure instanceof SyntaxError || parsed.failure instanceof RangeError) return undefined
  return Effect.runSync(Effect.die(parsed.failure))
}
