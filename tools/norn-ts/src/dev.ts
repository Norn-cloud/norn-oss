import { currentProcess } from "./runtime-process.ts"
import { Effect, Result } from "effect"
import { runtimeEnvironment } from "./environment.ts"
import { createHash, randomBytes } from "node:crypto"
import { accessSync, chmodSync, constants, existsSync, mkdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from "./file-system.ts"
import { createRequire } from "node:module"
import { dirname, join } from "node:path"
import { warnAuthoringVersion } from "./authoring-version.ts"
import { buildInfo, type BuildInfo } from "./build-info.ts"
import { TOOL_ROOT } from "./profile.ts"
import { ProjectError, readProject } from "./project.ts"
import {
  RUNTIME_MANIFEST_FORMAT,
  activeRuntimeDir,
  defaultCacheRoot,
  releasePlatformFor,
  type ActiveRuntimeRoot,
} from "./runtime-cache.ts"
import { fetchBounded, isFetchableUrl } from "./setup.ts"

/** What finding the host depends on; a test replaces parts of it. */
export interface HostLookup {
  readonly env: Readonly<Record<string, string | undefined>>
  /** `<platform>-<arch>`, as Node names them: `linux-x64`, `darwin-arm64`. */
  readonly platform: string
  readonly build: BuildInfo | undefined
  readonly cacheDir: string
  /** The directory of an installed platform package, if there is one. */
  readonly packageDir: (name: string) => string | undefined
  readonly download: (url: string, limit: number) => Promise<Uint8Array>
}

function installedPackage(name: string): string | undefined {
  return Result.getOrUndefined(Result.try(() => dirname(createRequire(join(TOOL_ROOT, "package.json")).resolve(`${name}/package.json`))))
}

const DOWNLOAD_TIMEOUT_MS = 600_000

export function download(url: string, limit: number, timeoutMs: number = DOWNLOAD_TIMEOUT_MS): Promise<Uint8Array> {
  return fetchBounded(url, limit, timeoutMs)
}

export function hostLookup(env: Readonly<Record<string, string | undefined>> = runtimeEnvironment()): HostLookup {
  return {
    env,
    platform: `${currentProcess().platform}-${currentProcess().arch}`,
    build: buildInfo(),
    cacheDir: defaultCacheRoot(env),
    packageDir: installedPackage,
    download,
  }
}

const sha256 = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex")

/**
 * The one set of build-from-source instructions, the same as the registered
 * guidance for `cli.setup.host_unavailable`, with this CLI's commit and Rust
 * toolchain filled in when the package records them: a host built from another
 * commit may not match this CLI's compile worker.
 */
function unavailable(detail: string, build: BuildInfo | undefined): ProjectError {
  const command = "`cargo build --release -p norn-cell-do --bin norn-dev-host`"
  const setup = "Run `norn setup` (or `bun scripts/dev/fetch-local-runtime.ts`) to install the prebuilt local runtime."
  // A checkout knows where its own build lands; a release names the commit to build from.
  const how = build
    ? `${setup} Build it from a clone of the Norn repository at commit ${build.commit} (\`git checkout ${build.commit}\`; Rust ${build.toolchain}) with ${command}, then set NORN_DEV_HOST_BIN to the binary's absolute path, for example \`export NORN_DEV_HOST_BIN="$PWD/target/release/norn-dev-host"\` from the repository root.`
    : `${setup} Build it in this checkout with ${command}, then \`export NORN_DEV_HOST_BIN=${join(TOOL_ROOT, "..", "..", "target", "release", "norn-dev-host")}\`.`
  return new ProjectError("cli.setup.host_unavailable", `No native Norn host: ${detail} ${how}`, 3)
}

function normalizeReleaseVersion(version: string): string {
  const numericDrop = /^drop-(\d+)$/.exec(version)
  if (numericDrop) return `0.0.${numericDrop[1]}`
  const suffixDrop = /^drop-([A-Za-z0-9.-]+)$/.exec(version)
  if (suffixDrop) return `0.0.0-${suffixDrop[1]}`
  return version
}

function releaseVersionsMatch(recorded: string, expected: string): boolean {
  return recorded === expected || normalizeReleaseVersion(recorded) === normalizeReleaseVersion(expected)
}

/**
 * Validate a `norn-dev-host` binary discovered in a single snapshot of the
 * local runtime cache (`runtimeRoot`):
 * - must be a regular file (never a directory or special file);
 * - on POSIX, must be executable;
 * - on generation-based caches (`runtimeRoot.isGeneration === true`),
 *   `manifest.json` in the SAME generation root is required;
 * - whenever `manifest.json` is present, it must be valid metadata matching the
 *   current platform (via the shared `detectPlatform` helper) and (when running
 *   a release build) version.
 */
function validateCachedDevHost(
  runtimeRoot: ActiveRuntimeRoot,
  binaryPath: string,
  nodePlatform: string,
  build: BuildInfo | undefined,
): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    let stat: ReturnType<typeof statSync>
    const statResult = Result.try(() => statSync(binaryPath))
    if (Result.isFailure(statResult)) {
      const error = statResult.failure
      return yield* Result.fail(unavailable(
        `cached dev host at ${binaryPath} could not be inspected (${error instanceof Error ? error.message : String(error)}).`,
        build,
      ))
    } else { stat = statResult.success }
    if (!stat.isFile()) {
      return yield* Result.fail(unavailable(`cached dev host at ${binaryPath} is not a regular file.`, build))
    }
    if (currentProcess().platform !== "win32") {
      if ((stat.mode & 0o111) === 0) {
        return yield* Result.fail(unavailable(`cached dev host at ${binaryPath} is not executable.`, build))
      }
      const operationResult = Result.try(() => {
        accessSync(binaryPath, constants.X_OK)
      })
      if (Result.isFailure(operationResult)) {
        return yield* Result.fail(unavailable(`cached dev host at ${binaryPath} is not executable by the current user.`, build))
      }
    }
    const manifestPath = join(runtimeRoot.dir, "manifest.json")
    if (!existsSync(manifestPath)) {
      if (runtimeRoot.isGeneration) {
        return yield* Result.fail(unavailable(`cached runtime generation at ${runtimeRoot.dir} is missing manifest.json.`, build))
      }
      return binaryPath
    }
    let parsed: unknown
    const parsedResult = Result.try(() => JSON.parse(readFileSync(manifestPath, "utf8")))
    if (Result.isFailure(parsedResult)) {
      const error = parsedResult.failure
      return yield* Result.fail(unavailable(
        `cached runtime manifest at ${manifestPath} is invalid JSON (${error instanceof Error ? error.message : String(error)}).`,
        build,
      ))
    } else { parsed = parsedResult.success }
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
      return yield* Result.fail(unavailable(`cached runtime manifest at ${manifestPath} is malformed.`, build))
    }
    const manifest = parsed as Record<string, unknown>
    if (manifest.format !== RUNTIME_MANIFEST_FORMAT) {
      return yield* Result.fail(unavailable(
        `cached runtime manifest at ${manifestPath} has unsupported format ${String(manifest.format)}.`,
        build,
      ))
    }
    let expectedPlatform: string
    const expectedPlatformResult = Result.try(() => releasePlatformFor(nodePlatform))
    if (Result.isFailure(expectedPlatformResult)) {
      const error = expectedPlatformResult.failure
      return yield* Result.fail(unavailable(
        `cannot verify cached dev host platform for ${nodePlatform} (${error instanceof Error ? error.message : String(error)}).`,
        build,
      ))
    } else { expectedPlatform = expectedPlatformResult.success }
    if (typeof manifest.platform !== "string" || manifest.platform.length === 0) {
      return yield* Result.fail(unavailable(`cached runtime manifest at ${manifestPath} is missing platform metadata.`, build))
    }
    if (manifest.platform !== expectedPlatform) {
      return yield* Result.fail(unavailable(
        `cached dev host at ${binaryPath} is for platform ${manifest.platform}, not ${expectedPlatform}.`,
        build,
      ))
    }
    if (typeof manifest.version !== "string" || manifest.version.length === 0) {
      return yield* Result.fail(unavailable(`cached runtime manifest at ${manifestPath} is missing version metadata.`, build))
    }
    if (build && manifest.version !== "latest" && !releaseVersionsMatch(manifest.version, build.version)) {
      return yield* Result.fail(unavailable(
        `cached dev host at ${binaryPath} is for version ${manifest.version}, not ${build.version}.`,
        build,
      ))
    }
    return binaryPath
  }), error => error)
}

