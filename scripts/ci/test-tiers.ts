import { dirname, join, relative, resolve } from "node:path"
import {
  type AppError,
  Effect,
  ScriptError,
  currentProcess,
  existsSync,
  isRegularFile,
  lstatSync,
  readFileText,
  readdirSync,
  repoRootFromScript,
  runMain,
  writeLine,
} from "./lib/runtime.ts"

export const REPO = repoRootFromScript(import.meta.dir, 2)

export type TestTier = "all" | "fast" | "heavy"
export type TestProfile = "default" | "nightly" | "release" | "staging"
export type RustTargetKind = "lib" | "bin" | "test"
export type RustTestBucket = "fast" | "release-evidence-heavy" | "heavy"
export type TsPackage = "authoring" | "sdk" | "reconcile"

export interface ReleaseEvidenceRow {
  readonly kind: "Property" | "Oracle" | "Example"
  readonly package: string
  readonly target: string | null
  readonly test: string
}

export interface RustTestCase {
  readonly package: string
  readonly targetKind: RustTargetKind
  readonly targetName: string
  readonly file: string
  readonly modPath: string
  readonly name: string
  readonly fullName: string
  readonly ignored: boolean
  readonly ignoreReason: string | null
  readonly gates: readonly string[]
  readonly bucket: RustTestBucket
  readonly releaseEvidence: boolean
  readonly reasons: readonly string[]
}

export interface TsTestFile {
  readonly package: TsPackage
  readonly relPath: string
  readonly packageRelPath: string
}

export interface WorkspaceTestInventory {
  readonly rustPackages: readonly string[]
  readonly rustTests: readonly RustTestCase[]
  readonly releaseEvidence: readonly ReleaseEvidenceRow[]
  readonly tsTests: readonly TsTestFile[]
  readonly unwalkedRustTestFiles: readonly string[]
}

export function parseTestTier(raw: string | undefined): Effect.Effect<TestTier, ScriptError> {
  const normalized = (raw ?? "all").trim().toLowerCase()
  if (normalized === "" || normalized === "all") return Effect.succeed("all")
  if (normalized === "fast") return Effect.succeed("fast")
  if (normalized === "heavy") return Effect.succeed("heavy")
  return Effect.fail(
    new ScriptError({
      message: `NORN_TEST_TIER must be all, fast, or heavy, got ${JSON.stringify(raw)}`,
      exitCode: 2,
    }),
  )
}

export function parseTestProfile(raw: string | undefined): Effect.Effect<TestProfile, ScriptError> {
  const normalized = (raw ?? "default").trim().toLowerCase()
  if (
    normalized === "" ||
    normalized === "default" ||
    normalized === "nightly" ||
    normalized === "release" ||
    normalized === "staging"
  ) {
    return Effect.succeed((normalized || "default") as TestProfile)
  }
  return Effect.fail(
    new ScriptError({
      message: `NORN_TEST_PROFILE must be default, nightly, release, or staging, got ${JSON.stringify(raw)}`,
      exitCode: 2,
    }),
  )
}

export function parseChangedCrates(
  raw: string | undefined,
  tier: TestTier,
): Effect.Effect<readonly string[], ScriptError> {
  if (tier === "fast" && raw === undefined) {
    return Effect.fail(
      new ScriptError({
        message: "NORN_CI_CHANGED_CRATES must be set (may be empty) when NORN_TEST_TIER=fast",
        exitCode: 2,
      }),
    )
  }
  return Effect.succeed(
    (raw ?? "")
      .split(/\s+/)
      .map(name => name.trim())
      .filter(name => name.length > 0),
  )
}

export function resolveEffectiveTestTier(
  rawTier: string | undefined,
  rawProfile: string | undefined,
): Effect.Effect<{ readonly tier: TestTier; readonly profile: TestProfile }, ScriptError> {
  return Effect.gen(function* () {
    return { tier: yield* parseTestTier(rawTier), profile: yield* parseTestProfile(rawProfile) }
  })
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function normalizeSlash(path: string): string {
  return path.replaceAll("\\", "/")
}

function stripRustCommentsAndStrings(src: string): string {
  const out: string[] = []
  let i = 0
  const n = src.length
  while (i < n) {
    const ch = src[i]!
    const next = i + 1 < n ? src[i + 1]! : ""

    if (ch === "/" && next === "/") {
      while (i < n && src[i] !== "\n") {
        out.push(" ")
        i += 1
      }
      continue
    }

    if (ch === "/" && next === "*") {
      let depth = 1
      out.push(" ", " ")
      i += 2
      while (i < n && depth > 0) {
        if (src[i] === "/" && i + 1 < n && src[i + 1] === "*") {
          depth += 1
          out.push(" ", " ")
          i += 2
        } else if (src[i] === "*" && i + 1 < n && src[i + 1] === "/") {
          depth -= 1
          out.push(" ", " ")
          i += 2
        } else {
          out.push(src[i] === "\n" ? "\n" : " ")
          i += 1
        }
      }
      continue
    }

    if (
      (ch === "r" || ((ch === "b" || ch === "c") && next === "r")) &&
      (i === 0 || !/[A-Za-z0-9_]/.test(src[i - 1]!))
    ) {
      let j = ch === "r" ? i + 1 : i + 2
      let hashes = 0
      while (j < n && src[j] === "#") {
        hashes += 1
        j += 1
      }
      if (j < n && src[j] === '"') {
        while (i <= j) {
          out.push(" ")
          i += 1
        }
        while (i < n) {
          if (src[i] === '"') {
            let k = i + 1
            let matched = 0
            while (matched < hashes && k < n && src[k] === "#") {
              matched += 1
              k += 1
            }
            if (matched === hashes) {
              while (i < k) {
                out.push(" ")
                i += 1
              }
              break
            }
          }
          out.push(src[i] === "\n" ? "\n" : " ")
          i += 1
        }
        continue
      }
    }

    if (ch === '"' || (ch === "b" && next === '"' && (i === 0 || !/[A-Za-z0-9_]/.test(src[i - 1]!)))) {
      if (ch === "b") {
        out.push(" ")
        i += 1
      }
      out.push('"')
      i += 1
      while (i < n) {
        if (src[i] === "\\") {
          out.push(" ")
          i += 1
          if (i < n) {
            out.push(src[i] === "\n" ? "\n" : " ")
            i += 1
          }
          continue
        }
        if (src[i] === '"') {
          out.push('"')
          i += 1
          break
        }
        out.push(src[i] === "\n" ? "\n" : " ")
        i += 1
      }
      continue
    }

    if (ch === "'" || (ch === "b" && next === "'" && (i === 0 || !/[A-Za-z0-9_]/.test(src[i - 1]!)))) {
      const start = ch === "b" ? i + 1 : i
      if (start + 2 < n && src[start + 1] === "\\") {
        let j = start + 2
        while (j < n && src[j] !== "'" && src[j] !== "\n" && j - start <= 12) j += 1
        if (j < n && src[j] === "'") {
          while (i <= j) {
            out.push(" ")
            i += 1
          }
          continue
        }
      } else if (start + 2 < n && src[start + 2] === "'" && src[start + 1] !== "\n") {
        while (i <= start + 2) {
          out.push(" ")
          i += 1
        }
        continue
      }
    }

    out.push(ch)
    i += 1
  }
  return out.join("")
}

interface ParsedRustFn {
  readonly name: string
  readonly modPath: string
  readonly isTest: boolean
  readonly isHegelAttr: boolean
  readonly ignored: boolean
  readonly ignoreReason: string | null
  readonly gates: readonly string[]
  readonly body: string
}

interface ParsedRustModDecl {
  readonly name: string
  readonly modPath: string
  readonly explicitPath: string | null
  readonly gates: readonly string[]
}

interface ParsedRustFile {
  readonly fns: readonly ParsedRustFn[]
  readonly externalMods: readonly ParsedRustModDecl[]
  readonly includes: readonly { readonly relPath: string; readonly modPath: string }[]
}

function findMatchingDelimiter(src: string, openIdx: number, openCh: string, closeCh: string): number {
  let depth = 0
  for (let i = openIdx; i < src.length; i += 1) {
    if (src[i] === openCh) depth += 1
    else if (src[i] === closeCh) {
      depth -= 1
      if (depth === 0) return i
    }
  }
  return -1
}

function parseRustAttributes(rawSrc: string, stripped: string, startIdx: number): {
  readonly attrs: readonly string[]
  readonly rawAttrs: readonly string[]
  readonly nextIdx: number
} {
  const attrs: string[] = []
  const rawAttrs: string[] = []
  let i = startIdx
  const n = stripped.length
  while (i < n) {
    while (i < n && /\s/.test(stripped[i]!)) i += 1
    if (stripped[i] === "#" && stripped[i + 1] === "[") {
      const end = findMatchingDelimiter(stripped, i + 1, "[", "]")
      if (end < 0) break
      attrs.push(stripped.slice(i + 2, end).trim())
      rawAttrs.push(rawSrc.slice(i + 2, end).trim())
      i = end + 1
      continue
    }
    break
  }
  return { attrs, rawAttrs, nextIdx: i }
}

function isTestAttr(attr: string): { readonly isTest: boolean; readonly isHegel: boolean } {
  const compact = attr.replaceAll(/\s+/g, "")
  if (
    compact === "test" ||
    compact === "core::prelude::v1::test" ||
    compact === "tokio::test" ||
    compact.startsWith("tokio::test(") ||
    compact === "async_std::test" ||
    compact.startsWith("async_std::test(")
  ) {
    return { isTest: true, isHegel: false }
  }
  if (compact === "hegel::test" || compact.startsWith("hegel::test(")) {
    return { isTest: true, isHegel: true }
  }
  return { isTest: false, isHegel: false }
}

function isIgnoreAttr(attr: string): boolean {
  const compact = attr.replaceAll(/\s+/g, "")
  return compact === "ignore" || compact.startsWith("ignore=")
}

function extractIgnoreReason(rawAttrs: readonly string[]): string | null {
  for (const attr of rawAttrs) {
    const m = /^ignore\s*=\s*"([^"]+)"$/.exec(attr.trim())
    if (m) return m[1]!
  }
  return null
}

