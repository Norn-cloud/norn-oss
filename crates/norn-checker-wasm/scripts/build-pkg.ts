import { join } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentEnv,
  currentProcess,
  downloadWithCurl,
  ensureDir,
  isExecutableFile,
  readFileBytes,
  readFileText,
  removePath,
  renameSync,
  repoRootFromScript,
  runCapture,
  runChecked,
  runInheritChecked,
  runMain,
  sha256File,
  unameSm,
  verifySha256,
  which,
  withTempDir,
  writeFileText,
  writeStdout,
} from "../../../scripts/ci/lib/runtime.ts"

const BINARYEN_URL =
  "https://github.com/WebAssembly/binaryen/releases/download/version_132/binaryen-version_132-x86_64-linux.tar.gz"
const BINARYEN_SHA256 = "195ddc94f9bc89f45abdabb0b9eea86023d727ba90eac8b35b80f2544fc30572"
const WASM_OPT_VERSION_RE = /^wasm-opt version 132(?:\D|$)/

function runWasmOpt(args: readonly string[], env: Record<string, string>): Effect.Effect<void, AppError> {
  return Effect.gen(function* () {
    if (unameSm() === "Linux x86_64") {
      const cargoHome = env.CARGO_HOME || join(env.HOME ?? "", ".cargo")
      const cacheDir = join(cargoHome, "bin")
      const cached = join(cacheDir, "wasm-opt-132")
      let ready = false
      if (isExecutableFile(cached)) {
        const probe = yield* runCapture([cached, "--version"], { env })
        ready = probe.exitCode === 0 && WASM_OPT_VERSION_RE.test(probe.stdout.trim())
      }
      if (!ready) {
        yield* ensureDir(cacheDir)
        yield* withTempDir(".wasm-opt-132.", stage =>
          Effect.gen(function* () {
            const archive = join(stage, "binaryen-version_132-x86_64-linux.tar.gz")
            yield* downloadWithCurl(BINARYEN_URL, archive, { env })
            yield* verifySha256(archive, BINARYEN_SHA256)
            yield* runInheritChecked(["tar", "-xzf", archive, "-C", stage, "binaryen-version_132/bin/wasm-opt"], { env })
            const extracted = join(stage, "binaryen-version_132/bin/wasm-opt")
            const ver = (yield* runChecked([extracted, "--version"], { env })).stdout.trim()
            if (!WASM_OPT_VERSION_RE.test(ver)) {
              return yield* Effect.fail(new ScriptError({ message: `unexpected wasm-opt version: ${ver}`, exitCode: 1 }))
            }
            yield* Effect.sync(() => renameSync(extracted, cached))
          }),
          cacheDir,
        )
      }
      yield* runInheritChecked([cached, ...args], { env })
    } else {
      yield* runInheritChecked(["npx", "--yes", "-p", "binaryen@132.0.0", "wasm-opt", ...args], { env })
    }
  })
}

