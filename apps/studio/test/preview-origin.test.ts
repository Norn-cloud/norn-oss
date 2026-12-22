import { test } from "bun:test"
import { ok, strictEqual, throws } from "node:assert/strict"
import { freePort, previewOrigin, usualPreview } from "../scripts/preview-origin.ts"
import { Arbitrary, between, checkProperty, constantFrom, Effect, oneOf } from "../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void, runs = 300) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.sync(() => holds(value)), { runs })), 60_000)

law("the preview opens only on this computer, at a whole port number from 1000 to 65535",
  Arbitrary.all({ port: oneOf(between(0, 70_000), constantFrom([0, 80, 999, 1000, 65_535, 65_536])), extra: constantFrom(["", "", "", "/x", "@example.org", " ", ".5"]) }), ({ port, extra }) => {
    const usual = process.env.EXACT_PREVIEW_PORT
    if (usual === undefined) strictEqual(previewOrigin(undefined), usualPreview)
    if (extra || port < 1000 || port > 65_535) throws(() => previewOrigin(port + extra), /EXACT_PREVIEW_PORT/)
    else strictEqual(new URL(previewOrigin(String(port))).host, "127.0.0.1:" + port)
    throws(() => previewOrigin(""), /EXACT_PREVIEW_PORT/)
  })

law("a taken port is never handed out", between(1, 3), width => {
  const port = freePort(), taken = Bun.serve({ hostname: "127.0.0.1", port, fetch: () => new Response() })
  try {
    throws(() => freePort(port, port + 1), /No free port/)
    let given: number | undefined
    try { given = freePort(port, port + 1 + width) } catch (error) { ok(String(error).includes("No free port")) }
    ok(given !== port)
  } finally { void taken.stop(true) }
}, 30)