function gatesOf(attrs: readonly string[], outer: readonly string[]): readonly string[] {
  const own = attrs.flatMap(attr => /^cfg\((\w+)\)$/.exec(attr.replaceAll(/\s+/g, ""))?.[1] ?? []).filter(gate => gate !== "test")
  return own.length === 0 ? outer : [...outer, ...own]
}

function extractPathAttr(rawAttrs: readonly string[]): string | null {
  for (const attr of rawAttrs) {
    const m = /^path\s*=\s*"([^"]+)"$/.exec(attr.trim())
    if (m) return m[1]!
  }
  return null
}

function parseRustBlock(
  rawSrc: string,
  stripped: string,
  startIdx: number,
  endIdx: number,
  modPrefix: readonly string[],
  outFns: ParsedRustFn[],
  outMods: ParsedRustModDecl[],
  outIncludes: { readonly relPath: string; readonly modPath: string }[],
  gates: readonly string[] = [],
): void {
  let i = startIdx
  while (i < endIdx) {
    while (i < endIdx && /\s/.test(stripped[i]!)) i += 1
    if (i >= endIdx) break

    if (stripped[i] === "#" && stripped[i + 1] === "!" && stripped[i + 2] === "[") {
      const close = findMatchingDelimiter(stripped, i + 2, "[", "]")
      if (close < 0 || close >= endIdx) break
      i = close + 1
      continue
    }

    let attrs: readonly string[] = []
    let rawAttrs: readonly string[] = []
    if (stripped[i] === "#" && stripped[i + 1] === "[") {
      const parsed = parseRustAttributes(rawSrc, stripped, i)
      attrs = parsed.attrs
      rawAttrs = parsed.rawAttrs
      i = parsed.nextIdx
      while (i < endIdx && /\s/.test(stripped[i]!)) i += 1
    }
    if (i >= endIdx) break

    const rest = stripped.slice(i, endIdx)

    const incMatch = /^include!\s*\(/.exec(rest)
    if (incMatch) {
      const closeParen = findMatchingDelimiter(stripped, i + incMatch[0].length - 1, "(", ")")
      if (closeParen > 0 && closeParen < endIdx) {
        const rawInner = rawSrc.slice(i + incMatch[0].length, closeParen).trim()
        const pathMatch = /^"([^"]+)"$/.exec(rawInner)
        if (pathMatch) {
          outIncludes.push({ relPath: pathMatch[1]!, modPath: modPrefix.join("::") })
        }
        i = closeParen + 1
        continue
      }
    }

    const modMatch = /^(?:pub(?:\s*\([^)]*\))?\s+)?(?:unsafe\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*([;{])/.exec(rest)
    if (modMatch) {
      const modName = modMatch[1]!
      const delim = modMatch[2]!
      const delimIdx = i + modMatch[0].length - 1
      const nextModPrefix = [...modPrefix, modName]
      if (delim === ";") {
        outMods.push({
          name: modName,
          modPath: nextModPrefix.join("::"),
          explicitPath: extractPathAttr(rawAttrs),
          gates: gatesOf(attrs, gates),
        })
        i = delimIdx + 1
        continue
      }
      const closeBrace = findMatchingDelimiter(stripped, delimIdx, "{", "}")
      if (closeBrace < 0 || closeBrace >= endIdx) break
      parseRustBlock(rawSrc, stripped, delimIdx + 1, closeBrace, nextModPrefix, outFns, outMods, outIncludes, gatesOf(attrs, gates))
      i = closeBrace + 1
      continue
    }

    const fnMatch =
      /^(?:pub(?:\s*\([^)]*\))?\s+)?(?:default\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?(?:extern\s+(?:"[^"]*"\s+)?)?fn\s+([A-Za-z_][A-Za-z0-9_]*)\b/.exec(
        rest,
      )
    if (fnMatch) {
      const fnName = fnMatch[1]!
      let j = i + fnMatch[0].length
      let parenDepth = 0
      let angleDepth = 0
      let bodyStart = -1
      while (j < endIdx) {
        const c = stripped[j]!
        if (c === "(") parenDepth += 1
        else if (c === ")") parenDepth = Math.max(0, parenDepth - 1)
        else if (c === "<" && parenDepth === 0) angleDepth += 1
        else if (c === ">" && parenDepth === 0 && stripped[j - 1] !== "-") angleDepth = Math.max(0, angleDepth - 1)
        else if (c === "{" && parenDepth === 0 && angleDepth === 0) {
          bodyStart = j
          break
        } else if (c === ";" && parenDepth === 0 && angleDepth === 0) {
          j += 1
          break
        }
        j += 1
      }
      if (bodyStart >= 0) {
        const bodyEnd = findMatchingDelimiter(stripped, bodyStart, "{", "}")
        if (bodyEnd < 0 || bodyEnd >= endIdx) break
        let isTest = false
        let isHegelAttr = false
        let ignored = false
        for (const attr of attrs) {
          const t = isTestAttr(attr)
          if (t.isTest) isTest = true
          if (t.isHegel) isHegelAttr = true
          if (isIgnoreAttr(attr)) ignored = true
        }
        outFns.push({
          name: fnName,
          modPath: modPrefix.join("::"),
          isTest,
          isHegelAttr,
          ignored,
          ignoreReason: extractIgnoreReason(rawAttrs),
          gates: gatesOf(attrs, gates),
          body: stripped.slice(bodyStart, bodyEnd + 1),
        })
        i = bodyEnd + 1
        continue
      }
      i = j
      continue
    }

    let advanced = false
    while (i < endIdx) {
      const c = stripped[i]!
      if (c === "{") {
        const close = findMatchingDelimiter(stripped, i, "{", "}")
        i = close >= 0 && close < endIdx ? close + 1 : endIdx
        advanced = true
        break
      }
      if (c === "(") {
        const close = findMatchingDelimiter(stripped, i, "(", ")")
        i = close >= 0 && close < endIdx ? close + 1 : endIdx
        continue
      }
      if (c === "[") {
        const close = findMatchingDelimiter(stripped, i, "[", "]")
        i = close >= 0 && close < endIdx ? close + 1 : endIdx
        continue
      }
      if (c === ";") {
        i += 1
        advanced = true
        break
      }
      i += 1
    }
    if (!advanced) i += 1
  }
}

