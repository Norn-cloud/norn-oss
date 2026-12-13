import { currentProcess } from "../src/runtime-process.ts"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "../src/file-system.ts"
import { join } from "node:path"
import { TOOL_ROOT, loadProfile } from "../src/profile.ts"
import { Effect, checkContract, checkOracle, checkProperty } from "./property.ts"

const LICENSES = new Set(["MIT", "Apache-2.0"])
const profile = loadProfile()

type HostPlatform = { platform: string; arch: string; libc?: string | undefined }

function detectHostLibc(): string | undefined {
  if (currentProcess().platform !== "linux") return undefined
  const report = currentProcess().report?.getReport?.() as { header?: { glibcVersionRuntime?: string } } | undefined
  return report?.header?.glibcVersionRuntime ? "glibc" : "musl"
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value)

function splitLockKey(key: string): string[] {
  const raw = key.split("/")
  const pkgs: string[] = []
  for (let i = 0; i < raw.length; i++) {
    const part = raw[i]
    if (!part) assert.fail(`malformed bun.lock package key: ${key}`)
    if (part.startsWith("@")) {
      const next = raw[++i]
      if (!next) assert.fail(`malformed scoped bun.lock package key: ${key}`)
      pkgs.push(`${part}/${next}`)
    } else {
      pkgs.push(part)
    }
  }
  return pkgs
}

function matchesPlatformConstraint(value: unknown, current: string): boolean {
  if (value === undefined) return true
  const items = typeof value === "string" ? [value] : Array.isArray(value) ? value : null
  if (!items || !items.every((item): item is string => typeof item === "string")) return true
  const positive: string[] = []
  for (const item of items) {
    if (item.startsWith("!")) {
      if (item.slice(1) === current) return false
    } else {
      positive.push(item)
    }
  }
  return positive.length === 0 || positive.includes(current)
}

