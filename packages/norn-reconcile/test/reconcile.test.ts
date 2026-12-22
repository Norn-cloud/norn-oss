import { test } from "bun:test"
import { deepStrictEqual, ok, rejects, strictEqual } from "node:assert/strict"
import { Effect, Exit, Layer, Redacted } from "effect"
import {
  applyPlan,
  computeRetryDelayMs,
  createReconcilerActor,
  defineProvider,
  makeFaultInjectingStateStore,
  makeInMemoryStateStore,
  makePassphraseEncryption,
  makePlan,
  prop,
  ProviderRegistryLayer,
  resourceOutput,
  rowEncryptionContext,
  withStateEncryption,
  type EncryptedEnvelope,
  type StackSpec,
} from "../src/index.ts"
import { Arbitrary, between, checkProperty, Effect as Check, literals } from "../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void | Promise<void>, runs = 100) =>
  test(name, () => Check.runPromise(checkProperty(name, inputs, value => Check.promise(async () => holds(value)), { runs })), 120_000)

const scope = { stack: "shop", stage: "prod" }
const names = ["a", "b", "c", "d"]
const flag = literals([true, false])

type Made = { fqn: string; size: number; zone: number; upstream: string }
function cloud(deleteFirst: boolean) {
  const made = new Map<string, Made>()
  let calls = 0
  const provider = defineProvider<Record<string, unknown>, Record<string, unknown>>({
    type: "box", version: 1, stables: ["id"],
    diff: ({ olds, news }) => Effect.succeed(olds.zone !== news.zone ? { action: "replace" as const, deleteFirst } : undefined),
    read: ({ output }) => Effect.sync(() => output && made.has(String(output.id)) ? output : undefined),
    reconcile: ({ fqn, news, instanceId }) => Effect.sync(() => {
      calls++
      const id = fqn + ":" + instanceId
      made.set(id, { fqn, size: Number(news.size), zone: Number(news.zone), upstream: String(news.upstream ?? "") })
      return { id, ...news }
    }),
    delete: ({ output }) => Effect.sync(() => { calls++; made.delete(String(output.id)) }),
  })
  return { made, provider, calls: () => calls }
}

const box = Arbitrary.all({ present: literals([true, true, false]), size: between(0, 2), zone: between(0, 1), linked: flag })
const wanted = Arbitrary.array(box, { minLength: 4, maxLength: 4 })
type Wanted = { present: boolean; size: number; zone: number; linked: boolean }[]
const linkOf = (boxes: Wanted, at: number) => boxes[at]!.linked && at > 0 && boxes[at - 1]!.present ? names[at - 1]! : ""
const specOf = (boxes: Wanted, removalPolicy: "destroy" | "protect" = "destroy"): StackSpec => ({ ...scope, resources: boxes.flatMap((item, at) => item.present ? [{ logicalId: names[at]!, type: "box", removalPolicy,
  props: { size: item.size, zone: item.zone, ...(linkOf(boxes, at) ? { upstream: prop(resourceOutput(linkOf(boxes, at)), "id") } : {}) } }] : []) })

const crash = Arbitrary.all({ at: between(1, 14), phase: literals(["before-write", "after-write"]) })

law("after any changes and any crash, running again leaves exactly what was asked for and then has nothing to do",
  Arbitrary.all({ steps: Arbitrary.array(Arbitrary.all({ boxes: wanted, crash }), { minLength: 1, maxLength: 3 }), deleteFirst: flag }), async ({ steps, deleteFirst }) => {
    const { made, provider, calls } = cloud(deleteFirst), memory = await Effect.runPromise(makeInMemoryStateStore)
    for (const { boxes, crash } of steps) {
      const spec = specOf(boxes), fault = await Effect.runPromise(makeFaultInjectingStateStore(memory.store, { occurrence: crash.at, phase: crash.phase }))
      const run = () => Effect.runPromiseExit(makePlan(spec).pipe(Effect.flatMap(plan => applyPlan(plan, { retry: false })), Effect.provide(Layer.merge(fault.layer, ProviderRegistryLayer([provider])))) as Effect.Effect<unknown, unknown>)
      const first = await run()
      strictEqual(Exit.isFailure(first), await Effect.runPromise(fault.didTrip))
      const second = await run()
      ok(Exit.isSuccess(second), String(second))
      const ids = new Map([...made].map(([id, item]) => [item.fqn, id]))
      deepStrictEqual([...made.values()].sort((left, right) => left.fqn.localeCompare(right.fqn)), boxes.flatMap((item, at) => item.present ? [{ fqn: names[at]!, size: item.size, zone: item.zone, upstream: ids.get(linkOf(boxes, at)) ?? "" }] : []))
      const before = calls()
      ok(Exit.isSuccess(await run()))
      strictEqual(calls(), before)
    }
  }, 300)

law("a protected resource is never deleted or replaced", Arbitrary.all({ before: wanted, after: wanted }), async ({ before, after }) => {
  const { made, provider } = cloud(false), memory = await Effect.runPromise(makeInMemoryStateStore)
  const run = (boxes: Wanted) => Effect.runPromiseExit(makePlan(specOf(boxes, "protect")).pipe(Effect.flatMap(plan => applyPlan(plan, { retry: false })), Effect.provide(Layer.merge(memory.layer, ProviderRegistryLayer([provider])))) as Effect.Effect<unknown, unknown>)
  ok(Exit.isSuccess(await run(before)))
  const kept = [...made.keys()], result = await run(after)
  for (const id of kept) ok(made.has(id))
  const losing = before.some((item, at) => item.present && (!after[at]!.present || after[at]!.zone !== item.zone))
  strictEqual(Exit.isFailure(result), losing)
})

