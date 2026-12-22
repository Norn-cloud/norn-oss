import { afterAll, expect, test } from "bun:test"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { checkExceptions, exceptionErrors, readExceptions } from "../scripts/check-ui-exceptions.ts"

const dir = mkdtempSync(join(tmpdir(), "ui-exceptions-"))
afterAll(() => rmSync(dir, { recursive: true, force: true }))

const git = (...args: string[]) => {
  const result = Bun.spawnSync(["git", "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", ...args], { cwd: dir })
  if (result.exitCode) throw Error(result.stderr.toString())
  return result.stdout.toString().trim()
}
const entry = (subject: string, expires: string, mode = "see") => ({ subject, mode, owner: "studio", reason: "Planned.", expires })
const put = (...exceptions: object[]) => writeFileSync(join(dir, "gaps.json"), JSON.stringify({ format: "x", exceptions }))
const manifest = (value: object) => writeFileSync(join(dir, "norn.json"), JSON.stringify(value))
const save = () => { git("add", "-A"); git("commit", "-qm", "step"); return git("rev-parse", "HEAD") }

test("the list may shrink and dates may move earlier, never the other way", () => {
  const prior = [entry("route:GET /a", "2027-01-15"), entry("route:GET /a", "2027-01-15", "do")]
  expect(exceptionErrors(prior.slice(1), prior)).toEqual([])
  expect(exceptionErrors([entry("route:GET /a", "2027-01-01")], prior)).toEqual([])
  expect(exceptionErrors([entry("route:GET /a", "2027-01-16")], prior)[0]).toContain("from 2027-01-15 to 2027-01-16")
  expect(exceptionErrors([entry("route:GET /b", "2027-01-01")], prior)[0]).toContain("route:GET /b (see)")
  expect(exceptionErrors([entry("route:GET /a", "2027-01-01", "author")], prior)).toHaveLength(1)
  expect(() => readExceptions('{"exceptions":[{"subject":"a","expires":"soon"}]}')).toThrow()
})

test("against real history an added, extended or returned entry fails", () => {
  git("init", "-q")
  manifest({})
  const before = save()
  manifest({ uiCoverage: { exceptions: "gaps.json" } })
  put(entry("a", "2027-01-15"), entry("b", "2027-01-15"))
  expect(checkExceptions(dir, before)).toMatchObject({ errors: [], left: [{ subject: "a" }, { subject: "b" }] })
  const first = save()
  put(entry("a", "2027-01-15"))
  expect(checkExceptions(dir, first)).toMatchObject({ errors: [], left: [{ subject: "a" }] })
  const second = save()
  put(entry("a", "2027-01-15"), entry("b", "2027-01-15"))
  expect(checkExceptions(dir, second).errors).toHaveLength(1)
  put(entry("a", "2027-02-15"))
  expect(checkExceptions(dir, second).errors).toHaveLength(1)
  manifest({})
  expect(checkExceptions(dir, second).errors).toHaveLength(1)
  expect(() => checkExceptions(dir, "missing")).toThrow("Unknown base")
})
