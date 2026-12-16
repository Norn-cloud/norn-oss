import { expect, test } from "bun:test"
import { createSnapshotFanout } from "../scripts/preview-cell.ts"

test("failed committed read-back invalidates every subscriber for order-book reconnect", async () => {
  const fanout = createSnapshotFanout((version:number) => new Uint8Array([version]))
  const subscribe = () => new ReadableStream<Uint8Array>({
    start(controller) { fanout.add(controller) },
  }).getReader()
  const a = subscribe(), b = subscribe()
  fanout.publish(1)
  for (const reader of [a,b]) expect((await reader.read()).value?.[0]).toBe(1)
  fanout.disconnect()
  for (const reader of [a,b]) await expect(reader.read()).rejects.toThrow("read-back unavailable")
  const fresh = subscribe()
  fanout.publish(2)
  expect((await fresh.read()).value?.[0]).toBe(2)
  await fresh.cancel()
})
