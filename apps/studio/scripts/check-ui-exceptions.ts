import { readFileSync } from "node:fs"
import { join, relative, resolve } from "node:path"
import { resolveBase } from "./check-ui-lint.ts"

type Entry = { subject: string; mode?: string; expires: string }

const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const day = (value: unknown): value is string => typeof value === "string" && /^\d{4}-\d{2}-\d{2}$/.test(value)
const nameOf = (entry: Entry) => entry.mode === undefined ? entry.subject : entry.subject + " (" + entry.mode + ")"

export function readExceptions(text: string): Entry[] {
  const value: unknown = JSON.parse(text)
  if (!record(value) || !Array.isArray(value.exceptions)) throw Error("The screen exceptions file has no list")
  return value.exceptions.map((entry: unknown) => {
    if (!record(entry) || typeof entry.subject !== "string" || !day(entry.expires) ||
        (entry.mode !== undefined && typeof entry.mode !== "string")) throw Error("A screen exception is incomplete")
    return { subject: entry.subject, expires: entry.expires, ...entry.mode === undefined ? {} : { mode: entry.mode } }
  })
}

export function exceptionErrors(current: readonly Entry[], prior: readonly Entry[]) {
  const allowed = new Map(prior.map(entry => [nameOf(entry), entry.expires]))
  return current.flatMap(entry => {
    const name = nameOf(entry), until = allowed.get(name)
    if (until === undefined) return [`${name}: this exception is not in the merge base. Build its screen instead; the list may only get shorter`]
    return entry.expires > until ? [`${name}: the expiry moved from ${until} to ${entry.expires}. It may only move earlier`] : []
  })
}

export function exceptionsPath(manifest: string) {
  const value: unknown = JSON.parse(manifest)
  const policy = record(value) ? value.uiCoverage : undefined
  return record(policy) && typeof policy.exceptions === "string" ? policy.exceptions : undefined
}

export function checkExceptions(root: string, requested?: string) {
  const git = (args: string[]) => {
    const result = Bun.spawnSync(["git", ...args], { cwd: root, stdout: "pipe", stderr: "pipe" })
    return result.exitCode === 0 ? result.stdout.toString() : undefined
  }
  const top = git(["rev-parse", "--show-toplevel"])
  if (top === undefined) throw Error("The screen exceptions check needs a git checkout")
  const base = resolveBase(root, requested), at = relative(top.trim(), resolve(root))
  const before = (path: string) => git(["show", `${base}:${join(at, path)}`])
  const manifest = before("norn.json"), earlier = manifest === undefined ? undefined : exceptionsPath(manifest)
  const path = exceptionsPath(readFileSync(join(root, "norn.json"), "utf8"))
  if (path === undefined) return { errors: earlier === undefined ? [] : ["norn.json no longer names uiCoverage, so no screen is checked"], left: [] }
  const current = readExceptions(readFileSync(join(root, path), "utf8"))
  if (earlier === undefined) return { errors: [], left: current }
  const prior = before(earlier)
  if (prior === undefined) throw Error(`The merge base names ${earlier} but does not hold it`)
  return { errors: exceptionErrors(current, readExceptions(prior)), left: current }
}

if (import.meta.main) {
  const args = process.argv.slice(2), at = args.indexOf("--base")
  const { errors, left } = checkExceptions(resolve(import.meta.dir, ".."), at < 0 ? undefined : args[at + 1])
  if (errors.length) {
    for (const error of errors) console.error(error)
    process.exit(1)
  }
  console.log(`screen exceptions: ${left.length} left`)
  const idle = left.filter(entry => entry.subject.startsWith("module:")).map(entry => entry.subject.slice("module:".length))
  if (idle.length) console.log(`engine modules no running host uses (${idle.length}): ${idle.join(", ")}`)
}
