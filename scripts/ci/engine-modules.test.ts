import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { resolve } from "node:path"
import { engineModules, production, readSources, render } from "./engine-modules.ts"

const source = (crate: string, file: string, text: string) => ({ crate, path: `crates/${crate}/src/${file}`, text })
const library = [
  source("norn-api", "lib.rs", "pub mod routes;\npub mod lost;\npub mod shared;\npub use shared::Answer;\n"),
  source("norn-api", "routes.rs", "use crate::Answer;\npub fn run() {}\n"),
  source("norn-api", "shared.rs", "pub struct Answer;\n"),
  source("norn-api", "lost.rs", "use crate::routes::run;\n"),
]
const reached = (main: string) => engineModules([...library, source("norn-cli", "main.rs", main)]).filter(item => item.reachable).map(item => item.id)

test("a module counts only when a host reaches it", () => {
  expect(reached("use norn_api::routes::run;\n")).toEqual(["norn-api/routes", "norn-api/shared"])
  expect(reached("fn main() {}\n")).toEqual([])
})

test("use in tests and comments does not connect a module", () => {
  expect(reached("// norn_api::lost::x\n#[cfg(test)]\nmod tests {\n    use norn_api::lost::x;\n}\n")).toEqual([])
  expect(production("#[cfg(test)]\nuse a::b;\nfn kept() {}\n")).toContain("fn kept()")
})

test("the committed module list matches the source", () => {
  const root = resolve(import.meta.dir, "../..")
  expect(readFileSync(resolve(root, "crates/norn-api/engine-modules.json"), "utf8")).toBe(render(engineModules(readSources(root))))
})
