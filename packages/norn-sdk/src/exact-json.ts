export type ExactJson = null | boolean | string | readonly ExactJson[] | { readonly [key: string]: ExactJson }
import { JsonScanner, type Json } from "./exact-json-scanner.ts"

function parse<N>(text: string, onNumber: ((token: string, path: readonly string[]) => N) | null): Json<N> | undefined {
  const scanner = new JsonScanner(text, onNumber)
  const parsed = scanner.readValue(0)
  scanner.skipSpace()
  return scanner.at === scanner.len ? parsed : undefined
}
export function parseExactJson(text: string): ExactJson | undefined {
  return parse<string>(text, null)
}



export function readJson<N>(text: string, number: (token: string, path: readonly string[]) => N): Json<N> | undefined {
  return parse(text, number)
}
