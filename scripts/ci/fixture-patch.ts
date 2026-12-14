import { dirname, join, resolve } from "node:path"
import {
  Effect, ScriptError, decodeJson, ensureDir, mkdtempSync, readFileBytes, realpathSync,
  requireEnv, runCaptureBytes, runCheckedBytes, runMain, sha256Bytes, statSync, writeFileBytes,
  writeLine,
} from "./lib/runtime.ts"

const artifact = /^(?:(?:registry\/core|(?:registry|fixtures)\/packs\/[\w.-]+)\/artifacts\/[\w.-]+|fixtures\/stress\/purchase(?:-mutant)?|fixtures\/demo\/explorer\/three-systems\.definitions|crates\/norn-cell\/tests\/fixtures\/(?:mapping-bundle-main-definitions|rea-inventory))\.json$/
const schema = /^crates\/norn-ir\/schema\/[\w.-]+\.schema\.json$/
const fail = (message: string) => Effect.fail(new ScriptError({ message, exitCode: 1 }))

const patch = Effect.gen(function* () {
  const sha = yield* requireEnv("GITHUB_SHA")
  const allowed = (yield* requireEnv("NORN_CI_TASK")) === "native-1" ? schema : artifact
  const root = mkdtempSync(join(yield* requireEnv("RUNNER_TEMP"), "fixture-patch-"))
  for (const side of ["a", "b"]) yield* ensureDir(join(root, side))
  const tree = yield* runCheckedBytes(["git", "ls-tree", "-r", "-z", sha, "--", "registry", "fixtures", "crates/norn-cell/tests/fixtures", "crates/norn-ir/schema"])
  const decoder = new TextDecoder("utf-8", { fatal: true })
  for (const row of decoder.decode(tree.stdout).split("\0")) {
    const [, blob, path] = /^100644 blob ([a-f0-9]{40})\t(.+)$/.exec(row) ?? []
    if (!path || !blob || !allowed.test(path)) continue
    const stat = statSync(path)
    if (realpathSync(path) !== resolve(path) || !stat.isFile() || (stat.mode & 0o111) !== 0) {
      return yield* fail(`Unsafe fixture ${path}`)
    }
    const data = yield* readFileBytes(path)
    const hash = new Bun.CryptoHasher("sha1")
    hash.update(`blob ${data.length}\0`)
    hash.update(data)
    if (hash.digest("hex") === blob) continue
    yield* Effect.try({
      try: () => decodeJson(decoder.decode(data)),
      catch: () => new ScriptError({ message: `Invalid JSON in ${path}`, exitCode: 1 }),
    })
    const old = yield* runCheckedBytes(["git", "cat-file", "blob", blob])
    for (const [side, bytes] of [["a", old.stdout], ["b", data]] as const) {
      const target = join(root, side, path)
      yield* ensureDir(dirname(target))
      yield* writeFileBytes(target, bytes)
    }
  }
  const diff = yield* runCaptureBytes(["git", "diff", "--no-index", "--no-prefix", "--no-renames", "--no-ext-diff", "--no-textconv", "--no-color", "a", "b"], { cwd: root })
  if (diff.exitCode === 0) return 0
  if (diff.exitCode !== 1 || !diff.stdout.length) return yield* fail("Cannot generate fixture patch")
  const file = join(root, "fixtures.patch")
  yield* writeFileBytes(file, diff.stdout)
  yield* writeLine(`patch=${file}\ndigest=${sha256Bytes(diff.stdout)}`)
  return 0
})

if (import.meta.main) await Effect.runPromise(runMain(patch))
