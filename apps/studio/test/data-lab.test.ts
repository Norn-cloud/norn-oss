import { expect, test } from "bun:test"
import { quarantineState, type Quarantined } from "../src/data-lab.tsx"
import { CellRefusal, NotServed } from "../src/lib/live-transport.ts"

const cached: { readonly document: Quarantined } = { document: { objectType: "x.Item", items: [{ id: "item/7", openFindings: 2 }], approximate: false, scanLimit: 10000 } }

test("a refusal after a cached answer shows 'not checked', never the cached ids or counts", () => {
  const refused = new CellRefusal(403, "authz.denied", "the read is not authorized")
  const state = quarantineState({ isPending: false, isError: true, error: refused, data: cached })
  expect(state.kind).toBe("not-read")
  expect(JSON.stringify(state)).not.toContain("item/7")
})

test("an unserved route is 'not served', a success is read, and nothing counts while pending", () => {
  expect(quarantineState({ isPending: false, isError: true, error: new NotServed("x"), data: undefined }).kind).toBe("not-served")
  expect(quarantineState({ isPending: false, isError: false, error: null, data: cached })).toEqual({ kind: "read", document: cached.document })
  expect(quarantineState({ isPending: true, isError: false, error: null, data: cached }).kind).toBe("pending")
  expect(quarantineState(undefined).kind).toBe("pending")
})
