import { currentProcess } from "../src/runtime-process.ts"
import { Effect } from "effect"
import { describe, test } from "bun:test"
import assert from "node:assert/strict"
import { existsSync, readFileSync } from "../src/file-system.ts"
import { join } from "node:path"
import { TOOL_ROOT, loadProfile } from "../src/profile.ts"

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

describe("pins", () => {
  const syntaxParserVersion = "7.1.0-rc.4"
  const syntaxParserIntegrity = "sha512-cYdi6Igv2A1dlXwXtmPwMqj9Ndx/4s7QSujUkomrqyDRJSR5twcFnrC9d+ijsEkeXJbvGN7gMGDE9Yt1gs9K5A=="
  const toolingIntegrity = "sha512-y2TvuxSZPDyQakkFRPZHKFm+KKVqIisdg9/CZwm9ftvKXLP8NRWj38/ODjNbr43SsoXqNuAisEf1GdCxqWcdBw=="
  test("installed Effect and the authoring syntax parser match the declared pins", () => {
    assert.equal(profile.pins.effect.version, "4.2.0")
    const pkg = (name: string) =>
      JSON.parse(readFileSync(join(TOOL_ROOT, "node_modules", name, "package.json"), "utf8")) as { version: string }
    assert.equal(pkg("effect").version, profile.pins.effect.version)
    assert.equal(pkg("tsrs").version, syntaxParserVersion)
    assert.equal(pkg("typescript").version, "6.0.3")
  })

  test("package.json pins exact versions and bun.lock records the pinned integrity", () => {
    const manifest = JSON.parse(readFileSync(join(TOOL_ROOT, "package.json"), "utf8")) as Record<"dependencies" | "devDependencies", Record<string, string>>
    for (const range of [...Object.values(manifest.dependencies), ...Object.values(manifest.devDependencies)]) {
      assert(/^\d+\.\d+\.\d+(?:-[\w.]+)?$/.test(range), range)
    }
    assert.equal(manifest.dependencies.effect, profile.pins.effect.version)
    assert.equal(manifest.dependencies.tsrs, syntaxParserVersion)
    assert.equal(manifest.dependencies.typescript, undefined)
    assert.equal(manifest.devDependencies.typescript, "6.0.3")
    const lock = readFileSync(join(TOOL_ROOT, "bun.lock"), "utf8")
    assert(lock.includes(`"effect@${profile.pins.effect.version}", "", {}, "${profile.pins.effect.integrity}"`))
    const { packages } = Bun.JSONC.parse(lock) as { packages: { tsrs: readonly unknown[]; typescript: readonly unknown[] } }
    const parser = packages.tsrs
    assert.deepEqual([packages.typescript[0], packages.typescript[3]], ["typescript@6.0.3", toolingIntegrity])
    assert.deepEqual([parser[0], parser[3]], [`tsrs@${syntaxParserVersion}`, syntaxParserIntegrity])
  })

  test("every locked package carries an allowed license (MIT / Apache-2.0)", () => {
    const lock = readFileSync(join(TOOL_ROOT, "bun.lock"), "utf8")
    const { entries, excusableIfAbsent } = classifyLockPackages(Bun.JSONC.parse(lock), {
      platform: currentProcess().platform,
      arch: currentProcess().arch,
      libc: detectHostLibc(),
    })
    assert(entries.length > 0)
    for (const { key, segments } of entries) {
      const manifestPath = join(TOOL_ROOT, ...segments.flatMap((pkg) => ["node_modules", pkg]), "package.json")
      if (!existsSync(manifestPath) && excusableIfAbsent.has(key)) {
        continue
      }
      const meta = JSON.parse(readFileSync(manifestPath, "utf8")) as { license?: string }
      assert.deepEqual({
        name: key,
        license: meta.license,
        allowed: typeof meta.license === "string" && LICENSES.has(meta.license),
      }, {
        name: key,
        license: meta.license,
        allowed: true,
      })
    }
    assert.equal(profile.pins.effect.license, "MIT")
  })

})

describe("profile contract", () => {
  test("machine-readable contract lists every symbol, module default, and code in the profile JSON", () => {
    const doc = readFileSync(join(TOOL_ROOT, "profile", "contract.json"), "utf8")
    const contract: { required: string[] } = JSON.parse(doc)
    const expected = [
      ...profile.admitted.map((a) => `\`${a.symbol}\``),
      ...profile.rejected.map((r) => `\`${r.symbol}\``),
      ...profile.rejectedModules.map((m) => `\`${m.module}\``),
      ...Object.keys(profile.diagnostics).map((c) => `\`${c}\``),
      ...profile.allowedImports.packages.map((p) => `\`${p}\``),
      ...profile.rejectedConstructs.flatMap((c) => c.fixtures.map((f) => `\`${f}\``)),
      profile.pins.effect.integrity,
    ]
    assert.deepEqual(contract.required, expected)
  })
})

describe("runtime exports in the pinned effect version", () => {
  const probes = [...profile.admitted, ...profile.rejected]

  test("runtime exports agree with the declarations (no type-only ghosts)", () => Effect.runPromise(Effect.gen(function* () {
      const runtime = { effect: (yield* Effect.promise(() => import("effect"))), ai: (yield* Effect.promise(() => import("effect/ai"))) }
      for (const p of probes) {
        const [root, ...path] = p.probe.split(".")
        if (p.symbol.startsWith("@norn/")) continue
        let value: unknown = runtime[root as "effect" | "ai"]
        for (const key of path) value = (value as Record<string, unknown>)[key]
        assert(value !== undefined, p.probe)
      }
    })))

})