/** The dev host binary to run, by the order in the module comment. */
export function hostBinary(lookup: HostLookup = hostLookup()): Promise<string> {
  return Effect.runPromise(Effect.gen(function* () {
    const build = lookup.build
    const override = lookup.env.NORN_DEV_HOST_BIN
    if (override) {
      if (!existsSync(override)) return yield* unavailable(`NORN_DEV_HOST_BIN names ${override}, which does not exist.`, build)
      if (!statSync(override).isFile()) return yield* unavailable(`NORN_DEV_HOST_BIN names ${override}, which is not a regular file.`, build)
      return override
    }
    const asset = build?.hosts[lookup.platform]
    const packageName = `@norn/dev-host-${lookup.platform}`
    const packaged = lookup.packageDir(packageName)
    if (packaged && existsSync(join(packaged, "bin", "norn-dev-host"))) {
      const binary = join(packaged, "bin", "norn-dev-host")
      if (!statSync(binary).isFile()) {
        return yield* unavailable(`${packageName} at ${packaged} has a non-file bin/norn-dev-host entry.`, build)
      }
      // An installed host runs only if it is the one this release records: no record, no run.
      if (!asset) {
        return yield* unavailable(`${packageName} is installed at ${packaged}, but ${build ? `this release records no host for ${lookup.platform}` : "a checkout records no host digest"}, so it is not run.`, build)
      }
      if (sha256(readFileSync(binary)) !== asset.sha256) {
        return yield* unavailable(`the installed ${packageName} at ${packaged} is not the host this release records (sha256 ${asset.sha256}); reinstall @norn/cli.`, build)
      }
      return binary
    }
    const runtimeRoot = activeRuntimeDir(lookup.cacheDir)
    const runtimeCached = join(runtimeRoot.dir, "bin", "norn-dev-host")
    if (!build) {
      if (existsSync(runtimeCached)) return validateCachedDevHost(runtimeRoot, runtimeCached, lookup.platform, build)
      return yield* unavailable("this is a checkout, which carries no prebuilt host.", build)
    }
    if (!asset) {
      if (existsSync(runtimeCached)) return validateCachedDevHost(runtimeRoot, runtimeCached, lookup.platform, build)
      return yield* unavailable(`this release has no prebuilt host for ${lookup.platform} (it has ${Object.keys(build.hosts).sort().join(", ") || "none"}).`, build)
    }
    const cached = join(lookup.cacheDir, "dev-host", build.version, lookup.platform, "norn-dev-host")
    if (existsSync(cached) && statSync(cached).isFile() && sha256(readFileSync(cached)) === asset.sha256) return cached
    if (!asset.url) return yield* unavailable(`${packageName} is not installed; reinstall @norn/cli for this platform.`, build)
    if (!isFetchableUrl(asset.url)) return yield* unavailable(`the release records ${asset.url}, which is not an https address.`, build)
    const url = asset.url
    currentProcess().stderr.write(`norn dev: fetching the dev host for ${lookup.platform} (${(asset.size / 1_000_000).toFixed(0)} MB), once\n`)
    const bytes = yield* Effect.tryPromise({
      try: () => lookup.download(url, asset.size),
      catch: error => unavailable(`fetching ${url} failed (${error instanceof Error ? error.message : String(error)}).`, build),
    })
    const found = sha256(bytes)
    if (found !== asset.sha256) {
      // Never keep or run a file that is not the one the release recorded.
      return yield* unavailable(`the file fetched from ${asset.url} has sha256 ${found}, not the ${asset.sha256} this release records; it was not kept.`, build)
    }
    mkdirSync(dirname(cached), { recursive: true })
    const partial = `${cached}.${currentProcess().pid}.${randomBytes(4).toString("hex")}.partial`
    yield* Effect.try({
      try: () => {
        writeFileSync(partial, bytes, { mode: 0o755 })
        chmodSync(partial, 0o755)
        renameSync(partial, cached)
      },
      catch: error => unavailable(`the fetched host could not be stored in ${dirname(cached)} (${error instanceof Error ? error.message : String(error)}).`, build),
    }).pipe(Effect.onError(() => Effect.sync(() => rmSync(partial, { force: true }))))
    return cached
  }))
}

export function dev(args: readonly string[]): Promise<number> {
  return Effect.runPromise(Effect.gen(function* () {
    const { root } = readProject()
    warnAuthoringVersion(root)
    const host = yield* Effect.promise(() => hostBinary())
    const child = Bun.spawn([host, "--project", root, ...args, "--", currentProcess().execPath, join(TOOL_ROOT, "src/worker.ts")],
      { stdin: "inherit", stdout: "inherit", stderr: "inherit" })
    const stop = () => child.kill("SIGTERM")
    currentProcess().on("SIGINT", stop)
    currentProcess().on("SIGTERM", stop)
    return yield* Effect.ensuring(Effect.promise(() => child.exited), Effect.sync(() => {
      currentProcess().off("SIGINT", stop)
      currentProcess().off("SIGTERM", stop)
    }))
  }))
}
