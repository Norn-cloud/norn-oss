import { test } from "bun:test"
import assert from "node:assert/strict"
import type { NornClient } from "../src/client/index.ts"
import { mountCapacityDecisionPanel } from "../src/client/decision-panel.ts"
import { Arbitrary, Effect, between, checkProperty } from "./property.ts"

class Element {
  readonly children: Element[] = []
  readonly attributes = new Map<string, string>()
  readonly listeners = new Map<string, () => void>()
  readonly ownerDocument: { activeElement: Element | null; createElement(tag: string): Element }
  textContent: string | null = null
  type = ""
  disabled = false
  id = ""
  constructor(document: { activeElement: Element | null; createElement(tag: string): Element }) { this.ownerDocument = document }
  setAttribute(name: string, value: string) { this.attributes.set(name, value) }
  getAttribute(name: string) { return this.attributes.get(name) ?? null }
  contains(node: Element) { return this.all().includes(node) }
  focus() { this.ownerDocument.activeElement = this }
  append(...nodes: Element[]) { this.children.push(...nodes) }
  replaceChildren(...nodes: Element[]) { this.children.splice(0, this.children.length, ...nodes) }
  addEventListener(name: string, listener: () => void) { this.listeners.set(name, listener) }
  click() { if (this.disabled) return; this.focus(); this.listeners.get("click")?.() }
  all(): Element[] { return [this, ...this.children.flatMap(child => child.all())] }
  querySelector(selector: string) {
    const key = selector.match(/^\[data-capacity-control="(.+)"\]$/u)?.[1]
    return this.all().find(node => node.getAttribute("data-capacity-control") === key) ?? null
  }
  text(): string { return [this.textContent ?? "", ...this.children.map(child => child.text())].join(" ") }
}

const validation = { predictions: 2, absoluteError: 0, seasonalNaiveError: 0, insideP10P90: 2 }
const plan = (index: number) => ({ index, cost: 1, changes: 1, uncovered: 0, worstShortfall: 0, coveredPaths: 5 })
const issue = (version: number) => ({
  format: "norn.capacity/1", certificateId: String(version).padStart(64, "0"), seriesId: "e".repeat(64), actor: "user", scope: "org/env", model: "seasonal-block-v1",
  snapshotVersion: String(version), viewId: "demo.attendance", population: "demo.Person", fieldMarkings: {}, revealPurposes: {}, blocker: null,
  forecast: { evidenceDigest: "a".repeat(64), through: 5, paths: [[1], [1], [1], [1], [1]], p10: [1], p50: [1], p90: [1], validation, byStep: [validation], frontier: [plan(0), plan(1)], feasible: 2, blocker: null },
})
const alternatives = [[1], [2]]
const callOf = (schedule: ReadonlyArray<number> | undefined) => ({ ids: { shift: "shift-1" }, input: { units: schedule?.[0] } })
const goal = {
  count: "visitors", population: "demo.Person", period: "period", through: 5, horizon: 1, historyBlocks: 5, maxMae: 1, minCoverageBps: 8000,
  capacityPerUnit: 10, unitCost: 1, changeCost: 1, maxCost: 10, current: [0], committed: [null], alternatives, target: { actionId: "demo.staff", ids: { shift: "shift-1" }, input: "units" },
}

interface Sent { readonly name: string; readonly settle: PromiseWithResolvers<unknown> }

const ANSWERS = {
  check: ["check passes", "check passes", "old check passes", "check", "check refuses", "check breaks", "old check breaks"],
  submit: ["submit works", "submit is unknown", "submit breaks", "submit refuses"],
  recovery: ["recovery works", "recovery is open", "recovery breaks", "recover"],
} as const
const ACTS = ["select 0", "select 1", "check", "confirm", "recover", ...ANSWERS.check, ...ANSWERS.submit, ...ANSWERS.recovery, "refresh", "stale"] as const
const turn = Arbitrary.all({ wander: between(0, 5), pick: between(0, 119) })

