import { dirname, join, resolve } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  chmodSync,
  currentEnv,
  currentProcess,
  downloadWithCurl,
  ensureDir,
  existsSync,
  isExecutableFile,
  isRegularFile,
  readFileText,
  readdirSync,
  removePath,
  renameSync,
  repoRootFromScript,
  runCapture,
  runChecked,
  runInheritChecked,
  runMain,
  sha256File,
  symlinkSync,
  verifySha256,
  withTempDir,
  writeErrLine,
  writeFileText,
  writeLine,
} from "./ci/lib/runtime.ts"

const QUINT_VERSION = "0.35.0"
const QUINT_SHA256 = "97168714b661bda7383383f1104e1482d2fc5bda245ac8f49d292c17464c0b39"
const ELAN_VERSION = "4.2.3"
const ELAN_SHA256 = "df0b2b3a439961ffcbb3985214365ffe40f49bc871df04dff268c7d8e21ca8b2"
const LEAN_VERSION = "4.35.0"
const LEAN_SHA256 = "c8531faaa4a93d5a4dae0c742cbc1bd42a2993594d02f93a9d629ebf299fb2c8"

const VEIL_COMMIT = "57447722e7f25f06c75cff8735d10d41697afc14"
const VEIL_BASE_SHA256 = "6469e927d93b8c8b2031e03a6e9e7d730f9038a73ac63171b46c46a5c3381b1f"
const VEIL_BASE_PATCHED_SHA256 = "f77ea2ebd07718c82f0a0d72d490a2a9248c6b835a544bb6b70f24cd093c56b9"

function forceSymlink(target: string, linkPath: string): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    yield* removePath(linkPath)
    yield* Effect.sync(() => symlinkSync(target, linkPath))
  })
}

function downloadVerified(url: string, sha256: string, destination: string): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    if (isRegularFile(destination)) {
      const ok = yield* Effect.map(Effect.result(verifySha256(destination, sha256)), r => r._tag === "Success")
      if (ok) return
    }
    yield* removePath(destination)
    yield* ensureDir(dirname(destination))
    yield* downloadWithCurl(url, destination)
    const verified = yield* Effect.result(verifySha256(destination, sha256))
    if (verified._tag === "Failure") {
      yield* removePath(destination)
      return yield* Effect.fail(new ScriptError({ message: `checksum mismatch: ${url}`, exitCode: 1 }))
    }
  })
}

