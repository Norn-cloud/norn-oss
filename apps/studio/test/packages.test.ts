import { afterAll, test } from "bun:test"
import { deepStrictEqual, ok, rejects, strictEqual } from "node:assert/strict"
import { appendFileSync, chmodSync, cpSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join, relative } from "node:path"
import { checkFiles, fileHash } from "../scripts/operations-files.ts"
import { builtScripts, inlineScripts, scriptSources } from "../scripts/script-policy.ts"
import { Arbitrary, between, checkProperty, constantFrom, Effect, literals } from "../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void | Promise<void>, runs = 200) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.promise(async () => holds(value)), { runs })), 60_000)

const home = mkdtempSync(join(tmpdir(), "work-package-"))
afterAll(() => rmSync(home, { recursive: true, force: true }))
const sound = join(home, "sound")
const contents: Record<string, string> = { "norn.json": JSON.stringify({ format: "norn-project/1", name: "work", foundation: true, strictAnchoring: true, sources: ["packs/app-cash-count/src"], scope: { orgId: "org", environmentId: "dev" } }), "bin/norn": "native", "work.js": "export {}", "web/index.html": "<p>", "web/routes.json": "{}", "definitions/studio-ui/norn.json": "{}" }
const hashes: Record<string, string> = {}
for (const [file, content] of Object.entries(contents)) {
  mkdirSync(dirname(join(sound, file)), { recursive: true })
  writeFileSync(join(sound, file), content)
  hashes[file] = await fileHash(join(sound, file))
}
chmodSync(join(sound, "bin/norn"), 0o755)
const pack = "packs/app-cash-count"
cpSync(join(import.meta.dir, "..", pack), join(sound, pack), { recursive: true })
for (const entry of readdirSync(join(sound, pack), { recursive: true, withFileTypes: true })) if (entry.isFile()) {
  const file = relative(sound, join(entry.parentPath, entry.name))
  hashes[file] = await fileHash(join(sound, file))
}
writeFileSync(join(sound, "release.json"), JSON.stringify({ version: 1, platform: process.platform, arch: process.arch, interface: "a".repeat(64), pages: [], hashes }))

const damages: Record<string, (root: string, file: string) => void> = {
  changed: (root, file) => appendFileSync(join(root, file), " "),
  missing: (root, file) => rmSync(join(root, file)),
  linked: (root, file) => { rmSync(join(root, file)); symlinkSync(join(sound, file), join(root, file)) },
  runnable: (root, file) => chmodSync(join(root, file), file === "bin/norn" ? 0o644 : 0o755),
  added: (root, file) => writeFileSync(join(root, dirname(file), "extra.js"), ""),
  script: (root, file) => writeFileSync(join(root, dirname(file), "run.sh"), "#!/bin/sh"),
  unlisted: (root, file) => {
    const release = JSON.parse(readFileSync(join(root, "release.json"), "utf8"))
    delete release.hashes[file]
    writeFileSync(join(root, "release.json"), JSON.stringify(release))
  },
}
const damage = Arbitrary.all({ how: constantFrom(["none", ...Object.keys(damages)]), file: constantFrom(Object.keys(hashes)) })
let made = 0

law("a Work package starts only when every file is exactly the one it was built with", damage, async ({ how, file }) => {
  const root = join(home, "copy-" + made++)
  cpSync(sound, root, { recursive: true })
  damages[how]?.(root, file)
  if (how === "none") strictEqual((await checkFiles(root)).files, Object.keys(hashes).length)
  else await rejects(checkFiles(root))
  rmSync(root, { recursive: true, force: true })
})

const scripts = Arbitrary.array(Arbitrary.all({ outside: literals([true, false]), body: between(1, 999) }), { minLength: 0, maxLength: 5 })

law("a page runs only the inline scripts it was built with, and a damaged list allows none", Arbitrary.all({ scripts, damage: literals(["", "", "'unsafe-inline'", "*", "https://other.test"]) }), ({ scripts, damage }) => {
  const html = scripts.map(({ outside, body }) => outside ? `<script src="/${body}.js"></script>` : `<script type="module">run(${body})</script>`).join("<p>")
  const digests = scripts.filter(item => !item.outside).map(item => "sha256-" + new Bun.CryptoHasher("sha256").update(`run(${item.body})`).digest("base64"))
  deepStrictEqual(inlineScripts(html), digests)
  const dist = mkdtempSync(join(home, "dist-"))
  writeFileSync(join(dist, "script-policy.json"), JSON.stringify([...digests, ...(damage ? [damage] : [])]))
  deepStrictEqual(builtScripts(dist), damage ? [] : digests)
  const policy = scriptSources(builtScripts(dist))
  strictEqual(policy, ["'self'", "'wasm-unsafe-eval'", ...(damage ? [] : digests).map(item => `'${item}'`)].join(" "))
  ok(!policy.includes("unsafe-inline"))
})
