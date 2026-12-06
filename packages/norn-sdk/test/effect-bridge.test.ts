import { expect, test } from "bun:test"
import * as Effect from "effect/Effect"
import { createEffectNornClient as withAdapter, createNornClient, type EffectAdapter, type EffectCallSuccess, type EffectLike, type NornEffectError } from "@norn/sdk"
import { createEffectNornClient, NornPendingError, NornRefusalError } from "@norn/sdk/effect"
import served from "./fixtures/action-call.json"

type TestEffect<A, E> = EffectLike<A, E> & { run(): Promise<A> }

const adapter: EffectAdapter = {
  tryPromise<A, E>(options: { try: (signal: AbortSignal) => Promise<A>; catch: (error: unknown) => E }): TestEffect<A, E> {
    return { run: () => options.try(new AbortController().signal).catch((error) => { throw options.catch(error) }) }
  },
  succeed<A>(value: A): TestEffect<A, never> {
    return { run: () => Promise.resolve(value) }
  },
  fail<E>(error: E): TestEffect<never, E> {
    return { run: () => Promise.reject(error) }
  },
  flatMap<A, E, B, F>(self: EffectLike<A, E>, next: (value: A) => EffectLike<B, F>): TestEffect<B, E | F> {
    return { run: () => (self as TestEffect<A, E>).run().then((value) => (next(value) as TestEffect<B, F>).run()) }
  },
}

test("legacy adapters and native Effect preserve receipt, pending and refused results", async () => {
  let response: typeof served.committed | typeof served.pending | typeof served.conflict = served.committed
  let status = 200
  const raw = createNornClient({ scope: { orgId: "org", environmentId: "dev" }, fetch: async () => Response.json(response, { status }) })
  const effect = createEffectNornClient(raw)
  const args = ["tracking.scan.record", { scan_id: "s-1" }, { idempotencyKey: "key" }] as const
  const legacy = withAdapter(raw, adapter).call(...args) as TestEffect<EffectCallSuccess, NornEffectError>
  expect(await legacy.run()).toMatchObject({ kind: "receipt" })
  expect(await Effect.runPromise(effect.callReceipt(...args))).toMatchObject({ objectId: served.committed.objectId })
  response = served.pending
  status = 202
  expect(await Effect.runPromise(effect.call(...args))).toMatchObject({ kind: "pending" })
  expect(await Effect.runPromise(Effect.flip(effect.callReceipt(...args)))).toBeInstanceOf(NornPendingError)
  response = served.conflict
  status = served.status.conflict
  const refused = await Effect.runPromise(Effect.flip(effect.call(...args)))
  expect(refused).toBeInstanceOf(NornRefusalError)
  expect(refused).toMatchObject({ _tag: "NornRefusal", refusal: { code: served.conflict.code } })
})
