import { test } from "bun:test"
import assert from "node:assert/strict"
import type { NornClient } from "../src/client/index.ts"
import { mountCapacityDecisionPanel } from "../src/client/decision-panel.ts"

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

function fixture() {
  const document: { activeElement: Element | null; createElement(tag: string): Element } = {
    activeElement: null,
    createElement: (_tag: string) => new Element(document),
  }
  const root = new Element(document)
  const callback: { current?: (result: never) => void } = {}
  let checks = 0
  let submissions = 0
  let acknowledgments = 0
  let recoveries = 0
  let unknownSubmission = false
  let runCheck: () => Promise<unknown> = async () => ready
  const forecast = {
    evidenceDigest: "a".repeat(64), through: 5, paths: [[1], [1], [1], [1], [1]],
    p10: [1], p50: [1], p90: [1], validation: { predictions: 2, absoluteError: 0, seasonalNaiveError: 0, insideP10P90: 2 },
    byStep: [{ predictions: 2, absoluteError: 0, seasonalNaiveError: 0, insideP10P90: 2 }],
    frontier: [{ index: 0, cost: 1, changes: 1, uncovered: 0, worstShortfall: 0, coveredPaths: 5 }],
    feasible: 1, blocker: null,
  }
  const certificate = {
    format: "norn.capacity/1", certificateId: "b".repeat(64), seriesId: "e".repeat(64), actor: "user", scope: "org/env", model: "seasonal-block-v1",
    snapshotVersion: "10", viewId: "demo.attendance", population: "demo.Person",
    fieldMarkings: {}, revealPurposes: {}, blocker: null, forecast,
  }
  const ready = {
    canRun: true, refusal: null, proof: {},
    recoverReceipt: async () => { recoveries++; return { ok: true, status: "accepted", output: {}, receiptHash: "receipt-recovered" } },
    submit: async () => {
      submissions++
      return unknownSubmission
        ? { ok: false, status: "refused", refusal: { code: "norn.submit.unknown", message: "unknown", category: "internal" } }
        : { ok: true, status: "accepted", output: {}, receiptHash: "receipt-1" }
    },
  }
  const client = {
    watchCapacity: (_view: unknown, _goal: unknown, receive: (result: never) => void) => {
      callback.current = receive
      receive({ ok: true, certificate } as never)
      return () => {}
    },
    checkCapacity: () => { checks++; return runCheck() },
  } as unknown as NornClient
  const goal = {
    count: "visitors", population: "demo.Person", period: "period", through: 5,
    horizon: 1, historyBlocks: 5, maxMae: 1, minCoverageBps: 8000,
    capacityPerUnit: 10, unitCost: 1, changeCost: 1, maxCost: 10,
    current: [0], committed: [null], alternatives: [[1]],
    target: { actionId: "demo.staff", ids: { shift: "shift-1" }, input: "units" },
  }
  const action = { actionId: "demo.staff", input: { units: { kind: "int", lo: 0, hi: 10 } } }
  const stop = mountCapacityDecisionPanel({
    root, client, onSubmit: () => { acknowledgments++ },
    view: { viewId: "demo.attendance", rowCounts: { visitors: "demo.Person" } } as never,
    goal: goal as never, action: action as never, input: "units" as never,
    makeCall: (schedule: ReadonlyArray<number>) => ({ ids: { shift: "shift-1" }, input: { units: schedule[0] } }) as never,
  })
  return { root, callback, certificate, acknowledgments: () => acknowledgments, checks: () => checks, submissions: () => submissions,
    recoveries: () => recoveries,
    setCheck: (check: () => Promise<unknown>) => { runCheck = check },
    setUnknownSubmission: (value: boolean) => { unknownSubmission = value }, stop }
}

function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>(done => { resolve = done })
  return { promise, resolve }
}