function classifyLockPackages(
  parsed: unknown,
  host: HostPlatform,
): {
  entries: Array<{ key: string; segments: string[] }>
  excusableIfAbsent: Set<string>
} {
  if (!isRecord(parsed) || !isRecord(parsed.workspaces) || !isRecord(parsed.packages)) {
    assert.fail("unexpected bun.lock structure: expected workspaces and packages objects")
  }
  const packages = parsed.packages
  const resolveDepKey = (parentSegments: string[], depName: string): string | null => {
    for (let depth = parentSegments.length; depth >= 0; depth--) {
      const candidate = [...parentSegments.slice(0, depth), depName].join("/")
      if (Object.hasOwn(packages, candidate)) return candidate
    }
    return null
  }
  const edgesOf = (parentSegments: string[], container: Record<string, unknown>) => {
    const optPeers = new Set<string>(
      Array.isArray(container.optionalPeers)
        ? container.optionalPeers.filter((p): p is string => typeof p === "string")
        : [],
    )
    if (isRecord(container.peerDependenciesMeta)) {
      for (const [dep, meta] of Object.entries(container.peerDependenciesMeta)) {
        if (isRecord(meta) && meta.optional === true) optPeers.add(dep)
      }
    }
    const required: string[] = []
    const optional: string[] = []
    for (const field of ["dependencies", "devDependencies"] as const) {
      if (isRecord(container[field])) {
        for (const dep of Object.keys(container[field])) {
          const target = resolveDepKey(parentSegments, dep)
          if (target !== null) required.push(target)
        }
      }
    }
    if (isRecord(container.peerDependencies)) {
      for (const dep of Object.keys(container.peerDependencies)) {
        const target = resolveDepKey(parentSegments, dep)
        if (target === null) continue
        if (optPeers.has(dep)) optional.push(target)
        else required.push(target)
      }
    }
    if (isRecord(container.optionalDependencies)) {
      for (const dep of Object.keys(container.optionalDependencies)) {
        const target = resolveDepKey(parentSegments, dep)
        if (target !== null) optional.push(target)
      }
    }
    return { required, optional }
  }

  const metaByKey = new Map<string, { segments: string[]; info: Record<string, unknown>; hostCompatible: boolean }>()
  const entries: Array<{ key: string; segments: string[] }> = []
  for (const [key, entry] of Object.entries(packages)) {
    if (!Array.isArray(entry) || entry.length < 3 || !isRecord(entry[2])) {
      assert.fail(`malformed bun.lock package tuple for ${key}`)
    }
    const segments = splitLockKey(key)
    const info = entry[2]
    const hostCompatible =
      matchesPlatformConstraint(info.os, host.platform) &&
      matchesPlatformConstraint(info.cpu, host.arch) &&
      (host.libc === undefined || matchesPlatformConstraint(info.libc, host.libc))
    metaByKey.set(key, { segments, info, hostCompatible })
    entries.push({ key, segments })
  }

  const active = new Set<string>()
  const activeQueue: string[] = []
  const excludedSeeds: string[] = []
  const enqueueActive = (key: string) => {
    if (!active.has(key)) {
      active.add(key)
      activeQueue.push(key)
    }
  }
  const visitEdges = (parentSegments: string[], container: Record<string, unknown>) => {
    const { required, optional } = edgesOf(parentSegments, container)
    for (const target of required) enqueueActive(target)
    for (const target of optional) {
      if (metaByKey.get(target)?.hostCompatible) enqueueActive(target)
      else excludedSeeds.push(target)
    }
  }
  for (const [wsPath, ws] of Object.entries(parsed.workspaces)) {
    if (!isRecord(ws)) assert.fail(`malformed bun.lock workspace entry: ${wsPath}`)
    visitEdges([], ws)
  }
  while (activeQueue.length > 0) {
    const key = activeQueue.shift()!
    const pkg = metaByKey.get(key)
    if (!pkg) continue
    visitEdges(pkg.segments, pkg.info)
  }

  const excusableIfAbsent = new Set<string>()
  const excludedQueue: string[] = []
  for (const seed of excludedSeeds) {
    if (!active.has(seed) && !excusableIfAbsent.has(seed)) {
      excusableIfAbsent.add(seed)
      excludedQueue.push(seed)
    }
  }
  while (excludedQueue.length > 0) {
    const key = excludedQueue.shift()!
    const pkg = metaByKey.get(key)
    if (!pkg) continue
    const { required, optional } = edgesOf(pkg.segments, pkg.info)
    for (const target of [...required, ...optional]) {
      if (!active.has(target) && !excusableIfAbsent.has(target)) {
        excusableIfAbsent.add(target)
        excludedQueue.push(target)
      }
    }
  }

  return { entries, excusableIfAbsent }
}

const PARSER_INTEGRITY = "sha512-cYdi6Igv2A1dlXwXtmPwMqj9Ndx/4s7QSujUkomrqyDRJSR5twcFnrC9d+ijsEkeXJbvGN7gMGDE9Yt1gs9K5A=="
const TOOLING_INTEGRITY = "sha512-y2TvuxSZPDyQakkFRPZHKFm+KKVqIisdg9/CZwm9ftvKXLP8NRWj38/ODjNbr43SsoXqNuAisEf1GdCxqWcdBw=="
const manifest = JSON.parse(readFileSync(join(TOOL_ROOT, "package.json"), "utf8")) as Record<"dependencies" | "devDependencies", Record<string, string>>
const declared = { ...manifest.dependencies, ...manifest.devDependencies }
const lockText = readFileSync(join(TOOL_ROOT, "bun.lock"), "utf8")
const lock = Bun.JSONC.parse(lockText) as { packages: Record<string, readonly unknown[]> }
const installed = (name: string) => (JSON.parse(readFileSync(join(TOOL_ROOT, "node_modules", name, "package.json"), "utf8")) as { version: string }).version