export function runBuildPkg(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const root = repoRootFromScript(import.meta.dir, 3)
    const env = currentEnv()
    const targetDir = env.CARGO_TARGET_DIR || join(root, "target")
    const wasmTarget = env.NORN_WASM_TARGET || "checker"

    let crate = "norn-checker-wasm"
    let lib = "norn_checker_wasm"
    let profile = "wasm-release"
    let opt = "z"
    let name = "norn_checker_wasm"
    let pkgName = "@norn/checker-wasm"
    let features: string[] = []
    let description = "Norn checker ABI (norn-checker-abi/2): JSON-in/JSON-out, byte-identical to the native checker"
    let stampName = "pkg-clean"
    let out = argv[0] || join(targetDir, "norn-checker-wasm/pkg")

    if (wasmTarget === "cell") {
      crate = "norn-cell-wasm"
      lib = "norn_cell_wasm"
      profile = "wasm-cell"
      opt = "z"
      name = "norn_cell_wasm"
      pkgName = "@norn/cell-wasm"
      features = []
      description = "Norn browser local cell: the v2 preflight over a pinned snapshot; it never issues a receipt"
      stampName = "cell-clean"
      out = argv[0] || join(targetDir, "norn-cell-wasm/pkg")
    } else if (wasmTarget === "cell-conformance") {
      crate = "norn-cell-wasm"
      lib = "norn_cell_wasm"
      profile = "wasm-cell"
      opt = "z"
      name = "norn_cell_wasm"
      pkgName = "@norn/cell-wasm-conformance"
      features = ["--features", "conformance"]
      description = "Test-only build of the Norn browser local cell with the conformance export for the native/WASM parity run"
      stampName = "cell-conformance-clean"
      out = argv[0] || join(targetDir, "norn-cell-wasm/conformance")
    }

    const wasmManifest = join(root, "crates", crate, "Cargo.toml")
    const manifestText = yield* readFileText(wasmManifest)
    const versionMatch = /^version = "(.*)"$/m.exec(manifestText)
    const version = versionMatch?.[1] ?? ""
    const pinMatch = /^wasm-bindgen = "=([^"]*)"$/m.exec(manifestText)
    const wasmBindgenPin = pinMatch?.[1] ?? ""

    if (!wasmBindgenPin) {
      return yield* Effect.fail(new ScriptError({ message: `error: no exact wasm-bindgen pin found in ${wasmManifest}`, exitCode: 1 }))
    }
    if (!which("wasm-bindgen", env)) {
      return yield* Effect.fail(
        new ScriptError({ message: `error: wasm-bindgen CLI ${wasmBindgenPin} is required but was not found on PATH`, exitCode: 1 }),
      )
    }
    const cliVersion = (yield* runChecked(["wasm-bindgen", "--version"], { env })).stdout.trim()
    const expectedCliVersion = `wasm-bindgen ${wasmBindgenPin}`
    if (cliVersion !== expectedCliVersion) {
      return yield* Effect.fail(
        new ScriptError({ message: `error: ${cliVersion} does not match the Cargo.toml pin (${expectedCliVersion})`, exitCode: 1 }),
      )
    }

    yield* runInheritChecked(
      [
        "cargo", "rustc", "--locked", "-p", crate, "--lib", ...features,
        "--target", "wasm32-unknown-unknown", "--profile", profile,
        "--crate-type", "cdylib", "--manifest-path", join(root, "Cargo.toml"),
      ],
      { env },
    )

    const wasm = join(targetDir, "wasm32-unknown-unknown", profile, `${lib}.wasm`)
    yield* removePath(join(targetDir, "norn-checker-wasm", `.${stampName}`))
    yield* ensureDir(out)
    yield* runInheritChecked(
      ["wasm-bindgen", wasm, "--target", "web", "--out-dir", out, "--out-name", name, "--remove-producers-section"],
      { env },
    )

    const pkgJson = {
      name: pkgName,
      version,
      description,
      type: "module",
      main: `${name}.js`,
      module: `${name}.js`,
      types: `${name}.d.ts`,
      files: [`${name}.js`, `${name}.d.ts`, `${name}_bg.wasm`, `${name}_bg.wasm.d.ts`, "SIZE.txt"],
      sideEffects: false,
      private: true,
    }
    yield* writeFileText(join(out, "package.json"), `${JSON.stringify(pkgJson, null, 2)}\n`)

    const bg = join(out, `${name}_bg.wasm`)
    const bindgenData = yield* readFileBytes(bg)
    const bindgenBytes = bindgenData.length
    const bindgenGzipBytes = Bun.gzipSync(new Uint8Array(bindgenData), { level: 9 }).length

    let wasmOpt = "none"
    let rawBytes = bindgenBytes
    let gzipBytes = bindgenGzipBytes

    if ((env.NORN_WASM_OPT ?? "1") !== "0") {
      yield* runWasmOpt(
        [
          "-Oz",
          "--converge",
          "--strip-debug",
          "--enable-bulk-memory",
          "--enable-nontrapping-float-to-int",
          "--enable-sign-ext",
          "--enable-mutable-globals",
          "--enable-reference-types",
          "--enable-multivalue",
          bg,
          "-o",
          `${bg}.opt`,
        ],
        env,
      )
      yield* Effect.sync(() => renameSync(`${bg}.opt`, bg))
      wasmOpt = "binaryen 132.0.0 wasm-opt -Oz --converge --strip-debug"
      const optData = yield* readFileBytes(bg)
      rawBytes = optData.length
      gzipBytes = Bun.gzipSync(new Uint8Array(optData), { level: 9 }).length
    }

    const jsData = yield* readFileBytes(join(out, `${name}.js`))
    const jsBytes = jsData.length
    const rawSha256 = yield* sha256File(wasm)
    const bgSha256 = yield* sha256File(bg)
    const jsSha256 = yield* sha256File(join(out, `${name}.js`))

    let lto = env.CARGO_PROFILE_WASM_RELEASE_LTO || "true"
    let units = env.CARGO_PROFILE_WASM_RELEASE_CODEGEN_UNITS || "1"
    if (profile === "wasm-cell") {
      lto = env.CARGO_PROFILE_WASM_CELL_LTO || lto
      units = env.CARGO_PROFILE_WASM_CELL_CODEGEN_UNITS || units
    }

    const report = [
      `${pkgName} ${version} size report (profile ${profile}: opt-level=${opt}, lto=${lto}, codegen-units=${units}; wasm-opt: ${wasmOpt})`,
      `${name}_bg.wasm: ${rawBytes} bytes (gzip -9: ${gzipBytes} bytes)`,
      `before wasm-opt:           ${bindgenBytes} bytes (gzip -9: ${bindgenGzipBytes} bytes)`,
      `${name}.js:      ${jsBytes} bytes`,
      `raw WASM SHA-256:           ${rawSha256}`,
      `generated WASM SHA-256:     ${bgSha256}`,
      `generated JS SHA-256:       ${jsSha256}`,
      "",
    ].join("\n")

    yield* writeFileText(join(out, "SIZE.txt"), report)
    yield* writeStdout(`${report}package: ${out}\n`)
    return 0
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runBuildPkg(currentProcess().argv.slice(2))))
}
