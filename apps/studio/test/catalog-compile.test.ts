import { expect, test } from "bun:test"
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"

const studio = join(import.meta.dir, "..")
const checkout = process.env.EXACT_CHECKOUT

function run(cmd: string[], cwd: string) {
  const p = Bun.spawnSync(cmd, { cwd, stdout: "pipe", stderr: "pipe" })
  if (p.exitCode !== 0) throw Error(cmd.join(" ") + " failed\n" + p.stderr.toString() + p.stdout.toString())
  return p.stdout.toString()
}

test.skipIf(!checkout)("the chart and grid compile with every chart kind and a 100k-row grid", () => {
  const root = mkdtempSync(join(tmpdir(), "norn-catalog-"))
  try {
    const app = join(root, "catalog")
    run(["bun", join(checkout!, "scripts/exact.mjs"), "new", app, "--name", "Catalog"], root)
    for (const file of ["app.forma", "controls.contract", "chart.contract", "chart.ts", "grid.contract", "grid.ts"])
      copyFileSync(join(studio, "exact", file), join(app, file))
    for (const file of ["app.contract", "app.ts"]) copyFileSync(join(import.meta.dir, "fixtures/catalog", file), join(app, file))
    mkdirSync(join(app, "assets"))
    run(["bun", join(studio, "scripts/stage-icons.ts"), join(app, "assets")], studio)
    const keys = ["chart.contract", "grid.contract"].flatMap(f =>
      [...readFileSync(join(app, f), "utf8").matchAll(/\bt\("([^"]+)"[,)]/g)].map(m => m[1]!))
    mkdirSync(join(app, "strings"))
    for (const locale of ["en", "ar"]) writeFileSync(join(app, "strings", locale + ".json"), JSON.stringify(Object.fromEntries(keys.map(k => [k, k]))))
    const diagnostics = JSON.parse(run(["bun", "exact.mjs", "contract", "build", "app.contract", "--json"], app)) as { id: string; message: string }[]
    expect(diagnostics.map(d => d.id + ": " + d.message)).toEqual([])
  } finally {
    rmSync(root, { recursive: true, force: true })
  }
}, 300_000)
