import { expect, test } from "bun:test"
import { freePort, previewOrigin, usualPreview } from "../scripts/preview-origin.ts"

test("the preview keeps its usual address unless a run names its own port", () => {
  expect(previewOrigin(undefined)).toBe(usualPreview)
  expect(previewOrigin("20431")).toBe("http://127.0.0.1:20431")
  for (const port of ["", "0", "80", "70000", "8765/x", "8765@example.org"]) expect(() => previewOrigin(port)).toThrow("EXACT_PREVIEW_PORT")
})

test("a taken port is passed over for a free one", () => {
  const free = freePort(), taken = Bun.serve({ hostname: "127.0.0.1", port: free, fetch: () => new Response() })
  try {
    expect(() => freePort(free, free + 1)).toThrow("No free port")
    expect(freePort()).not.toBe(free)
  } finally { taken.stop(true) }
})