test("capacity panel requires selecting, preflight, then explicit submission", async () => {
  const panel = fixture()
  const buttons = () => panel.root.all().filter(node => node.type === "button")
  assert.match(panel.root.text(), /Forecast for demo.Person/)
  assert.equal(panel.checks(), 0)
  assert.equal(panel.submissions(), 0)
  assert.equal(panel.root.all().find(node => node.attributes.get("aria-live") === "polite")?.attributes.get("role"), "status")
  buttons().find(button => button.textContent?.startsWith("Select schedule"))?.click()
  assert.equal(panel.checks(), 0)
  buttons().find(button => button.textContent === "Check selected schedule")?.click()
  await Promise.resolve()
  await Promise.resolve()
  assert.equal(panel.checks(), 1)
  assert.equal(panel.submissions(), 0)
  buttons().find(button => button.textContent === "Confirm and submit first assignment")?.click()
  panel.callback.current?.({ ok: false, refusal: { code: "decision.refreshing" } } as never)
  assert.match(panel.root.text(), /Submitting first assignment/)
  await Promise.resolve()
  await Promise.resolve()
  assert.equal(panel.acknowledgments(), 1)
  assert.equal(panel.submissions(), 1)
  assert.match(panel.root.text(), /Submitted. Receipt receipt-1/)
  panel.callback.current?.({ ok: false, refusal: { code: "decision.stale" } } as never)
  assert.match(panel.root.text(), /Recommendation unavailable \(decision.stale\)/)
  panel.stop()
  assert.equal(panel.root.children.length, 0)
})

test("capacity panel ignores preflight results from a refreshed certificate", async () => {
  const panel = fixture()
  const buttons = () => panel.root.all().filter(node => node.type === "button")
  const first = deferred<unknown>()
  const second = deferred<unknown>()
  panel.setCheck(() => first.promise)
  buttons().find(button => button.textContent?.startsWith("Select schedule"))?.click()
  buttons().find(button => button.textContent === "Check selected schedule")?.click()

  const latest = { ok: true, certificate: { ...panel.certificate, certificateId: "c".repeat(64), snapshotVersion: "11" } }
  panel.callback.current?.(latest as never)
  panel.setCheck(() => second.promise)
  buttons().find(button => button.textContent?.startsWith("Select schedule"))?.click()
  buttons().find(button => button.textContent === "Check selected schedule")?.click()
  assert.equal(panel.checks(), 2)

  second.resolve({ canRun: true, refusal: null, proof: {}, submit: async () => ({}) })
  await Promise.resolve()
  await Promise.resolve()
  assert.match(panel.root.text(), /Action preflight passed/)

  first.resolve({ canRun: false, refusal: { code: "old.refusal" }, proof: {}, submit: async () => ({}) })
  await Promise.resolve()
  await Promise.resolve()
  assert.match(panel.root.text(), /Action preflight passed/)
  assert.doesNotMatch(panel.root.text(), /old.refusal/)
  panel.stop()
})

test("capacity panel keeps the original intent available for receipt recovery", async () => {
  const panel = fixture()
  const buttons = () => panel.root.all().filter(node => node.type === "button")
  panel.setUnknownSubmission(true)
  const select = buttons().find(button => button.textContent?.startsWith("Select schedule"))!
  select.click()
  assert.equal(panel.root.ownerDocument.activeElement?.textContent, "Check selected schedule")
  buttons().find(button => button.textContent === "Check selected schedule")?.click()
  await Promise.resolve()
  await Promise.resolve()
  buttons().find(button => button.textContent === "Confirm and submit first assignment")?.click()
  await Promise.resolve()
  await Promise.resolve()
  assert.match(panel.root.text(), /outcome is unknown/u)
  assert.equal(buttons().find(button => button.textContent?.startsWith("Select schedule"))?.disabled, true)
  panel.callback.current?.({ ok: false, refusal: { code: "decision.refreshing" } } as never)
  const recover = buttons().find(button => button.textContent === "Recover original submission receipt")
  assert.ok(recover)
  recover.click()
  await Promise.resolve()
  await Promise.resolve()
  assert.equal(panel.recoveries(), 1)
  assert.match(panel.root.text(), /Recovered submission receipt receipt-recovered/u)
  panel.stop()
})