test("a person confirms exactly what was checked, once, and an unknown outcome is never lost", () => Effect.runPromise(checkProperty(
  "any order of clicks, answers and refreshes",
  Arbitrary.all({ turns: Arbitrary.array(turn, { minLength: 4, maxLength: 40 }), stay: between(3, 60) }),
  ({ turns, stay }) => Effect.promise(async () => {
    const document: { activeElement: Element | null; createElement(tag: string): Element } = { activeElement: null, createElement: () => new Element(document) }
    const root = new Element(document)
    let version = 10
    let fresh = true
    let mounted = true
    let clicked = ""
    let selected: number | null = null
    let unknown: string | null = null
    let results = 0
    let heard = 0
    let receipts = 0
    const checks: Array<{ readonly name: string; readonly index: number; readonly version: number; answer: "open" | "passed" | "refused" | "broken"; readonly settle: PromiseWithResolvers<unknown> }> = []
    let submission: Sent | null = null
    let recovery: PromiseWithResolvers<unknown> | null = null
    let receive: (result: unknown) => void = () => {}
    const client = {
      watchCapacity: (_view: unknown, _goal: unknown, next: (result: unknown) => void) => {
        receive = next
        next({ ok: true, certificate: issue(version) })
        return () => { mounted = false }
      },
      checkCapacity: (_view: unknown, _goal: unknown, certificate: { snapshotVersion: string }, index: number, _action: unknown, call: unknown) => {
        assert.equal(clicked, "check")
        assert.equal(index, selected)
        assert.equal(certificate.snapshotVersion, String(version))
        assert.deepEqual(call, callOf(alternatives[index]))
        const settle = Promise.withResolvers<unknown>()
        checks.push({ name: `check-${checks.length}`, index, version, answer: "open", settle })
        return settle.promise
      },
    } as unknown as NornClient
    const stop = mountCapacityDecisionPanel({
      root, client, onSubmit: () => { heard++ }, view: { viewId: "demo.attendance", rowCounts: { visitors: "demo.Person" } } as never, goal: goal as never,
      action: { actionId: "demo.staff", input: { units: { kind: "int", lo: 0, hi: 10 } } } as never, input: "units" as never, makeCall: (schedule: ReadonlyArray<number>) => callOf(schedule) as never,
    })
    const control = (key: string) => root.querySelector(`[data-capacity-control="${key}"]`)
    const latest = () => checks.at(-1)
    const live = () => fresh && selected !== null && latest()?.index === selected && latest()?.version === version ? latest() : undefined
    const passes = (check: (typeof checks)[number]) => {
      check.answer = "passed"
      check.settle.resolve({
        canRun: true, refusal: null, proof: check.name,
        submit: (call: unknown, proof: unknown) => {
          assert.equal(clicked, "confirm")
          assert.equal(live()?.name, check.name)
          assert.equal(proof, check.name)
          assert.deepEqual(call, callOf(alternatives[check.index]))
          assert.equal(submission, null)
          assert.equal(unknown, null)
          submission = { name: check.name, settle: Promise.withResolvers<unknown>() }
          return submission.settle.promise
        },
        recoverReceipt: () => {
          assert.equal(clicked, "recover")
          assert.equal(unknown, check.name)
          assert.equal(recovery, null)
          recovery = Promise.withResolvers<unknown>()
          return recovery.promise
        },
      })
    }
    const likely = () => {
      if (recovery) return ANSWERS.recovery
      if (submission) return ANSWERS.submit
      if (unknown !== null) return ["recover"] as const
      if (live()?.answer === "passed") return ["confirm"] as const
      if (live()?.answer === "open") return ANSWERS.check
      return selected === null ? ["select 0", "select 1"] as const : ["check"] as const
    }
    for (const [at, { wander, pick }] of turns.entries()) {
      const choices: ReadonlyArray<(typeof ACTS)[number]> = wander === 0 ? ACTS : likely()
      const step = at === stay ? "leave" : choices[pick % choices.length] ?? "leave"
      const focused = document.activeElement !== null && root.contains(document.activeElement)
      const wasMounted = mounted
      const open = checks.filter(check => check.answer === "open")
      const sent = submission as Sent | null
      let expected = ""
      let unchanged: string | null = null
      clicked = step
      if (step.startsWith("select")) {
        const button = control(`schedule-${step.at(-1)}`)
        if (button && !button.disabled) selected = Number(step.at(-1))
        button?.click()
        if (button && !button.disabled) checks.push({ name: "reselected", index: -1, version, answer: "broken", settle: Promise.withResolvers<unknown>() })
      } else if (step === "check") control(`check-${selected}`)?.click()
      else if (step === "confirm") control(`submit-${selected}`)?.click()
      else if (step === "recover") control("recover")?.click()
      else if (step === "check passes" || step === "old check passes") {
        const check = step === "check passes" ? open.at(-1) : open[0]
        if (check) passes(check)
      } else if (step === "check refuses") {
        const check = open.at(-1)
        if (check) { check.answer = "refused"; check.settle.resolve({ canRun: false, refusal: { code: `refused.${check.name}` }, proof: {} }) }
      } else if (step === "check breaks") {
        const check = open.at(-1)
        if (check) { check.answer = "broken"; check.settle.reject(new Error("lost")) }
      } else if (step === "old check breaks" && open[0] && open[0] !== live()) {
        unchanged = root.text()
        open[0].answer = "broken"
        open[0].settle.reject(new Error("lost"))
      } else if (step.startsWith("submit") && sent) {
        submission = null
        if (live()?.name === sent.name) selected = null
        if (step === "submit works") { expected = `receipt-${++receipts}`; sent.settle.resolve({ ok: true, status: "accepted", output: {}, receiptHash: expected }) }
        else if (step === "submit breaks") sent.settle.reject(new Error("lost"))
        else { expected = step === "submit refuses" ? "demo.closed" : ""; sent.settle.resolve({ ok: false, status: "refused", refusal: { code: expected || "norn.submit.unknown", message: "no", category: "internal" } }) }
        if (step === "submit is unknown" || step === "submit breaks") unknown = sent.name
        if (mounted && step !== "submit breaks") results++
      } else if (step.startsWith("recovery") && recovery) {
        const settle: PromiseWithResolvers<unknown> = recovery
        recovery = null
        if (step === "recovery works") { unknown = null; expected = `receipt-${++receipts}`; settle.resolve({ ok: true, status: "accepted", output: {}, receiptHash: expected }) }
        else if (step === "recovery breaks") settle.reject(new Error("lost"))
        else settle.resolve({ ok: false, status: "refused", refusal: { code: "norn.receipt.pending", message: "no", category: "internal" } })
        if (mounted && step !== "recovery breaks") results++
      } else if (step === "refresh" || step === "stale") {
        fresh = step === "refresh"
        selected = null
        if (mounted) receive(fresh ? { ok: true, certificate: issue(++version) } : { ok: false, refusal: { code: "decision.stale" } })
      } else if (step === "leave") stop()
      clicked = ""
      for (let turn = 0; turn < 6; turn++) await Promise.resolve()
      assert.equal(heard, results)
      if (!mounted) {
        assert.equal(root.children.length, 0)
        continue
      }
      const shown = root.text()
      if (unchanged !== null) assert.equal(shown, unchanged)
      const status = root.all().filter(node => node.getAttribute("role") === "status" && node.getAttribute("aria-live") === "polite")
      assert.equal(status.length, 1)
      assert.equal(status[0]?.textContent?.includes(fresh ? `snapshot ${version}` : "decision.stale"), true)
      assert(shown.includes(expected))
      if (focused && wasMounted) assert(document.activeElement && root.contains(document.activeElement))
      const recover = control("recover")
      assert.equal(recover !== null, unknown !== null)
      if (recover) assert.equal(recover.disabled, recovery !== null)
      const ready = live()?.answer === "passed"
      const confirm = control(`submit-${selected}`)
      assert.equal(confirm !== null, ready)
      assert.equal(confirm?.disabled ?? false, ready && submission !== null)
      assert.equal(root.all().some(node => node.getAttribute("data-capacity-control")?.startsWith("submit-")), ready)
      assert.deepEqual([...shown.matchAll(/refused\.(check-\d+)/g)].map(match => match[1]), live()?.answer === "refused" ? [live()?.name] : [])
      for (const index of alternatives.keys()) {
        const button = control(`schedule-${index}`)
        assert.equal(button !== null, fresh)
        if (button) assert.deepEqual([button.disabled, button.getAttribute("aria-pressed")], [submission !== null || unknown !== null, String(selected === index)])
      }
    }
  }), { runs: 2000 },
)), 60_000)
