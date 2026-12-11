import { expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { ProfileChecker, compileFile, compileQuestions } from "../src/native-compiler.ts"
import { compilePack, checkPack } from "../src/pack.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { parseProject, readProject } from "../src/project.ts"
import { assertNoCiScaffoldFiles, normalizeScaffoldPath, projectDependencies, validateScaffoldFiles } from "../src/init.ts"
import { checker } from "./checker.ts"

async function run(args: string[]) {
  const child = Bun.spawn([process.execPath, join(TOOL_ROOT, "src/cli.ts"), "init", ...args], { stdout: "pipe", stderr: "pipe" })
  const [out, err, status] = await Promise.all([new Response(child.stdout).text(), new Response(child.stderr).text(), child.exited])
  return { out, err, status }
}
function scratch() { return mkdtempSync(join(tmpdir(), "norn-init-")) }

test("init_writes_exact_tree", async () => {
  const root = scratch()
  try {
    const dir = join(root, "shop")
    const result = await run([dir, "--no-install", "--json"])
    expect(result.status).toBe(0)
    expect(JSON.parse(result.out).manifest).toEqual({ format: "norn-project/1", name: "shop", sources: ["src"], scope: { orgId: "local", environmentId: "dev" }, dev: { port: 4174, actor: "local:developer" }, cell: ".norn/cell.sqlite" })
    const traits = JSON.parse(readFileSync(join(dir, ".agents/traits/index.json"), "utf8")).traits.map((trait: { readonly file: string }) => `.agents/traits/${trait.file}`)
    expect(readdirSync(dir, { recursive: true }).sort()).toEqual([".agents", ".agents/traits", ".agents/traits/index.json", ...traits, ".gitignore", "AGENTS.md", "norn.json", "package.json", "src", "src/product.ts", "tsconfig.json"].sort())
    expect(readFileSync(join(dir, ".gitignore"), "utf8")).toBe(".norn/\nnode_modules/\n")
    expect(readFileSync(join(dir, "src/product.ts"), "utf8")).toBe(readFileSync(join(TOOL_ROOT, "templates/starter/src/product.ts"), "utf8").replaceAll("__NAMESPACE__", "shop"))
    expect(readFileSync(join(dir, "AGENTS.md"), "utf8")).toBe(readFileSync(join(TOOL_ROOT, "templates/starter/AGENTS.md"), "utf8"))
    expect(() => assertNoCiScaffoldFiles({ "norn.json": "{}" })).not.toThrow()
    expect(() => assertNoCiScaffoldFiles({ ".github/workflows/ci.yml": "name: ci" })).toThrow("zero CI")
    expect(() => assertNoCiScaffoldFiles({ "src/../.github/workflows/ci.yml": "name: ci" })).toThrow("zero CI")
    expect(() => assertNoCiScaffoldFiles({ ".GITHUB\\workflows\\ci.yml": "name: ci" })).toThrow("zero CI")
    expect(() => assertNoCiScaffoldFiles({ "../outside.txt": "nope" })).toThrow("outside project root")
    expect(() => assertNoCiScaffoldFiles({ "/etc/passwd": "nope" })).toThrow("invalid path")
    expect(() => assertNoCiScaffoldFiles({ "": "nope" })).toThrow("invalid path")
    expect(() => assertNoCiScaffoldFiles({ ".": "nope" })).toThrow("outside project root")
    expect(() => assertNoCiScaffoldFiles({ "..": "nope" })).toThrow("outside project root")
    expect(() => validateScaffoldFiles({ "src/a.ts": "1", "./src/a.ts": "2" })).toThrow("duplicate")
    expect(normalizeScaffoldPath("./src/nested/../product.ts")).toBe("src/product.ts")
    expect(JSON.parse(readFileSync(join(dir, "tsconfig.json"), "utf8"))).toEqual({ extends: "@norn/cli/tsconfig.authoring.json", include: ["src/**/*.ts"] })
    expect(JSON.parse(readFileSync(join(dir, "package.json"), "utf8"))).toEqual({ name: "shop", private: true, type: "module", dependencies: projectDependencies() })
    expect(readProject(join(dir, "src")).root).toBe(dir)
  } finally { rmSync(root, { recursive: true }) }
})

test("init_refuses_nonempty_dir", async () => {
  const root = scratch()
  try {
    writeFileSync(join(root, "precious"), "keep")
    const result = await run([root, "--no-install"])
    expect(result.status).toBe(1)
    expect(JSON.parse(result.out).code).toBe("cli.project.exists")
    expect(readdirSync(root)).toEqual(["precious"])
    expect(readFileSync(join(root, "precious"), "utf8")).toBe("keep")
  } finally { rmSync(root, { recursive: true }) }
})

test("init_invalid_namespace", async () => {
  const root = scratch()
  try {
    const result = await run([join(root, "shop"), "--namespace", "Bad.Name", "--no-install"])
    expect(result.status).toBe(1)
    expect(JSON.parse(result.out).code).toBe("cli.project.invalid_name")
    expect(readdirSync(root)).toEqual([])
  } finally { rmSync(root, { recursive: true }) }
})

test("starter_admits", async () => {
  const root = scratch()
  try {
    const dir = join(root, "shop")
    expect((await run([dir, "--no-install"])).status).toBe(0)
    const pack = compilePack(join(dir, "src"), { scope: { orgId: "local", environmentId: "dev" }, root: dir })
    expect(pack.ok).toBe(true)
    if (!pack.ok) throw new Error(JSON.stringify(pack))
    if (!checker) throw new Error("NORN_CHECKER_WASM_PKG is required")
    expect(pack.artifacts).toHaveLength(2)
    const result = checkPack(checker, pack.artifacts, pack.baseArtifacts)
    expect(result.admitted).toBe(true)
    expect(result.diagnostics.diagnostics).toEqual([])
  } finally { rmSync(root, { recursive: true }) }
}, 60000)

test("init_empty_and_explicit_scope", async () => {
  const root = scratch()
  try {
    const dir = join(root, "My-Shop")
    expect((await run([dir, "--template", "empty", "--org", "example", "--env", "local", "--no-install"])).status).toBe(0)
    expect(readdirSync(join(dir, "src"))).toEqual([])
    const { manifest } = readProject(dir)
    expect(manifest.scope).toEqual({ orgId: "example", environmentId: "local" })
    expect(() => parseProject({ ...manifest, surprise: true })).toThrow()
    expect(() => parseProject({ ...manifest, scope: { ...manifest.scope, surprise: true } })).toThrow()
  } finally { rmSync(root, { recursive: true }) }
})

test("repository_install_uses_local_packages", async () => {
  const root = scratch()
  try {
    const dir = join(root, "shop")
    const result = await run([dir, "--json"])
    expect(result.status, result.err).toBe(0)
    expect(JSON.parse(result.out).created).toBe(dir)
    const pkg = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"))
    expect(pkg.dependencies["@norn/authoring"]).toBe(`file:${TOOL_ROOT}`)
    expect(pkg.dependencies["@norn/cli"]).toBe(`file:${TOOL_ROOT}`)
    expect(readFileSync(join(dir, "node_modules/@norn/cli/tsconfig.authoring.json"), "utf8")).toContain('"strict": true')
  } finally { rmSync(root, { recursive: true }) }
}, 60000)

test("starter_is_formatted: a new project passes norn fmt --check", async () => {
  const root = scratch()
  try {
    const dir = join(root, "shop")
    expect((await run([dir, "--no-install"])).status).toBe(0)
    const child = Bun.spawn([process.execPath, join(TOOL_ROOT, "src/cli.ts"), "fmt", "--check", "--json"], { cwd: dir, stdout: "pipe", stderr: "pipe" })
    const [out, status] = await Promise.all([new Response(child.stdout).text(), child.exited])
    expect({ status, out: JSON.parse(out) }).toEqual({ status: 0, out: { changed: [], check: true } })
  } finally { rmSync(root, { recursive: true }) }
}, 60000)

test("init_three_systems_lays_out_the_hosted_packs_and_their_exports", async () => {
  const root = scratch()
  try {
    const dir = join(root, "packs")
    const result = await run([dir, "--template", "three-systems", "--no-install", "--json"])
    expect(result.status).toBe(0)
    const output = JSON.parse(result.out)
    const profile = JSON.parse(readFileSync(join(TOOL_ROOT, "templates/three-systems/template.json"), "utf8"))
    expect(output.manifest.sources).toEqual(["src", "definitions/core", ...profile.packs.map((pack: string) => `definitions/packs/${pack}`)])
    expect(output.next).toBe(`cd ${dir} && bunx norn-ts dev --load data/erpnext.json --load data/shopify.json --load data/odoo.json`)
    expect(readdirSync(join(dir, "definitions/core")).sort()).toEqual(profile.core.map((id: string) => `${id}.json`).sort())
    for (const pack of profile.packs) {
      expect(readdirSync(join(dir, "definitions/packs", pack)).sort()).toEqual(readdirSync(join(TOOL_ROOT, "../../registry/packs", pack, "artifacts")).filter((name) => name.endsWith(".json")).sort())
    }
    for (const system of profile.data) {
      expect(readFileSync(join(dir, "data", `${system}.json`), "utf8")).toBe(readFileSync(join(TOOL_ROOT, "../../registry/packs", system, "synthetic.json"), "utf8"))
    }
    expect(readdirSync(join(dir, "src"))).toEqual([])
  } finally { rmSync(root, { recursive: true }) }
})

test("agent-handbook TypeScript recipes compile and pass Rust checker admission", () => {
  const handbook = resolve(TOOL_ROOT, "../../docs/authoring/agent-handbook.md")
  const scope = { orgId: "example", environmentId: "local" }
  const markdown = readFileSync(handbook, "utf8")
  const blocks: Array<{ readonly kind: "check" | "flow" | "question"; readonly code: string }> = []
  for (const match of markdown.matchAll(/^```ts (check|flow|question)\r?\n([\s\S]*?)^```$/gm)) {
    blocks.push({ kind: match[1] as "check" | "flow" | "question", code: match[2] ?? "" })
  }
  const checkBlocks = blocks.filter((b) => b.kind === "check")
  const flowBlocks = blocks.filter((b) => b.kind === "flow")
  const questionBlocks = blocks.filter((b) => b.kind === "question")
  expect(checkBlocks.length).toBeGreaterThanOrEqual(2)
  expect(flowBlocks.length).toBeGreaterThanOrEqual(1)
  expect(questionBlocks.length).toBeGreaterThanOrEqual(1)

  const dir = mkdtempSync(join(tmpdir(), "norn-handbook-"))
  try {
    const profileChecker = new ProfileChecker()
    for (const [index, block] of checkBlocks.entries()) {
      const subDir = join(dir, `check-${index}`)
      const file = join(subDir, "recipe.ts")
      mkdirSync(subDir, { recursive: true })
      writeFileSync(file, block.code)
      const profile = profileChecker.check([file])
      expect(profile.every((r) => r.diagnostics.length === 0), JSON.stringify(profile)).toBe(true)
      const pack = compilePack(subDir, { scope, root: subDir })
      expect(pack.ok, JSON.stringify(pack)).toBe(true)
      if (!pack.ok) throw new Error(JSON.stringify(pack))
      expect(pack.artifacts.length).toBeGreaterThan(0)
      if (checker) {
        const result = checkPack(checker, pack.artifacts, pack.baseArtifacts)
        expect(result.admitted, JSON.stringify(result.diagnostics)).toBe(true)
        expect(result.diagnostics.diagnostics).toEqual([])
      }
    }
    for (const [index, block] of flowBlocks.entries()) {
      const file = join(dir, `flow-${index}.source.ts`)
      writeFileSync(file, block.code)
      const compiled = compileFile(file, { scope, sourcePath: `handbook/flow-${index}.source.ts` })
      expect(compiled.ok, JSON.stringify(compiled)).toBe(true)
      if (!compiled.ok) throw new Error(JSON.stringify(compiled))
      expect(compiled.artifacts.length).toBe(2)
      if (checker) {
        const result = checkPack(checker, compiled.artifacts, [])
        expect(result.admitted, JSON.stringify(result.diagnostics)).toBe(true)
        expect(result.diagnostics.diagnostics).toEqual([])
      }
    }
    for (const [index, block] of questionBlocks.entries()) {
      const file = join(dir, `question-${index}.ts`)
      writeFileSync(file, block.code)
      const compiled = compileQuestions(file)
      expect(compiled.ok, JSON.stringify(compiled)).toBe(true)
      if (!compiled.ok) throw new Error(JSON.stringify(compiled))
      expect(compiled.questions.length).toBeGreaterThan(0)
    }
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}, 60_000)