export function runBootstrapModelTools(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const repoRoot = repoRootFromScript(import.meta.dir, 1)
    const env = currentEnv()
    const toolRoot = resolve(env.NORN_VERIFICATION_TOOL_ROOT || join(repoRoot, "target/verification-tools"))
    const downloadRoot = join(toolRoot, "downloads")
    const binRoot = join(toolRoot, "bin")
    yield* ensureDir(downloadRoot)
    yield* ensureDir(binRoot)

    const installQuint = Effect.gen(function* () {
      const binary = join(toolRoot, `quint-${QUINT_VERSION}/quint`)
      yield* ensureDir(dirname(binary))
      yield* downloadVerified(
        `https://github.com/informalsystems/quint/releases/download/v${QUINT_VERSION}/quint-linux-amd64`,
        QUINT_SHA256,
        binary,
      )
      yield* Effect.sync(() => chmodSync(binary, 0o755))
      const link = join(binRoot, "quint")
      yield* forceSymlink(binary, link)
      const versionOut = (yield* runChecked([link, "--version"])).stdout.trim()
      if (versionOut !== QUINT_VERSION) {
        return yield* Effect.fail(new ScriptError({ message: `unexpected quint version: ${versionOut}`, exitCode: 1 }))
      }
      yield* writeLine(versionOut)
    })

    const installLean = Effect.gen(function* () {
      const elanArchive = join(downloadRoot, `elan-${ELAN_VERSION}-x86_64-unknown-linux-gnu.tar.gz`)
      yield* downloadVerified(
        `https://github.com/leanprover/elan/releases/download/v${ELAN_VERSION}/elan-x86_64-unknown-linux-gnu.tar.gz`,
        ELAN_SHA256,
        elanArchive,
      )
      const unpack = join(toolRoot, `elan-installer-${ELAN_VERSION}`)
      if (!isExecutableFile(join(unpack, "elan-init"))) {
        yield* ensureDir(unpack)
        yield* runInheritChecked(["tar", "-xzf", elanArchive, "-C", unpack])
      }
      const elanHome = join(toolRoot, "elan")
      const elanEnv = { ...env, ELAN_HOME: elanHome }
      if (!isExecutableFile(join(elanHome, "bin/elan"))) {
        yield* runInheritChecked([join(unpack, "elan-init"), "-y", "--no-modify-path", "--default-toolchain", "none"], {
          env: elanEnv,
        })
      }
      const name = `lean-${LEAN_VERSION}-linux`
      const archive = join(downloadRoot, `${name}.zip`)
      const root = join(elanHome, `toolchains/leanprover--lean4---v${LEAN_VERSION}`)
      if (!isExecutableFile(join(root, "bin/lean"))) {
        yield* downloadVerified(
          `https://github.com/leanprover/lean4/releases/download/v${LEAN_VERSION}/${name}.zip`,
          LEAN_SHA256,
          archive,
        )
        const partial = `${root}.partial`
        yield* removePath(partial)
        yield* ensureDir(partial)
        yield* runInheritChecked(["unzip", "-q", archive, "-d", partial])
        yield* ensureDir(dirname(root))
        yield* Effect.sync(() => renameSync(join(partial, name), root))
        yield* removePath(partial)
        yield* removePath(archive)
      }
      const listOut = (yield* runChecked([join(elanHome, "bin/elan"), "toolchain", "list"], { env: elanEnv })).stdout
      if (!listOut.includes(`leanprover/lean4:v${LEAN_VERSION}`)) {
        return yield* Effect.fail(new ScriptError({ message: `elan toolchain list missing v${LEAN_VERSION}`, exitCode: 1 }))
      }
      const leanVer = (yield* runChecked([join(root, "bin/lean"), "--version"], { env: elanEnv })).stdout
      if (!leanVer.includes(`version ${LEAN_VERSION},`)) {
        return yield* Effect.fail(new ScriptError({ message: `unexpected lean version: ${leanVer}`, exitCode: 1 }))
      }
      for (const proxy of ["elan", "lake", "lean"] as const) {
        yield* forceSymlink(join(elanHome, "bin", proxy), join(binRoot, proxy))
      }
    })

    const installVeil = Effect.gen(function* () {
      const elanHome = join(toolRoot, "elan")
      const quintHome = env.QUINT_HOME || join(toolRoot, "quint-home")
      const veilEnv = { ...env, ELAN_HOME: elanHome, QUINT_HOME: quintHome, PATH: `${binRoot}:${env.PATH ?? ""}` }
      const veilDir = join(quintHome, "veil")
      const findWorkspaces = () =>
        existsSync(veilDir)
          ? readdirSync(veilDir)
              .filter(name => name.startsWith("workspace-"))
              .sort()
              .map(name => join(veilDir, name))
          : []

      let workspaces = findWorkspaces()
      if (workspaces.length === 0 || !existsSync(join(workspaces[0]!, ".lake/packages/veil"))) {
        yield* withTempDir("norn-veil-setup.", probe =>
          Effect.gen(function* () {
            const specPath = join(probe, "setup.qnt")
            yield* writeFileText(
              specPath,
              "module setup {\n  var x: int\n  action init = x' = 0\n  action step = x' = x\n  def ok = x == 0\n}\n",
            )
            const res = yield* runCapture(["quint", "verify", "--backend", "veil", specPath, "--invariants", "ok"], {
              env: veilEnv,
            })
            if (res.exitCode !== 0) {
              const tail = (res.stdout + res.stderr).split(/\r?\n/).slice(-40).join("\n")
              yield* writeErrLine(tail)
              return yield* Effect.fail(new ScriptError({ message: "quint veil setup failed", exitCode: 1 }))
            }
          }),
        )
        workspaces = findWorkspaces()
      }
      if (workspaces.length !== 1 || !existsSync(join(workspaces[0]!, ".lake/packages/veil"))) {
        return yield* Effect.fail(
          new ScriptError({ message: `expected exactly one Quint Veil workspace under ${veilDir}`, exitCode: 1 }),
        )
      }
      const workspace = workspaces[0]!
      const veil = join(workspace, ".lake/packages/veil")
      const head = (yield* runChecked(["git", "-C", veil, "rev-parse", "HEAD"], { env: veilEnv })).stdout.trim()
      if (head !== VEIL_COMMIT) {
        return yield* Effect.fail(new ScriptError({ message: `Veil is not at ${VEIL_COMMIT}`, exitCode: 1 }))
      }
      const baseFile = join(veil, "Veil/Base.lean")
      let digest = yield* sha256File(baseFile)
      if (digest === VEIL_BASE_SHA256) {
        const patchText = yield* readFileText(join(repoRoot, "verification/toolchain/veil-max-rec-depth.patch"))
        yield* runChecked(["patch", "--quiet", "--forward", "-p1", "-d", veil], { env: veilEnv, stdin: patchText })
        digest = yield* sha256File(baseFile)
      }
      if (digest !== VEIL_BASE_PATCHED_SHA256) {
        return yield* Effect.fail(new ScriptError({ message: `unexpected Veil/Base.lean ${digest}`, exitCode: 1 }))
      }
      yield* runChecked(["lake", "build", "Quint"], { cwd: workspace, env: veilEnv })
      yield* writeLine(`Veil ${VEIL_COMMIT} with verification/toolchain/veil-max-rec-depth.patch`)
    })

    const mode = argv[0] ?? ""
    if (mode === "--quint") {
      yield* installQuint
      return 0
    }
    if (mode === "--lean") {
      yield* installLean
      return 0
    }
    if (mode === "--veil") {
      yield* installVeil
      return 0
    }
    if (mode === "--all") {
      yield* installQuint
      yield* installLean
      yield* installVeil
      return 0
    }
    return yield* Effect.fail(new ScriptError({ message: "usage: bootstrap-model-tools.ts --quint|--lean|--veil|--all", exitCode: 2 }))
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runBootstrapModelTools(currentProcess().argv.slice(2))))
}
