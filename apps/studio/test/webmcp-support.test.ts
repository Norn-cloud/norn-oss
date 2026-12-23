import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { describe, expect, test } from "bun:test"
import { configureWebMCP } from "../scripts/webmcp-support.ts"

describe("WebMCP polyfill bootstrap", () => {
  test("installs a local polyfill once and preserves the generated manifest", () => {
    const root = mkdtempSync(join(tmpdir(), "norn-webmcp-"))
    try {
      const appDir = join(root, "app")
      mkdirSync(appDir)
      const tools = { norn_pages: { title: "List pages", doors: ["web"] } }
      writeFileSync(join(appDir, "app.json"), JSON.stringify({
        name: "Norn Studio",
        intents: { tools: { old: {} } },
        host: { web: { head: [{ meta: { name: "norn", content: "studio" } }] } },
      }))

      configureWebMCP(appDir, tools)
      configureWebMCP(appDir, tools)
      const manifest = JSON.parse(readFileSync(join(appDir, "app.json"), "utf8"))
      expect(manifest.intents.tools).toEqual(tools)
      expect(manifest.host.web.head).toHaveLength(4)
      expect(manifest.host.web.head[0].script).toEqual({ src: "./assets/webmcp-polyfill.js" })
      expect(manifest.host.web.head[1].link).toEqual({ rel: "stylesheet", href: "./assets/type.css" })
      expect(readFileSync(join(appDir, "assets/type.css"), "utf8")).toContain("text-rendering:geometricPrecision")
      expect(readFileSync(join(appDir, "assets/webmcp-polyfill.js"))).toEqual(
        readFileSync(join(import.meta.dir, "../node_modules/@w3c/webmcp-polyfill/dist/polyfill.js")))
    } finally {
      rmSync(root, { recursive: true, force: true })
    }
  })
})