function parseRustSource(rawSrc: string, modPrefix: readonly string[]): ParsedRustFile {
  const stripped = stripRustCommentsAndStrings(rawSrc)
  const fns: ParsedRustFn[] = []
  const externalMods: ParsedRustModDecl[] = []
  const includes: { readonly relPath: string; readonly modPath: string }[] = []
  parseRustBlock(rawSrc, stripped, 0, stripped.length, modPrefix, fns, externalMods, includes)
  return { fns, externalMods, includes }
}

const DIRECT_HEAVY_PATTERNS: readonly (readonly [string, RegExp])[] = [
  ["hegel-new", /\bHegel::new\b/],
  ["hegel-settings", /\b(?:hegel::Settings|hegel_settings|HegelSettings)::new\b|\bhegel_settings\s*\(/],
  ["assert-hegel", /\bassert_hegel\s*\(/],
  ["hegel-helper", /\b(?:hegel_cases|run_hegel|check_hegel|hegel_run|hegel)\s*\(/],
  ["testkit-check-model", /\bnorn_testkit::(?:check|run)(?:::<|\s*\()/],
  ["testkit-property", /\bnorn_testkit::(?:check_property|run_property|assert_hegel|hegel_settings)\b/],
  ["testkit-cell-host", /\b(?:check|run)_cell_host\b/],
  ["testkit-pack-mbt", /\bpack_mbt::/],
  ["testkit-dpor", /\b(?:dpor::|DporExplorer)\b/],
  ["proptest", /\b(?:proptest|proptest_state_machine)!\s*[{(]|\bTestRunner::/],
  ["vopr-dst", /\b(?:run_vopr|VoprConfig|vopr_nightly|FaultedHost|Sabotage|run_dpor)\b/],
  ["fuzz-sim", /\b(?:fuzz_check|simulate_schedule|run_simulation)\b/],
  ["expect-test", /\bexpect_test::(?:expect|expect_file)!\s*[{(]|\bexpect_file!\s*[{(]/],
]

const MODULE_PATH_HEAVY_PATTERNS: readonly (readonly [string, RegExp])[] = [
  ["vopr-module", /(?:^|::|\/)vopr[a-z0-9_]*(?:$|::|\/|\.)/],
  ["dpor-module", /(?:^|::|\/)dpor[a-z0-9_]*(?:$|::|\/|\.)/],
  ["dst-module", /(?:^|::|\/)dst_[a-z0-9_]+(?:$|::|\/|\.)/],
  ["faults-dst-module", /(?:^|::|\/)faults(?:$|::|\/|\.)/],
  ["psm-model-module", /(?:^|::|\/)psm_[a-z0-9_]+(?:$|::|\/|\.)/],
  ["pack-mbt-module", /(?:^|::|\/)pack_mbt[a-z0-9_]*(?:$|::|\/|\.)/],
]

function detectDirectHeavyReasons(
  fn: ParsedRustFn,
  fileText: string,
  relFile: string,
): string[] {
  const reasons: string[] = []
  if (fn.isHegelAttr) reasons.push("hegel-attr")

  const bodyWithoutFinite = fn.body
    .replaceAll(/\bfinite::check_property\b/g, "__finite_prop__")
    .replaceAll(/\bfinite::check_oracle\b/g, "__finite_oracle__")

  for (const [label, pattern] of DIRECT_HEAVY_PATTERNS) {
    if (pattern.test(bodyWithoutFinite)) reasons.push(label)
  }

  const importsTestkitProp =
    /\buse\s+norn_testkit::[^;]*\b(?:check|run|check_property|run_property|assert_hegel|hegel_settings)\b/.test(fileText)
  if (importsTestkitProp) {
    if (/\b(?:check|run)::<|\b(?:check_property|run_property)\s*\(/.test(bodyWithoutFinite)) {
      reasons.push("imported-testkit-property")
    }
  }

  if (/\buse\s+(?:norn_testkit::)?hegel\b/.test(fileText) && /\bSettings::new\s*\(/.test(bodyWithoutFinite)) {
    reasons.push("hegel-settings-new")
  }

  const combinedPath = `${relFile}::${fn.modPath}::${fn.name}`
  for (const [label, pattern] of MODULE_PATH_HEAVY_PATTERNS) {
    if (pattern.test(combinedPath)) reasons.push(label)
  }

  return [...new Set(reasons)]
}

function classifyFileFunctions(
  parsed: ParsedRustFile,
  rawSrc: string,
  relFile: string,
): Map<ParsedRustFn, readonly string[]> {
  const directReasons = new Map<ParsedRustFn, string[]>()
  for (const fn of parsed.fns) {
    directReasons.set(fn, detectDirectHeavyReasons(fn, rawSrc, relFile))
  }

  const heavyHelperNames = new Set<string>()
  let changed = true
  while (changed) {
    changed = false
    for (const fn of parsed.fns) {
      const reasons = directReasons.get(fn)!
      if (reasons.length > 0 && !fn.isTest && !heavyHelperNames.has(fn.name)) {
        heavyHelperNames.add(fn.name)
        changed = true
      }
    }
    if (!changed) break
    for (const fn of parsed.fns) {
      const reasons = directReasons.get(fn)!
      for (const helper of heavyHelperNames) {
        if (helper === fn.name) continue
        const callRe = new RegExp(`\\b${helper}\\s*(?:::<[^>]*>)?\\s*\\(`)
        if (callRe.test(fn.body)) {
          const tag = `helper:${helper}`
          if (!reasons.includes(tag)) {
            reasons.push(tag)
            if (!fn.isTest && !heavyHelperNames.has(fn.name)) {
              heavyHelperNames.add(fn.name)
              changed = true
            }
          }
        }
      }
    }
  }

  for (const fn of parsed.fns) {
    if (!fn.isTest) continue
    const reasons = directReasons.get(fn)!
    for (const helper of heavyHelperNames) {
      const callRe = new RegExp(`\\b${helper}\\s*(?:::<[^>]*>)?\\s*\\(`)
      if (callRe.test(fn.body)) {
        const tag = `helper:${helper}`
        if (!reasons.includes(tag)) reasons.push(tag)
      }
    }
  }

  return directReasons
}

export interface ClassifiedRustTest {
  readonly name: string
  readonly fullName: string
  readonly heavy: boolean
  readonly reasons: readonly string[]
}

export function classifyRustSource(rawSrc: string, relFile = "tests/synthetic.rs"): readonly ClassifiedRustTest[] {
  const parsed = parseRustSource(rawSrc, [])
  const fnReasons = classifyFileFunctions(parsed, rawSrc, relFile)
  const out: ClassifiedRustTest[] = []
  for (const fn of parsed.fns) {
    if (!fn.isTest) continue
    const reasons = fnReasons.get(fn) ?? []
    out.push({
      name: fn.name,
      fullName: fn.modPath ? `${fn.modPath}::${fn.name}` : fn.name,
      heavy: reasons.length > 0,
      reasons,
    })
  }
  return out
}

interface CrateTargetRoot {
  readonly kind: RustTargetKind
  readonly name: string
  readonly entryPath: string
}

function discoverCrateTargets(crateDir: string, manifest: Record<string, unknown>, pkgName: string): CrateTargetRoot[] {
  const targets: CrateTargetRoot[] = []
  const pkg = isRecord(manifest.package) ? manifest.package : {}
  const autoBins = pkg.autobins !== false
  const autoTests = pkg.autotests !== false

  const libTable = isRecord(manifest.lib) ? manifest.lib : null
  const libRel = typeof libTable?.path === "string" ? libTable.path : "src/lib.rs"
  const libFull = join(crateDir, libRel)
  if (libTable?.test !== false && isRegularFile(libFull)) {
    const libName = typeof libTable?.name === "string" ? libTable.name : pkgName
    targets.push({ kind: "lib", name: libName, entryPath: libFull })
  }

  const seenBinPaths = new Set<string>()
  const explicitBins = Array.isArray(manifest.bin) ? manifest.bin : []
  for (const entry of explicitBins) {
    if (!isRecord(entry) || typeof entry.name !== "string") continue
    const rel = typeof entry.path === "string" ? entry.path : `src/bin/${entry.name}.rs`
    const full = resolve(crateDir, rel)
    if (isRegularFile(full)) {
      seenBinPaths.add(full)
      if (entry.test !== false) {
        targets.push({ kind: "bin", name: entry.name, entryPath: full })
      }
    }
  }
  if (autoBins) {
    const mainRs = resolve(crateDir, "src/main.rs")
    if (isRegularFile(mainRs) && !seenBinPaths.has(mainRs)) {
      seenBinPaths.add(mainRs)
      targets.push({ kind: "bin", name: pkgName, entryPath: mainRs })
    }
    const binDir = join(crateDir, "src/bin")
    if (existsSync(binDir) && lstatSync(binDir, { throwIfNoEntry: false })?.isDirectory()) {
      for (const entry of readdirSync(binDir).sort()) {
        const full = resolve(binDir, entry)
        if (entry.endsWith(".rs") && isRegularFile(full) && !seenBinPaths.has(full)) {
          seenBinPaths.add(full)
          targets.push({ kind: "bin", name: entry.slice(0, -3), entryPath: full })
        } else if (lstatSync(full, { throwIfNoEntry: false })?.isDirectory()) {
          const subMain = resolve(full, "main.rs")
          if (isRegularFile(subMain) && !seenBinPaths.has(subMain)) {
            seenBinPaths.add(subMain)
            targets.push({ kind: "bin", name: entry, entryPath: subMain })
          }
        }
      }
    }
  }

  const seenTestPaths = new Set<string>()
  const explicitTests = Array.isArray(manifest.test) ? manifest.test : []
  for (const entry of explicitTests) {
    if (!isRecord(entry) || typeof entry.name !== "string") continue
    const rel = typeof entry.path === "string" ? entry.path : `tests/${entry.name}.rs`
    const full = resolve(crateDir, rel)
    if (isRegularFile(full)) {
      seenTestPaths.add(full)
      targets.push({ kind: "test", name: entry.name, entryPath: full })
    }
  }
  if (autoTests) {
    const testsDir = join(crateDir, "tests")
    if (existsSync(testsDir) && lstatSync(testsDir, { throwIfNoEntry: false })?.isDirectory()) {
      for (const entry of readdirSync(testsDir).sort()) {
        const full = resolve(testsDir, entry)
        if (entry.endsWith(".rs") && isRegularFile(full) && !seenTestPaths.has(full)) {
          seenTestPaths.add(full)
          targets.push({ kind: "test", name: entry.slice(0, -3), entryPath: full })
        } else if (lstatSync(full, { throwIfNoEntry: false })?.isDirectory()) {
          const subMain = resolve(full, "main.rs")
          if (isRegularFile(subMain) && !seenTestPaths.has(subMain)) {
            seenTestPaths.add(subMain)
            targets.push({ kind: "test", name: entry, entryPath: subMain })
          }
        }
      }
    }
  }

  return targets
}

function resolveExternalModFile(
  currentFile: string,
  isRootOrModRs: boolean,
  decl: ParsedRustModDecl,
  modPrefix: readonly string[],
): string | null {
  const dir = dirname(currentFile)
  const inlineMods = decl.modPath.split("::").slice(modPrefix.length, -1)
  if (inlineMods.length > 0) {
    const inlineDir = resolve(isRootOrModRs ? dir : currentFile.replace(/\.rs$/, ""), ...inlineMods)
    const files = decl.explicitPath === null ? [`${decl.name}.rs`, `${decl.name}/mod.rs`] : [decl.explicitPath]
    return files.map(file => resolve(inlineDir, file)).find(isRegularFile) ?? null
  }
  if (decl.explicitPath !== null) {
    const candidate = resolve(dir, decl.explicitPath)
    if (isRegularFile(candidate)) return candidate
    const stem = currentFile.replace(/\.rs$/, "")
    const alt = resolve(stem, decl.explicitPath)
    if (isRegularFile(alt)) return alt
    return null
  }
  const stem = currentFile.replace(/\.rs$/, "")
  const candidates = isRootOrModRs
    ? [resolve(dir, `${decl.name}.rs`), resolve(dir, decl.name, "mod.rs")]
    : [
        resolve(stem, `${decl.name}.rs`),
        resolve(stem, decl.name, "mod.rs"),
        resolve(dir, `${decl.name}.rs`),
        resolve(dir, decl.name, "mod.rs"),
      ]
  for (const c of candidates) {
    if (isRegularFile(c)) return c
  }
  return null
}

function listRsFilesRecursive(dir: string): string[] {
  if (!existsSync(dir)) return []
  const st = lstatSync(dir, { throwIfNoEntry: false })
  if (!st?.isDirectory()) return []
  const out: string[] = []
  for (const entry of readdirSync(dir).sort()) {
    if (entry === "target" || entry === "fixtures" || entry === "node_modules") continue
    const full = join(dir, entry)
    const childSt = lstatSync(full, { throwIfNoEntry: false })
    if (!childSt) continue
    if (childSt.isDirectory()) {
      out.push(...listRsFilesRecursive(full))
    } else if (childSt.isFile() && entry.endsWith(".rs")) {
      out.push(resolve(full))
    }
  }
  return out
}

export function parseReleaseEvidenceRows(root: string = REPO): Effect.Effect<readonly ReleaseEvidenceRow[], AppError> {
  return Effect.gen(function* () {
    const releasePath = join(root, "crates/norn-skeleton-guard/src/release.rs")
    const src = yield* readFileText(releasePath)
    const rows: ReleaseEvidenceRow[] = []
    const re =
      /Evidence::(Property|Oracle|Example)\(\s*Row\s*\{\s*package:\s*"([^"]+)"\s*,\s*target:\s*(None|Some\("([^"]+)"\))\s*,\s*test:\s*"([^"]+)"\s*,?\s*\}/g
    for (let m = re.exec(src); m !== null; m = re.exec(src)) {
      rows.push({
        kind: m[1] as ReleaseEvidenceRow["kind"],
        package: m[2]!,
        target: m[4] ?? null,
        test: m[5]!,
      })
    }
    return rows
  })
}

function matchesReleaseRow(testCase: {
  readonly package: string
  readonly targetKind: RustTargetKind
  readonly targetName: string
  readonly fullName: string
}, row: ReleaseEvidenceRow): boolean {
  if (testCase.package !== row.package) return false
  if (row.target === null) {
    if (testCase.targetKind !== "lib") return false
  } else {
    if (testCase.targetKind !== "test" || testCase.targetName !== row.target) return false
  }
  return testCase.fullName === row.test
}

export function scanTsTests(root: string = REPO): Effect.Effect<readonly TsTestFile[], AppError> {
  return Effect.gen(function* () {
    const out: TsTestFile[] = []
    const targets: readonly { readonly pkg: TsPackage; readonly dir: string }[] = [
      { pkg: "authoring", dir: "tools/norn-ts/test" },
      { pkg: "sdk", dir: "packages/norn-sdk/test" },
      { pkg: "reconcile", dir: "packages/norn-reconcile/test" },
    ]
    for (const { pkg, dir } of targets) {
      const fullDir = join(root, dir)
      const files = readdirSync(fullDir)
        .filter(name => name.endsWith(".test.ts"))
        .sort()
      for (const name of files) {
        out.push({
          package: pkg,
          relPath: `${dir}/${name}`,
          packageRelPath: `test/${name}`,
        })
      }
    }
    return out
  })
}

export function scanWorkspaceTests(root: string = REPO): Effect.Effect<WorkspaceTestInventory, AppError> {
  return Effect.gen(function* () {
    const releaseEvidence = yield* parseReleaseEvidenceRows(root)
    const rootTomlText = yield* readFileText(join(root, "Cargo.toml"))
    const rootToml = yield* Effect.try({
      try: () => Bun.TOML.parse(rootTomlText),
      catch: cause => new ScriptError({ message: `Cargo.toml: ${String(cause)}`, exitCode: 1 }),
    })
    const members =
      isRecord(rootToml) && isRecord(rootToml.workspace) && Array.isArray(rootToml.workspace.members)
        ? rootToml.workspace.members.map(String)
        : []

    const rustPackages: string[] = []
    const rustTests: RustTestCase[] = []
    const unwalkedRustTestFiles: string[] = []
    const visitedFiles = new Set<string>()
    const crateDirs: string[] = []

    for (const member of members) {
      const crateDir = join(root, member)
      crateDirs.push(crateDir)
      const manifestPath = join(crateDir, "Cargo.toml")
      const manifestText = yield* readFileText(manifestPath)
      const manifest = yield* Effect.try({
        try: () => Bun.TOML.parse(manifestText),
        catch: cause => new ScriptError({ message: `${manifestPath}: ${String(cause)}`, exitCode: 1 }),
      })
      if (!isRecord(manifest) || !isRecord(manifest.package) || typeof manifest.package.name !== "string") {
        return yield* Effect.fail(new ScriptError({ message: `${manifestPath}: missing package.name`, exitCode: 1 }))
      }
      const pkgName = manifest.package.name
      rustPackages.push(pkgName)

      const targets = discoverCrateTargets(crateDir, manifest, pkgName)

      const crateHeavySupportHelpers = new Set<string>()
      const supportCandidates = [
        ...listRsFilesRecursive(join(crateDir, "tests/support")),
        join(crateDir, "tests/support.rs"),
        join(crateDir, "tests/suites.rs"),
        join(crateDir, "src/lib.rs"),
        join(crateDir, "src/main.rs"),
      ].filter(p => isRegularFile(p))
      for (const supPath of supportCandidates) {
        const supRaw = yield* readFileText(supPath)
        const supParsed = parseRustSource(supRaw, [])
        const supRel = normalizeSlash(relative(root, supPath))
        const supMap = classifyFileFunctions(supParsed, supRaw, supRel)
        for (const [fn, reasons] of supMap.entries()) {
          if (!fn.isTest && reasons.length > 0) {
            crateHeavySupportHelpers.add(fn.name)
          }
        }
      }

      for (const target of targets) {
        const stack: {
          readonly filePath: string
          readonly modPrefix: readonly string[]
          readonly isRootOrModRs: boolean
          readonly gates: readonly string[]
        }[] = [{ filePath: resolve(target.entryPath), modPrefix: [], isRootOrModRs: true, gates: [] }]
        const visitedInTarget = new Set<string>()
        const reachedFiles: {
          readonly filePath: string
          readonly relFile: string
          readonly gates: readonly string[]
          readonly parsed: ParsedRustFile
          readonly fnReasons: ReadonlyMap<ParsedRustFn, readonly string[]>
        }[] = []
        const targetHeavySupportHelpers = new Set<string>(crateHeavySupportHelpers)

        while (stack.length > 0) {
          const item = stack.pop()!
          const visitKey = `${item.filePath}::${item.modPrefix.join("::")}`
          if (visitedInTarget.has(visitKey)) continue
          visitedInTarget.add(visitKey)
          visitedFiles.add(item.filePath)

          const rawSrc = yield* readFileText(item.filePath)
          const parsed = parseRustSource(rawSrc, item.modPrefix)
          const relFile = normalizeSlash(relative(root, item.filePath))
          const fnReasons = classifyFileFunctions(parsed, rawSrc, relFile)
          reachedFiles.push({ filePath: item.filePath, relFile, gates: item.gates, parsed, fnReasons })

          if (
            relFile.endsWith("/tests/suites.rs") ||
            relFile.endsWith("/tests/support.rs") ||
            relFile.includes("/tests/support/")
          ) {
            for (const [fn, reasons] of fnReasons.entries()) {
              if (!fn.isTest && reasons.length > 0) {
                targetHeavySupportHelpers.add(fn.name)
              }
            }
          }

          for (const extMod of parsed.externalMods) {
            const resolved = resolveExternalModFile(item.filePath, item.isRootOrModRs, extMod, item.modPrefix)
            if (!resolved) continue
            const modParts = extMod.modPath ? extMod.modPath.split("::") : []
            const isModRs = resolved.endsWith("/mod.rs") || resolved.endsWith("\\mod.rs")
            stack.push({ filePath: resolved, modPrefix: modParts, isRootOrModRs: isModRs, gates: [...item.gates, ...extMod.gates] })
          }

          for (const inc of parsed.includes) {
            const resolved = resolve(dirname(item.filePath), inc.relPath)
            if (!isRegularFile(resolved)) continue
            const modParts = inc.modPath ? inc.modPath.split("::") : []
            stack.push({ filePath: resolved, modPrefix: modParts, isRootOrModRs: item.isRootOrModRs, gates: item.gates })
          }
        }

        for (const { relFile, gates, parsed, fnReasons } of reachedFiles) {
          for (const fn of parsed.fns) {
            if (!fn.isTest) continue
            const reasons = [...(fnReasons.get(fn) ?? [])]
            for (const helper of targetHeavySupportHelpers) {
              const callRe = new RegExp(`\\b${helper}\\s*(?:::<[^>]*>)?\\s*\\(`)
              if (callRe.test(fn.body)) {
                const tag = `crate-helper:${helper}`
                if (!reasons.includes(tag)) reasons.push(tag)
              }
            }
            const fullName = fn.modPath ? `${fn.modPath}::${fn.name}` : fn.name
            const isRelease = releaseEvidence.some(row =>
              matchesReleaseRow(
                { package: pkgName, targetKind: target.kind, targetName: target.name, fullName },
                row,
              ),
            )
            const isHeavy = reasons.length > 0
            const bucket: RustTestBucket = isHeavy
              ? isRelease
                ? "release-evidence-heavy"
                : "heavy"
              : "fast"

            rustTests.push({
              package: pkgName,
              targetKind: target.kind,
              targetName: target.name,
              file: relFile,
              modPath: fn.modPath,
              name: fn.name,
              fullName,
              ignored: fn.ignored,
              ignoreReason: fn.ignoreReason,
              gates: [...gates, ...fn.gates],
              bucket,
              releaseEvidence: isRelease,
              reasons,
            })
          }
        }
      }
    }

    for (const crateDir of crateDirs) {
      for (const dirName of ["src", "tests"] as const) {
        for (const rsFile of listRsFilesRecursive(join(crateDir, dirName))) {
          if (visitedFiles.has(rsFile)) continue
          const raw = yield* readFileText(rsFile)
          const parsed = parseRustSource(raw, [])
          if (parsed.fns.some(fn => fn.isTest)) {
            unwalkedRustTestFiles.push(normalizeSlash(relative(root, rsFile)))
          }
        }
      }
    }

    const tsTests = yield* scanTsTests(root)
    return {
      rustPackages: rustPackages.sort(),
      rustTests,
      releaseEvidence,
      tsTests,
      unwalkedRustTestFiles: unwalkedRustTestFiles.sort(),
    }
  })
}

function escapeRegexLiteral(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")
}

function nextestKindClause(kind: RustTargetKind, targetName: string): string {
  if (kind === "lib") return "kind(=lib)"
  if (kind === "bin") return `kind(=bin) & binary(=${targetName})`
  return `kind(=test) & binary(=${targetName})`
}

export function buildRustNextestFilter(
  inventory: WorkspaceTestInventory,
  tier: TestTier,
  packages?: readonly string[],
  fullPackages?: readonly string[],
): string | null {
  if (tier === "all") return null

  const pkgFilter = packages ? new Set(packages) : null
  const fullSet = fullPackages && fullPackages.length > 0 ? new Set(fullPackages) : null
  const inScope = inventory.rustTests.filter(
    t => !t.ignored && (pkgFilter === null || pkgFilter.has(t.package)),
  )

  const totalByTarget = new Map<string, number>()
  for (const t of inScope) {
    const key = `${t.package}\0${t.targetKind}\0${t.targetName}`
    totalByTarget.set(key, (totalByTarget.get(key) ?? 0) + 1)
  }

  const selected =
    tier === "fast"
      ? inScope.filter(
          t =>
            t.bucket === "fast" ||
            t.bucket === "release-evidence-heavy" ||
            (fullSet !== null && fullSet.has(t.package)),
        )
      : inScope.filter(
          t => t.bucket === "fast" && (fullSet === null || !fullSet.has(t.package)),
        )

  const grouped = new Map<string, { readonly pkg: string; readonly kind: RustTargetKind; readonly target: string; readonly names: Set<string> }>()
  for (const t of selected) {
    const key = `${t.package}\0${t.targetKind}\0${t.targetName}`
    let entry = grouped.get(key)
    if (!entry) {
      entry = { pkg: t.package, kind: t.targetKind, target: t.targetName, names: new Set<string>() }
      grouped.set(key, entry)
    }
    entry.names.add(t.fullName)
  }

  const clauses: string[] = []
  for (const key of [...grouped.keys()].sort()) {
    const { pkg, kind, target, names } = grouped.get(key)!
    const total = totalByTarget.get(key) ?? 0
    if (names.size === total && total > 0) {
      clauses.push(`(package(=${pkg}) & ${nextestKindClause(kind, target)})`)
    } else {
      const sortedNames = [...names].sort()
      const alternation = sortedNames.map(escapeRegexLiteral).join("|")
      clauses.push(`(package(=${pkg}) & ${nextestKindClause(kind, target)} & test(/^(${alternation})$/))`)
    }
  }

  if (tier === "fast") {
    return clauses.length === 0 ? "none()" : clauses.join(" | ")
  }
  if (clauses.length === 0) return "all()"
  return `not(${clauses.join(" | ")})`
}

export function selectTsTestFiles(
  inventory: WorkspaceTestInventory,
  pkg: TsPackage,
): readonly string[] {
  return inventory.tsTests
    .filter(t => t.package === pkg)
    .map(t => t.packageRelPath)
    .sort()
}

export interface ParityReport {
  readonly ok: boolean
  readonly errors: readonly string[]
  readonly summary: {
    readonly rustPackages: number
    readonly rustTotal: number
    readonly rustFastOnly: number
    readonly rustReleaseEvidenceHeavy: number
    readonly rustHeavyOnly: number
    readonly rustIgnoredHeavy: number
    readonly rustLibBinHeavy: number
    readonly authoring: number
    readonly sdk: number
    readonly reconcile: number
  }
}

export function verifyWorkflowParity(root: string = REPO): Effect.Effect<readonly string[], AppError> {
  return Effect.gen(function* () {
    const errors: string[] = []
    const ciYml = yield* readFileText(join(root, ".github/workflows/ci.yml"))
    const nightlyYml = yield* readFileText(join(root, ".github/workflows/nightly.yml"))
    const releaseYml = yield* readFileText(join(root, ".github/workflows/release.yml"))
    const moonYml = yield* readFileText(join(root, "moon.yml"))
    const authoringMoon = yield* readFileText(join(root, "tools/norn-ts/moon.yml"))
    const sdkMoon = yield* readFileText(join(root, "packages/norn-sdk/moon.yml"))
    const reconcileMoon = yield* readFileText(join(root, "packages/norn-reconcile/moon.yml"))

    for (const jobId of ["plan", "gate", "names", "core", "test", "verus", "spock", "assurance", "ci"]) {
      if (!new RegExp(`^  ${jobId}:$`, "m").test(ciYml)) {
        errors.push(`ci.yml missing required merge-gate job ${jobId}`)
      }
    }
    const expectedPrTier = "NORN_TEST_TIER: ${{ github.event_name == 'pull_request' && 'fast' || 'all' }}"
    const tiers = ciYml.split("\n").filter(line => line.includes("NORN_TEST_TIER:")).map(line => line.trim())
    if (tiers.length < 3 || tiers.some(tier => tier !== expectedPrTier)) {
      errors.push("ci.yml must set NORN_TEST_TIER to fast on pull_request and all on non-PR events")
    }
    if (!ciYml.includes("NORN_CI_CHANGED_CRATES: ${{ needs.plan.outputs.changed_crates }}")) {
      errors.push("ci.yml must forward needs.plan.outputs.changed_crates to NORN_CI_CHANGED_CRATES")
    }
    if (!isRegularFile(join(root, "scripts/ci/pre-merge-gate.ts"))) {
      errors.push("scripts/ci/pre-merge-gate.ts must exist to enforce complete all-tiers runs before merge")
    }
    if (!ciYml.includes("    needs: [plan, names, core, test, tests, ")) {
      errors.push("ci.yml must require the list of tests that ran and tests left out")
    }
    if (!ciYml.includes("format('core ({0})', matrix.part)")) {
      errors.push("ci.yml core job name expression must use valid format('core ({0})', matrix.part)")
    }
    if (!ciYml.includes('.conclusion == "success" and .head_sha == $sha and .head_branch == "staging" and .event == "push"')) {
      errors.push("ci.yml staging promotion must require passing staging push runs for exact head_sha")
    }
    for (const [label, text] of [["ci.yml", ciYml], ["nightly.yml", nightlyYml]] as const) {
      if (!text.includes("$(bun scripts/ci/comparison-base.ts") || text.includes("format('{0}^'")) {
        errors.push(`${label} must take the commit it compares with from scripts/ci/comparison-base.ts`)
      }
    }
    if (!ciYml.includes("NORN_TEST_PROFILE:")) {
      errors.push("ci.yml must configure NORN_TEST_PROFILE")
    }

    if (!nightlyYml.includes("github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/staging'")) {
      errors.push("nightly.yml must allow workflow_dispatch validation on refs/heads/staging")
    }
    if (/--test\s+suites[\s\S]{0,120}-E\s+'test\(\/\^psm_\//.test(nightlyYml)) {
      errors.push("nightly.yml still restricts deep property runs to --test suites regex")
    }
    if (!nightlyYml.includes("--cfg kernel_trace")) {
      errors.push("nightly.yml must run the kernel_trace tests that pull requests leave out")
    }
    if (!nightlyYml.includes("NORN_TEST_TIER: heavy")) {
      errors.push("nightly.yml deep verification must set NORN_TEST_TIER: heavy")
    }
    if (!nightlyYml.includes("HEGEL_TEST_CASES: \"2000\"") && !nightlyYml.includes("HEGEL_TEST_CASES: '2000'")) {
      errors.push("nightly.yml deep verification must set HEGEL_TEST_CASES to 2000")
    }
    if (!nightlyYml.includes("scripts/ci/deep-property.ts")) {
      errors.push("nightly.yml deep verification must execute workspace heavy Rust tests via scripts/ci/deep-property.ts")
    }
    if (!nightlyYml.includes("scripts/ci/authoring-tests.ts")) {
      errors.push("nightly.yml deep verification must execute heavy TS authoring suites")
    }
    if (!nightlyYml.includes("scripts/ci/sdk-tests.ts")) {
      errors.push("nightly.yml deep verification must execute heavy TS SDK suites")
    }
    if (!nightlyYml.includes("vopr_nightly_2000_seed_sweep")) {
      errors.push("nightly.yml must retain vopr_nightly_2000_seed_sweep")
    }

    if (!releaseYml.includes("heavy-verify:")) {
      errors.push("release.yml must define a heavy-verify job")
    }
    if (!/needs:\s*\[?\s*build\s*,\s*heavy-verify|needs:\s*\[?\s*heavy-verify\s*,\s*build/.test(releaseYml)) {
      errors.push("release.yml publish job must depend on both build and heavy-verify")
    }
    if (!releaseYml.includes("NORN_TEST_TIER: heavy")) {
      errors.push("release.yml heavy-verify must set NORN_TEST_TIER: heavy")
    }
    if (!releaseYml.includes("scripts/ci/rust-nextest.ts")) {
      errors.push("release.yml heavy-verify must run workspace heavy Rust tests via scripts/ci/rust-nextest.ts")
    }
    if (!releaseYml.includes("scripts/ci/authoring-tests.ts")) {
      errors.push("release.yml heavy-verify must run heavy TS authoring suites")
    }
    if (!releaseYml.includes("scripts/ci/sdk-tests.ts")) {
      errors.push("release.yml heavy-verify must run heavy TS SDK suites")
    }
    if (!releaseYml.includes("vopr_nightly_2000_seed_sweep")) {
      errors.push("release.yml heavy-verify must run vopr_nightly_2000_seed_sweep")
    }
    if (releaseYml.includes("oven-sh/setup-bun") && !releaseYml.includes("no-cache: true")) {
      errors.push("release.yml oven-sh/setup-bun must set no-cache: true for zizmor compliance")
    }

    for (const [label, text] of [
      ["moon.yml", moonYml],
      ["tools/norn-ts/moon.yml", authoringMoon],
      ["packages/norn-sdk/moon.yml", sdkMoon],
      ["packages/norn-reconcile/moon.yml", reconcileMoon],
    ] as const) {
      if (!text.includes("$NORN_TEST_TIER")) {
        errors.push(`${label} must declare $NORN_TEST_TIER as a task input`)
      }
      if (!text.includes("$NORN_TEST_PROFILE")) {
        errors.push(`${label} must declare $NORN_TEST_PROFILE as a task input`)
      }
      if (!text.includes("/scripts/ci/test-tiers.ts")) {
        errors.push(`${label} must declare /scripts/ci/test-tiers.ts as a task input`)
      }
    }
    if (!moonYml.includes("$NORN_CI_CHANGED_CRATES")) {
      errors.push("moon.yml must declare $NORN_CI_CHANGED_CRATES as a task input")
    }

    return errors
  })
}

export function verifyInventoryAndParity(
  root: string = REPO,
  opts?: { readonly checkWorkflows?: boolean },
): Effect.Effect<ParityReport, AppError> {
  return Effect.gen(function* () {
    const inv = yield* scanWorkspaceTests(root)
    const errors: string[] = []

    if (inv.unwalkedRustTestFiles.length > 0) {
      errors.push(`unwalked Rust test files detected: ${inv.unwalkedRustTestFiles.join(", ")}`)
    }

    const activeRust = inv.rustTests.filter(t => !t.ignored)
    const fastOnly = activeRust.filter(t => t.bucket === "fast")
    const releaseHeavy = activeRust.filter(t => t.bucket === "release-evidence-heavy")
    const heavyOnly = activeRust.filter(t => t.bucket === "heavy")
    const ignoredHeavy = inv.rustTests.filter(t => t.ignored)

    if (fastOnly.length + releaseHeavy.length + heavyOnly.length !== activeRust.length) {
      errors.push("Rust test bucket partition does not sum to active Rust test total")
    }

    const seenKeys = new Map<string, RustTestCase>()
    for (const t of activeRust) {
      const key = `${t.package}::${t.targetKind}::${t.targetName}::${t.fullName}`
      const prev = seenKeys.get(key)
      if (prev && prev.bucket !== t.bucket) {
        errors.push(`tier collision on identical test path ${key} (${prev.bucket} vs ${t.bucket})`)
      }
      seenKeys.set(key, t)
    }

    for (const row of inv.releaseEvidence) {
      const matched = activeRust.filter(t => matchesReleaseRow(t, row))
      if (matched.length !== 1) {
        errors.push(
          `release.rs row ${row.package} (${row.target ?? "lib"}) ${row.test} matched ${matched.length} discovered tests`,
        )
        continue
      }
      const tc = matched[0]!
      if (tc.bucket !== "fast" && tc.bucket !== "release-evidence-heavy") {
        errors.push(`release.rs row ${row.package} ${row.test} is excluded from the fast tier (${tc.bucket})`)
      }
      if (row.kind === "Property" && tc.bucket !== "release-evidence-heavy") {
        errors.push(`release.rs ${row.kind} row ${row.package} ${row.test} must be classified release-evidence-heavy`)
      }
    }

    const libBinHeavy = activeRust.filter(
      t => (t.targetKind === "lib" || t.targetKind === "bin") && t.bucket !== "fast",
    )
    if (libBinHeavy.length === 0) {
      errors.push("expected non-empty lib/bin heavy tests; scanner missed lib/bin properties")
    }

    const expectedHeavySubstrings: readonly { readonly pkg: string; readonly kind: RustTargetKind; readonly match: string }[] = [
      { pkg: "norn-cell", kind: "lib", match: "suites::" },
      { pkg: "norn-cli", kind: "bin", match: "" },
      { pkg: "norn-checker", kind: "lib", match: "" },
      { pkg: "norn-kernel", kind: "lib", match: "" },
      { pkg: "norn-cell", kind: "test", match: "vopr::" },
      { pkg: "norn-cell", kind: "test", match: "dpor_cell_interleavings::" },
      { pkg: "norn-cell", kind: "lib", match: "dst_protocols::" },
    ]
    for (const exp of expectedHeavySubstrings) {
      const found = activeRust.some(
        t =>
          t.package === exp.pkg &&
          t.targetKind === exp.kind &&
          t.bucket !== "fast" &&
          (exp.match === "" || t.fullName.includes(exp.match) || t.file.includes(exp.match)),
      )
      if (!found) {
        errors.push(
          `expected heavy test in ${exp.pkg} (${exp.kind}) matching ${JSON.stringify(exp.match)} was not classified heavy`,
        )
      }
    }

    const fastFilter = buildRustNextestFilter(inv, "fast")
    const heavyFilter = buildRustNextestFilter(inv, "heavy")
    if (!fastFilter || !heavyFilter) {
      errors.push("fast and heavy nextest filters must be non-null")
    }
    if (heavyFilter && !heavyFilter.startsWith("not(")) {
      errors.push("heavy nextest filter must be complement not(<fastOnly>) across all targets")
    }

    const tsCounts = {
      authoring: selectTsTestFiles(inv, "authoring").length,
      sdk: selectTsTestFiles(inv, "sdk").length,
      reconcile: selectTsTestFiles(inv, "reconcile").length,
    }
    for (const [label, count] of Object.entries(tsCounts)) {
      if (count === 0) errors.push(`${label} TS must have a test suite`)
    }

    if (opts?.checkWorkflows !== false) {
      const wfErrors = yield* verifyWorkflowParity(root)
      errors.push(...wfErrors)
    }

    return {
      ok: errors.length === 0,
      errors,
      summary: {
        rustPackages: inv.rustPackages.length,
        rustTotal: inv.rustTests.length,
        rustFastOnly: fastOnly.length,
        rustReleaseEvidenceHeavy: releaseHeavy.length,
        rustHeavyOnly: heavyOnly.length,
        rustIgnoredHeavy: ignoredHeavy.length,
        rustLibBinHeavy: libBinHeavy.length,
        ...tsCounts,
      },
    }
  })
}

function formatInventoryTable(inv: WorkspaceTestInventory): string {
  const lines: string[] = [
    "Rust workspace inventory (by package & target kind):",
    "package | lib(fast/heavy) | bin(fast/heavy) | test(fast/heavy) | rel-ev-heavy | ignored",
  ]
  for (const pkg of inv.rustPackages) {
    const rows = inv.rustTests.filter(t => t.package === pkg)
    const count = (kind: RustTargetKind, fast: boolean) =>
      rows.filter(
        t => !t.ignored && t.targetKind === kind && (fast ? t.bucket === "fast" : t.bucket !== "fast"),
      ).length
    const rel = rows.filter(t => !t.ignored && t.bucket === "release-evidence-heavy").length
    const ign = rows.filter(t => t.ignored).length
    lines.push(
      `${pkg} | ${count("lib", true)}/${count("lib", false)} | ${count("bin", true)}/${count("bin", false)} | ${count("test", true)}/${count("test", false)} | ${rel} | ${ign}`,
    )
  }
  const active = inv.rustTests.filter(t => !t.ignored)
  const fastOnly = active.filter(t => t.bucket === "fast").length
  const relHeavy = active.filter(t => t.bucket === "release-evidence-heavy").length
  const heavyOnly = active.filter(t => t.bucket === "heavy").length
  const libBinHeavy = active.filter(
    t => (t.targetKind === "lib" || t.targetKind === "bin") && t.bucket !== "fast",
  ).length
  const ignored = inv.rustTests.filter(t => t.ignored).length
  lines.push("")
  lines.push(
    `Rust totals: total=${inv.rustTests.length} active=${active.length} fastOnly=${fastOnly} releaseEvidenceHeavy=${relHeavy} heavyOnly=${heavyOnly} libBinHeavy=${libBinHeavy} ignored=${ignored}`,
  )
  lines.push(`Unwalked Rust test files: ${inv.unwalkedRustTestFiles.length}`)
  lines.push("")
  for (const pkg of ["authoring", "sdk", "reconcile"] as const) {
    const files = selectTsTestFiles(inv, pkg)
    lines.push(`TS ${pkg}: ${files.length} (${files.join(", ")})`)
  }
  return lines.join("\n")
}

export function runTestTiersCli(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    const cmd = argv[0]
    if (!cmd || cmd === "--help" || cmd === "-h") {
      yield* writeLine(
        "usage: test-tiers.ts <inventory [--json] | rust-filter --tier all|fast|heavy [--packages a,b] | ts-files --package authoring|sdk|reconcile | verify-parity [--no-workflows]>",
      )
      return 0
    }
    if (cmd === "inventory") {
      const inv = yield* scanWorkspaceTests(REPO)
      if (argv.includes("--json")) {
        yield* writeLine(JSON.stringify(inv, null, 2))
      } else {
        yield* writeLine(formatInventoryTable(inv))
      }
      return 0
    }
    if (cmd === "rust-filter") {
      let tierRaw: string | undefined
      let packages: string[] | undefined
      for (let i = 1; i < argv.length; i += 1) {
        if (argv[i] === "--tier" && i + 1 < argv.length) {
          tierRaw = argv[++i]
        } else if (argv[i] === "--packages" && i + 1 < argv.length) {
          packages = argv[++i]!
            .split(",")
            .map(s => s.trim())
            .filter(Boolean)
        }
      }
      const tier = yield* parseTestTier(tierRaw)
      const inv = yield* scanWorkspaceTests(REPO)
      const filter = buildRustNextestFilter(inv, tier, packages)
      if (filter !== null) yield* writeLine(filter)
      return 0
    }
    if (cmd === "ts-files") {
      let pkgRaw: string | undefined
      for (let i = 1; i < argv.length; i += 1) {
        if (argv[i] === "--package" && i + 1 < argv.length) {
          pkgRaw = argv[++i]
        }
      }
      if (pkgRaw !== "authoring" && pkgRaw !== "sdk" && pkgRaw !== "reconcile") {
        return yield* Effect.fail(
          new ScriptError({ message: `ts-files requires --package authoring|sdk|reconcile, got ${JSON.stringify(pkgRaw)}`, exitCode: 2 }),
        )
      }
      const inv = yield* scanWorkspaceTests(REPO)
      for (const file of selectTsTestFiles(inv, pkgRaw)) {
        yield* writeLine(file)
      }
      return 0
    }
    if (cmd === "verify-parity") {
      const report = yield* verifyInventoryAndParity(REPO, {
        checkWorkflows: !argv.includes("--no-workflows"),
      })
      if (!report.ok) {
        for (const err of report.errors) {
          yield* writeLine(`ERROR: ${err}`)
        }
        return 1
      }
      yield* writeLine(`Parity OK: ${JSON.stringify(report.summary)}`)
      return 0
    }
    return yield* Effect.fail(new ScriptError({ message: `unknown subcommand: ${cmd}`, exitCode: 2 }))
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runTestTiersCli(currentProcess().argv.slice(2))))
}