const secretCase = Arbitrary.all({ secret: Arbitrary.map(between(0, 1e9), n => "secret-" + String(n).padStart(10, "0")), stack: literals(["shop", "bank"]), stage: literals(["prod", "dev"]), fqn: literals(["a", "b"]),
  readStack: literals(["shop", "bank"]), readStage: literals(["prod", "dev"]), readFqn: literals(["a", "b"]), damage: literals(["", "", "ct", "iv", "salt", "keyId", "iterations"]), at: between(0, 15) })

law("a stored secret is unreadable at rest and opens only in its own row, unchanged and with its own passphrase", secretCase, async made => {
  const lock = await Effect.runPromise(makePassphraseEncryption("right", { keyId: "k1", iterations: 1000 })), other = await Effect.runPromise(makePassphraseEncryption("wrong", { keyId: "k1", iterations: 1000 }))
  const memory = await Effect.runPromise(makeInMemoryStateStore), store = withStateEncryption(memory.store, lock), own = { stack: made.stack, stage: made.stage }
  await Effect.runPromise(store.set({ ...own, fqn: made.fqn, value: { kind: "resource", status: "created", fqn: made.fqn, logicalId: made.fqn, resourceType: "box", instanceId: "i", providerVersion: 1, downstream: [], bindings: [],
    props: { secret: Redacted.make(made.secret) }, attr: { id: "1", secret: Redacted.make(made.secret) } } }))
  const raw = (await Effect.runPromise(memory.snapshot(own))).get(made.fqn)!
  ok(!JSON.stringify(raw).includes(made.secret))
  const sealed = (raw as unknown as { props: { secret: EncryptedEnvelope } }).props.secret
  const spoil = (text: string) => { const bytes = Buffer.from(text, "base64"); bytes[made.at % bytes.length]! ^= 1; return bytes.toString("base64") }
  const changed = made.damage === "" ? sealed : { ...sealed, [made.damage]: made.damage === "keyId" ? "k2" : made.damage === "iterations" ? 1001 : spoil(String(sealed[made.damage as "ct"])) }
  const context = rowEncryptionContext({ stack: made.readStack, stage: made.readStage, fqn: made.readFqn })
  const sound = made.damage === "" && made.stack === made.readStack && made.stage === made.readStage && made.fqn === made.readFqn
  const opened = Effect.runPromise(lock.decrypt(changed, context))
  if (sound) strictEqual(await opened, made.secret)
  else await rejects(opened)
  await rejects(Effect.runPromise(other.decrypt(sealed, rowEncryptionContext({ ...own, fqn: made.fqn }))))
})

law("only the newest holder may apply, one at a time", Arbitrary.array(Arbitrary.all({ epoch: between(0, 3), token: literals(["x", "y"]) }), { minLength: 1, maxLength: 6 }), async claims => {
  const memory = await Effect.runPromise(makeInMemoryStateStore), actor = await Effect.runPromise(createReconcilerActor("shop"))
  let busy = 0, most = 0
  const slow = defineProvider<Record<string, unknown>, Record<string, unknown>>({ type: "box", version: 1, delete: () => Effect.void, reconcile: ({ news }) => Effect.gen(function* () {
    most = Math.max(most, ++busy)
    yield* Effect.yieldNow
    busy--
    return { id: String(news.size) }
  }) })
  const apply = ({ epoch, token }: { epoch: number; token: string }, size: number) => Effect.runPromiseExit(actor.apply({ ...scope, resources: [{ logicalId: "a", type: "box", props: { size } }] }, { fencing: { epoch, token }, apply: { retry: false } })
    .pipe(Effect.provide(Layer.merge(memory.layer, ProviderRegistryLayer([slow])))) as Effect.Effect<unknown, unknown>)
  let held: { epoch: number; token: string } | undefined
  for (const [at, claim] of claims.entries()) {
    const allowed = !held || claim.epoch > held.epoch || (claim.epoch === held.epoch && claim.token === held.token)
    strictEqual(Exit.isSuccess(await apply(claim, at)), allowed, JSON.stringify({ held, claim }))
    if (allowed) held = claim
  }
  await Promise.all([1, 2, 3].map(size => apply({ epoch: 9, token: "x" }, size + 100)))
  strictEqual(most, 1)
})

law("a retry waits at least what the service asked for and never longer than the limits", Arbitrary.all({ attempt: between(0, 40), throttled: flag, asked: between(0, 200_000), hinted: flag, jitter: between(-50, 150) }), ({ attempt, throttled, asked, hinted, jitter }) => {
  const wait = computeRetryDelayMs(attempt, { retryable: true, throttled, retryAfterMs: hinted ? asked : undefined }, jitter / 100)
  ok(wait >= (throttled ? 500 : 250) && wait <= (hinted ? 60_050 : 5050))
  if (hinted) ok(wait >= Math.min(asked, 60_000))
})
