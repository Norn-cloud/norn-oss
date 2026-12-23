import { test } from "bun:test"
import assert from "node:assert/strict"
import { readFileSync, readdirSync } from "node:fs"
import { ownedProcess } from "../src/owned-process.ts"
import { Arbitrary, Effect, between, checkProperty, constantFrom } from "./property.ts"

const running = (text: string) => readdirSync("/proc").filter(name => /^\d+$/.test(name) && (() => {
  try { return readFileSync("/proc/" + name + "/cmdline", "utf8").includes(text) } catch { return false }
})())

let started = 0

test.skipIf(process.platform !== "linux")("a supervisor stopped at any moment after its start leaves no server", () => Effect.runPromise(checkProperty(
  "a supervisor stopped at any moment after its start leaves no server",
  Arbitrary.all({ micros: between(0, 5000), signal: constantFrom(["SIGTERM", "SIGKILL"] as const) }),
  ({ micros, signal }) => Effect.promise(async () => {
    const mark = "600." + process.pid + String(started++).padStart(6, "0")
    const child = ownedProcess(["sleep", mark]), from = performance.now()
    while (performance.now() - from < micros / 1000) continue
    child.kill(signal)
    const deadline = performance.now() + 5000
    while (running(mark).length > 0 && performance.now() < deadline) await Bun.sleep(5)
    const left = running(mark)
    for (const pid of left) process.kill(Number(pid), "SIGKILL")
    child.stdin.end()
    assert.deepEqual(left, [])
    await child.exited
  }), { runs: 100 },
)), 60000)
