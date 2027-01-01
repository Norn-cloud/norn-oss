import { mkdirSync, writeFileSync } from "node:fs"
import { join } from "node:path"

function messageId(source: string): string {
  if (source.includes("\0")) throw Error("Invalid source message")
  let hash = 0xcbf29ce484222325n
  for (const byte of new TextEncoder().encode("\0" + source))
    hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n)
  return "m" + hash.toString(16).padStart(16, "0")
}

const dir = process.argv[2]
if (!dir) throw Error("Expected an Exact project directory")
const source = join(import.meta.dir, "studio-lexicon.ts")
function norn(...args: string[]) {
  const run = Bun.spawnSync(["norn", ...args, "--org", "local", "--env", "dev"])
  if (run.exitCode !== 0) throw Error(run.stderr.toString() || run.stdout.toString())
  return JSON.parse(run.stdout.toString())
}
if (norn("check", "--source", source, "--format", "compact").admitted !== true) throw Error("Lexicon refused")
const [artifact] = norn("compile", source)
const tables = { en: new Map<string, string>(), ar: new Map<string, string>() }
if (artifact?.kind !== "labels") throw Error("Missing Norn labels")
for (const { target, label } of artifact.payload.entries) {
  if (target.kind !== "uiString" || target.namespace !== "studio.ui" || typeof label?.en !== "string"
      || target.contentHash !== messageId(label.en) || tables.en.has(label.en) || typeof label.ar !== "string" || !label.ar)
    throw Error("Unknown or duplicate Exact message")
  tables.en.set(label.en, label.en)
  tables.ar.set(label.en, label.ar)
}
if (!tables.en.size) throw Error("Incomplete Exact messages")
mkdirSync(join(dir, "strings"), { recursive: true })
for (const [locale, table] of Object.entries(tables))
  writeFileSync(join(dir, "strings", locale + ".json"), JSON.stringify(Object.fromEntries(table)))
