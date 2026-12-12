import { expect, test } from "bun:test"
import { cpSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { availableParallelism, tmpdir } from "node:os"
import { basename, join, relative, resolve } from "node:path"
import { formatSource } from "../src/fmt.ts"
import { resolveNornBin } from "../src/native-compiler.ts"
import { TOOL_ROOT } from "../src/profile.ts"

const corpora = ["corpus/accept", "fixtures"]
function sources(root: string): string[] {
  return readdirSync(root, { recursive: true, encoding: "utf8" }).filter(path => path.endsWith(".ts")).map(path => join(root, path)).sort()
}

// Native formatting depends only on basename and text. Always run the second pass.
const formattedSources = new Map<string, string>()
function firstPass(root: string, file: string, text: string): string {
  const key = JSON.stringify([relative(root, file), text])
  const result = formattedSources.get(key) ?? formatSource(file, text)
  formattedSources.set(key, result)
  return result
}

test("fmt_idempotent", () => {
  const batch = mkdtempSync(join(tmpdir(), "norn-fmt-check-"))
  try {
    for (const dir of corpora) for (const file of sources(join(TOOL_ROOT, dir))) {
      const once = firstPass(TOOL_ROOT, file, readFileSync(file, "utf8"))
      // The directory formatter ignores declarations. Preserve every basename in a separate directory.
      if (/\.d\.ts$/i.test(file)) expect(formatSource(file, once), file).toBe(once)
      else writeFileSync(join(mkdtempSync(join(batch, "case-")), basename(file)), once)
    }
    const check = Bun.spawnSync([resolveNornBin(), "fmt", "--check", batch])
    expect(check.exitCode, check.stderr.toString() || check.stdout.toString()).toBe(0)
  } finally { rmSync(batch, { recursive: true, force: true }) }
}, 240000)

test("fmt_preserves_semantics", async () => {
  // Compile every changed module against its original and formatted imports.
  const before = mkdtempSync(join(tmpdir(), "norn-fmt-before-"))
  const after = mkdtempSync(join(tmpdir(), "norn-fmt-after-"))
  try {
    for (const root of [before, after]) {
      for (const part of ["fixtures", "corpus", "profile", "src"]) cpSync(join(TOOL_ROOT, part), join(root, part), { recursive: true })
    }
    const changed: string[] = []
    let unchanged = 0
    for (const dir of corpora) for (const file of sources(join(before, dir))) {
      const source = readFileSync(file, "utf8")
      const formatted = firstPass(before, file, source)
      if (formatted === source) {
        unchanged++
        continue
      }
      const relativePath = relative(before, file)
      changed.push(relativePath)
      writeFileSync(join(after, relativePath), formatted)
    }
    // Persistent worker pool with a fresh compilePack program per module.
    const workerProgram = `
      import { toJson } from ${JSON.stringify(join(TOOL_ROOT, "src/canonical.ts"))}
      import { compilePack } from ${JSON.stringify(join(TOOL_ROOT, "src/pack.ts"))}
      const jobs = JSON.parse(await Bun.stdin.text()) as Array<{ index: number; relativePath: string; root: string; file: string }>
      const out = jobs.map(({ index, relativePath, root, file }) => {
        try {
          const compiled = compilePack(root, { scope: { orgId: "org_demo", environmentId: "dev" }, modules: [file], root })
          const artifacts = compiled.ok ? compiled.artifacts.map(value => JSON.stringify(toJson(value))).sort() : []
          return { index, ok: compiled.ok, artifacts }
        } catch (error) {
          throw new Error(\`\${relativePath}: \${error instanceof Error ? error.stack ?? error.message : String(error)}\`)
        }
      })
      process.stdout.write(JSON.stringify(out))`
    const jobs = changed.flatMap((relativePath, index) => [
      { index: 2 * index, relativePath, root: before, file: join(before, relativePath) },
      { index: 2 * index + 1, relativePath, root: after, file: join(after, relativePath) },
    ])
    const results: Array<{ ok: boolean; artifacts: string[] }> = new Array(jobs.length)
    if (jobs.length > 0) {
      const workerCount = Math.min(jobs.length, Math.max(1, Math.min(4, availableParallelism())))
      const buckets: Array<typeof jobs> = Array.from({ length: workerCount }, () => [])
      jobs.forEach((job, index) => { buckets[index % workerCount]!.push(job) })
      const bunBin = Bun.which("bun") ?? "bun"
      await Promise.all(buckets.map(async (bucket) => {
        const child = Bun.spawn([bunBin, "-e", workerProgram], {
          stdin: new Blob([JSON.stringify(bucket)]), stdout: "pipe", stderr: "pipe",
        })
        const [text, errText, status] = await Promise.all([
          new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited,
        ])
        if (status !== 0) throw new Error(`fmt worker exited ${status}: ${errText}`)
        const batch = JSON.parse(text) as Array<{ index: number; ok: boolean; artifacts: string[] }>
        for (const item of batch) results[item.index] = { ok: item.ok, artifacts: item.artifacts }
      }))
    }
    let compiled = 0
    changed.forEach((path, index) => {
      const [was, now] = [results[2 * index]!, results[2 * index + 1]!]
      if (!was.ok) return // Rejection fixtures have no canonical artifact set.
      expect(now.ok, path).toBe(true)
      expect(now.artifacts, path).toEqual(was.artifacts)
      compiled++
    })
    expect(compiled + unchanged).toBeGreaterThan(20)
  } finally {
    rmSync(before, { recursive: true })
    rmSync(after, { recursive: true })
  }
}, 600000)

test("fmt_check_exit_1", async () => {
  const root = mkdtempSync(join(tmpdir(), "norn-fmt-check-"))
  const file = join(root, "product.ts")
  const original = 'export const x={a:1,b:2};\n'
  const run = async (args: string[]) => {
    const process = Bun.spawn([Bun.which("bun") ?? "bun", resolve(TOOL_ROOT, "src/cli.ts"), "fmt", ...args], { cwd: root, stdout: "pipe", stderr: "pipe" })
    const [out, err, status] = await Promise.all([new Response(process.stdout).text(), new Response(process.stderr).text(), process.exited])
    return { out, err, status }
  }
  try {
    writeFileSync(file, original)
    writeFileSync(join(root, "norn.json"), JSON.stringify({ format: "norn-project/1", name: "shop", sources: ["product.ts"], scope: { orgId: "local", environmentId: "dev" }, dev: { port: 4174, actor: "local:developer" }, cell: ".norn/cell.sqlite" }))
    expect((await run(["--check", "--json"])).status).toBe(1)
    expect(readFileSync(file, "utf8")).toBe(original)
    expect((await run(["--json"])).status).toBe(0)
    expect((await run([file, "--check"])).status).toBe(0)
  } finally { rmSync(root, { recursive: true }) }
})

test("fmt_keeps_unused_definition_imports", () => {
  const source = 'import data from "./definition.json"\nimport { Norn } from "@norn/authoring"\nexport const x = 1\n'
  const result = formatSource(resolve(TOOL_ROOT, "unused.ts"), source)
  expect(result).toContain('"./definition.json"')
  expect(result).toContain('"@norn/authoring"')
})