test("every direct dependency is an exact pin that bun.lock and node_modules resolve identically", () => Effect.runPromise(checkOracle(
  "the manifest pin, the lock entry and the installed package agree",
  Object.keys(declared).sort(),
  {
    oracle: (name): Effect.Effect<Record<string, unknown>> => Effect.succeed({ exact: true, locked: `${name}@${declared[name]}`, installed: declared[name] }),
    subject: name => Effect.sync(() => ({ exact: /^\d+\.\d+\.\d+(?:-[\w.]+)?$/.test(declared[name]!), locked: lock.packages[name]?.[0], installed: installed(name) })),
  },
)))

test("the profile and pinned toolchain integrities are the ones bun.lock records", () => Effect.runPromise(checkOracle(
  "each pinned integrity equals the lock entry integrity",
  [
    ["effect", profile.pins.effect.version, profile.pins.effect.integrity, "dependencies"],
    ["tsrs", "7.1.0-rc.4", PARSER_INTEGRITY, "dependencies"],
    ["typescript", "6.0.3", TOOLING_INTEGRITY, "devDependencies"],
  ] as const,
  {
    oracle: ([name, version, integrity, field]) => Effect.succeed({ entry: `${name}@${version}`, integrity, field }),
    subject: ([name]) => Effect.sync(() => ({
      entry: lock.packages[name]?.[0], integrity: lock.packages[name]?.[3],
      field: Object.hasOwn(manifest.dependencies, name) ? "dependencies" : Object.hasOwn(manifest.devDependencies, name) ? "devDependencies" : "absent",
    })),
  },
)))

const host = { platform: currentProcess().platform, arch: currentProcess().arch, libc: detectHostLibc() }
const { entries, excusableIfAbsent } = classifyLockPackages(Bun.JSONC.parse(lockText), host)

test("every locked package installed for this host carries an allowed license", () => Effect.runPromise(checkContract(
  "installed lock entries are MIT or Apache-2.0",
  [...entries.filter(({ key, segments }) => !excusableIfAbsent.has(key) || existsSync(join(TOOL_ROOT, ...segments.flatMap(pkg => ["node_modules", pkg]), "package.json")))],
  ({ segments }) => Effect.sync(() => (JSON.parse(readFileSync(join(TOOL_ROOT, ...segments.flatMap(pkg => ["node_modules", pkg]), "package.json"), "utf8")) as { license?: string }).license),
  ({ key }, license) => Effect.sync(() => assert(typeof license === "string" && LICENSES.has(license) && LICENSES.has(profile.pins.effect.license), `${key}: ${license}`)),
)))

const contract = (JSON.parse(readFileSync(join(TOOL_ROOT, "profile", "contract.json"), "utf8")) as { required: string[] }).required
const required = [
  ...profile.admitted.map(a => `\`${a.symbol}\``),
  ...profile.rejected.map(r => `\`${r.symbol}\``),
  ...profile.rejectedModules.map(m => `\`${m.module}\``),
  ...Object.keys(profile.diagnostics).map(c => `\`${c}\``),
  ...profile.allowedImports.packages.map(p => `\`${p}\``),
  ...profile.rejectedConstructs.flatMap(c => c.fixtures.map(f => `\`${f}\``)),
  profile.pins.effect.integrity,
]

test("the machine-readable contract lists every profile symbol, module, code and fixture in order", () => Effect.runPromise(checkOracle(
  "each contract row is the profile row at the same position",
  Array.from({ length: Math.max(contract.length, required.length) }, (_, index) => index),
  { oracle: index => Effect.succeed(required[index]), subject: index => Effect.succeed(contract[index]) },
)))

const runtime: Record<string, unknown> = { effect: await import("effect"), ai: await import("effect/ai") }

test("runtime exports of the pinned effect agree with the declarations", () => Effect.runPromise(checkProperty(
  "every admitted or rejected declared probe resolves at runtime",
  [...profile.admitted, ...profile.rejected].filter(probe => !probe.symbol.startsWith("@norn/")),
  probe => Effect.sync(() => {
    const [root, ...path] = probe.probe.split(".")
    let value: unknown = runtime[root!]
    for (const key of path) value = (value as Record<string, unknown>)[key]
    assert(value !== undefined, probe.probe)
  }),
)))
