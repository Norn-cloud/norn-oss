import { currentProcess, exit } from "./runtime-process.ts"
import { ValidationError } from "./validation.ts"
import { Result, Data } from "effect"
import { createHash } from "node:crypto"
import { existsSync, lstatSync, readdirSync, readFileSync, realpathSync, statSync, watch, type FSWatcher } from "./file-system.ts"
import { join, relative, resolve, sep } from "node:path"
import { canonicalJson, parseArtifactJson, type Json } from "./canonical.ts"
import type { RetainedDefinitionDoc } from "./native-compiler.ts"
import { artifactId, compilePack, isArtifact, packModules, readArtifacts, type PackResult } from "./pack.ts"
import { TOOL_ROOT } from "./profile.ts"
import { ProjectError, readProject, type Project } from "./project.ts"

export interface CompiledEvent {
  readonly event: "compiled"
  readonly gen: number
  readonly sourceDigest: string
  readonly ok: boolean
  readonly artifacts?: ReadonlyArray<unknown>
  readonly definitions?: ReadonlyArray<unknown>
  readonly sourceMap?: ReadonlyArray<unknown>
  readonly warnings?: ReadonlyArray<unknown>
  readonly diagnostics?: ReadonlyArray<unknown>
}

const posix = (path: string) => path.split(sep).join("/")

/** Resolve `path` with every symlink followed, or return `undefined` if dangling or outside `realRoot`. */
function resolveInsideProject(realRoot: string, path: string): string | undefined {
  let real: string
  const realResult = Result.try(() => realpathSync(path))
  if (Result.isFailure(realResult)) {
    return undefined
  } else { real = realResult.success } // a dangling link resolves nowhere, so not inside the project
  return real === realRoot || real.startsWith(realRoot + sep) ? real : undefined
}

function outside(what: string): ProjectError {
  return new ProjectError("cli.project.invalid_manifest", `${what} does not resolve inside the project; sources must stay inside it.`)
}

interface ResolvedSourceDir {
  readonly logical: string
  readonly real: string
}

/** The manifest's source directories that exist; one that resolves outside the project refuses. */
function sourceDirs(root: string, manifest: Project, realRoot: string = realpathSync(root)): ResolvedSourceDir[] {
  return Result.getOrThrowWith(Result.gen(function* () {
    const dirs: ResolvedSourceDir[] = []
    for (const source of manifest.sources) {
      const logical = resolve(root, source)
      if (!existsSync(logical)) continue
      const real = resolveInsideProject(realRoot, logical)
      if (real === undefined) return yield* Result.fail(outside(`source ${posix(relative(root, logical))}`))
      if (statSync(real).isDirectory()) dirs.push({ logical, real })
    }
    return dirs
  }), error => error)
}

interface ResolvedProjectModule {
  readonly logical: string
  readonly logicalRel: string
  readonly real: string
}

/**
 * The modules compiled as one set: each source directory's top-level `*.ts`.
 * A module that is a symlink is compiled only if it resolves once inside the
 * project, and every resolved target must be unique so two logical modules
 * never alias the same file.
 */
function projectModules(root: string, dirs: readonly ResolvedSourceDir[], realRoot: string): ResolvedProjectModule[] {
  return Result.getOrThrowWith(Result.gen(function* () {
    const seen = new Map<string, string>()
    const modules: ResolvedProjectModule[] = []
    for (const dir of dirs) {
      for (const candidate of packModules(dir.real)) {
        const entry = relative(dir.real, candidate)
        const logical = join(dir.logical, entry)
        const logicalRel = posix(relative(root, logical))
        const real = resolveInsideProject(realRoot, candidate)
        if (real === undefined) return yield* Result.fail(outside(`module ${logicalRel}`))
        const prior = seen.get(real)
        if (prior !== undefined) {
          return yield* Result.fail(new ProjectError(
            "cli.project.invalid_manifest",
            `modules ${prior} and ${logicalRel} resolve to the same file (${posix(relative(realRoot, real))}); remove the duplicate alias.`,
          ))
        }
        seen.set(real, logicalRel)
        modules.push({ logical, logicalRel, real })
      }
    }
    return modules
  }), error => error)
}

function sourceFiles(root: string, dirs: readonly ResolvedSourceDir[], realRoot: string): Map<string, string> {
  const files = new Map<string, string>()
  for (const module of projectModules(root, dirs, realRoot)) {
    files.set(module.logicalRel, module.real)
  }
  // Below the top level, symlinks are never followed (no cycle, nothing
  // outside the project), and each validated canonical directory is read once.
  const visited = new Set<string>()
  const walk = (realDir: string, logicalDir: string) => {
    if (visited.has(realDir)) return
    visited.add(realDir)
    for (const entry of readdirSync(realDir).sort()) {
      const realPath = join(realDir, entry)
      const logicalPath = join(logicalDir, entry)
      const kind = lstatSync(realPath)
      if (kind.isDirectory()) walk(realPath, logicalPath)
      else if (kind.isFile() && (entry.endsWith(".ts") || entry.endsWith(".json"))) {
        const rel = posix(relative(root, logicalPath))
        if (!files.has(rel)) files.set(rel, realPath)
      }
    }
  }
  for (const dir of dirs) walk(dir.real, dir.logical)
  return files
}

/**
 * SHA-256 over the sorted (project-relative path, bytes) pairs of every `*.ts`
 * file under `sources` and of every compiled module, a symlinked one included
 * (its bytes are its target's).
 */
export function sourceDigest(root: string, manifest: Project): string {
  const realRoot = realpathSync(root)
  const dirs = sourceDirs(root, manifest, realRoot)
  const files = sourceFiles(root, dirs, realRoot)
  const hash = createHash("sha256")
  for (const rel of [...files.keys()].sort()) {
    const bytes = readFileSync(files.get(rel)!)
    hash.update(`${rel}\0${bytes.length}\0`).update(bytes)
  }
  return hash.digest("hex")
}

const RETAINED_KINDS: ReadonlySet<string> = new Set(["approval", "question", "dashboard"])

/** A retained definition a JSON source declares. */
export interface SourceDefinitionDoc {
  readonly kind: "approval" | "question" | "dashboard"
  readonly id: string
  readonly payload: Json
}

/** A JSON source that names a retained kind but is not a definition of it. */
class DefinitionSourceError extends Data.TaggedError("DefinitionSourceError")<{ message: string }> {
  constructor(readonly construct: string, message: string) { super({ message }) }
}

/**
 * Top-level `*.json` files in each source directory, checked for project
 * confinement before reading and parsed once for both pre-compiled artifact
 * envelopes and retained definitions (`{ kind, id, payload }`, kind
 * `approval`, `question` or `dashboard`). A document whose `kind` is a
 * retained kind but whose `id` or `payload` is malformed, or whose `id`
 * another JSON source declares, throws `DefinitionSourceError`: a gate the
 * author declared is never silently dropped.
 */
function projectJsonSources(
  root: string,
  dirs: readonly ResolvedSourceDir[],
  realRoot: string,
): { readonly artifacts: Json[]; readonly definitions: SourceDefinitionDoc[] } {
  return Result.getOrThrowWith(Result.gen(function* () {
    const artifacts: Json[] = []
    const definitions: SourceDefinitionDoc[] = []
    const seen = new Set<string>()
    for (const dir of dirs) {
      for (const entry of readdirSync(dir.real).filter((f) => f.endsWith(".json")).sort()) {
        const logicalFile = join(dir.logical, entry)
        const path = posix(relative(root, logicalFile))
        const realFile = resolveInsideProject(realRoot, join(dir.real, entry))
        if (realFile === undefined) return yield* Result.fail(outside(`artifact ${path}`))
        if (!statSync(realFile).isFile()) continue
        let inexact: string | undefined
        const value: unknown = parseArtifactJson(readFileSync(realFile, "utf8"), (source) => { inexact ??= source })
        if (isArtifact(value)) artifacts.push(value)
        if (typeof value !== "object" || value === null || Array.isArray(value)) continue
        const doc = value as { readonly kind?: unknown; readonly id?: unknown; readonly payload?: unknown }
        if (typeof doc.kind !== "string" || !RETAINED_KINDS.has(doc.kind)) continue
        if (inexact !== undefined) {
          return yield* Result.fail(new DefinitionSourceError(path, `${path} writes the number ${inexact}, which JSON cannot carry exactly: write an integer such as 1000, or the exact decimal as text, such as "1000.10"`))
        }
        if (typeof doc.id !== "string" || doc.id === "" || typeof doc.payload !== "object" || doc.payload === null || Array.isArray(doc.payload)) {
          return yield* Result.fail(new DefinitionSourceError(path, `${path} declares ${doc.kind === "approval" ? "an" : "a"} ${doc.kind} that is not { kind, id, payload } with a non-empty id and an object payload`))
        }
        if (seen.has(doc.id)) return yield* Result.fail(new DefinitionSourceError(doc.id, `definition ${doc.id} is declared by more than one JSON source`))
        seen.add(doc.id)
        definitions.push({ kind: doc.kind as SourceDefinitionDoc["kind"], id: doc.id, payload: doc.payload as Json })
      }
    }
    return { artifacts, definitions }
  }), error => error)
}

/**
 * The cell-owned `norn.` types a mapping needs (the link claims and source
 * evidence the cell writes for every mapped row). A hosted tenant's base
 * provides them; a project that declares a mapping and none of them gets the
 * registry's copies, as `norn init --template three-systems` copies them.
 */
const CELL_OWNED = ["norn.ObservedLinkClaim.entity", "norn.SourceDocument.interface", "norn.SourceEvidence.interface"] as const
const CELL_OWNED_DIR = resolve(TOOL_ROOT, "..", "..", "registry", "core", "artifacts")

function cellOwned(artifacts: ReadonlyArray<Json>): Json[] {
  const kinds = artifacts.map((artifact) => (artifact as { readonly kind?: unknown }).kind)
  if (!kinds.includes("mapping")) return []
  const declared = new Set(artifacts.map(artifactId))
  if (CELL_OWNED.some((id) => declared.has(id))) return []
  return CELL_OWNED.flatMap((id) => readArtifacts(join(CELL_OWNED_DIR, `${id}.json`)).map(({ artifact }) => artifact))
}

const trusted = (id: string) => id.startsWith("core.") || id.startsWith("std.")
const TRUSTED_BASE_LIST = resolve(CELL_OWNED_DIR, "..", "trusted-base.json")
const trustedIndexes = new Map<string, ReadonlyMap<string, Json>>()

function trustedBase(dir: string): ReadonlyMap<string, Json> {
  const cached = trustedIndexes.get(dir)
  if (cached) return cached
  const listed = (JSON.parse(readFileSync(TRUSTED_BASE_LIST, "utf8")) as { readonly artifactIds: ReadonlyArray<string> }).artifactIds
  const index = new Map<string, Json>()
  for (const id of listed) {
    const l1 = join(dir, `${id}.json`)
    const file = dir === CELL_OWNED_DIR && !existsSync(l1)
      ? resolve(dir, "../../packs/rea/artifacts", `${id}.json`)
      : l1
    if (!existsSync(file)) continue
    for (const { artifact } of readArtifacts(file)) if (artifactId(artifact) === id) index.set(id, artifact)
  }
  trustedIndexes.set(dir, index)
  return index
}

function dependencies(artifact: Json): Array<{ readonly id: string; readonly version: unknown }> {
  const declared = (artifact as { readonly dependencies?: unknown }).dependencies
  if (!Array.isArray(declared)) return []
  return declared.flatMap((dependency) => {
    const id = (dependency as { readonly artifactId?: unknown }).artifactId
    return typeof id === "string" ? [{ id, version: (dependency as { readonly version?: unknown }).version }] : []
  })
}

export function pinnedBase(artifacts: ReadonlyArray<Json>, dir: string = CELL_OWNED_DIR): Json[] {
  const index = trustedBase(dir)
  const declared = new Set(artifacts.map(artifactId))
  const pinned = new Map<string, Json>()
  const pending = [...artifacts]
  for (let artifact = pending.shift(); artifact !== undefined; artifact = pending.shift()) {
    for (const { id, version } of dependencies(artifact)) {
      if (!trusted(id) || declared.has(id) || pinned.has(id)) continue
      const base = index.get(id)
      if (base === undefined || typeof version !== "string" || version !== (base as { readonly version?: unknown }).version) continue
      pinned.set(id, base)
      pending.push(base)
    }
  }
  return [...pinned.keys()].sort().map((id) => pinned.get(id)!)
}

function devBase(base: ReadonlyArray<Json>, artifacts: ReadonlyArray<Json>): Json[] {
  const declared = new Set(base.map(artifactId))
  return [...base, ...pinnedBase(artifacts).filter((artifact) => !declared.has(artifactId(artifact)))]
}

export function untrustedBase(artifacts: ReadonlyArray<Json>, dir: string = CELL_OWNED_DIR): string | undefined {
  const index = trustedBase(dir)
  for (const artifact of artifacts) {
    const id = artifactId(artifact)
    if (!trusted(id)) continue
    const base = index.get(id)
    if (base === undefined) return `${id} is in the trusted core/std namespace but not in the host's trusted base`
    if (canonicalJson(base) !== canonicalJson(artifact)) return `${id} differs from the trusted base copy`
  }
  return undefined
}

/**
 * The project compiled as one pack: `norn dev`, `norn check <project>` and
 * `norn explain` all compile through here, so each reads the same sources:
 * the top-level modules, the top-level JSON artifacts and retained
 * definitions, and the cell-owned types a mapping needs.
 */
export function compileProjectPack(root: string, manifest: Project, options: { readonly forbidUnsafeZen?: boolean } = {}): PackResult {
  return projectPack(root, manifest, options).pack
}

/** Why a hosted command (`norn plan`, `apply`, `check`) leaves a source question or dashboard out. */
export const HOSTED_READS_REASON = "hosted cells install questions and dashboards only through the definitions API (POST /v1/definitions:install), not from sources"

/** A source question or dashboard a hosted command leaves out, and why. */
export interface OmittedDefinition {
  readonly kind: string
  readonly id: string
  readonly reason: string
}

export function loadProjectPack(root: string, manifest: Project, options: { readonly forbidUnsafeZen?: boolean } = {}): { readonly pack: PackResult; readonly omitted: OmittedDefinition[] } {
  const { pack, reads } = projectPack(root, manifest, options)
  return { pack, omitted: reads.map((definition) => ({ kind: definition.kind, id: definition.id, reason: HOSTED_READS_REASON })) }
}

/** One line per omitted definition, for a hosted command's text output. */
export function omittedLines(omitted: ReadonlyArray<OmittedDefinition>): string[] {
  return omitted.map((definition) => `note: ${definition.kind} ${definition.id} is not sent: ${definition.reason}`)
}

function projectPack(root: string, manifest: Project, options: { readonly forbidUnsafeZen?: boolean; readonly dev?: boolean }): { readonly pack: PackResult; readonly reads: SourceDefinitionDoc[] } {
  return Result.getOrThrowWith(Result.gen(function* () {
    const realRoot = realpathSync(root)
    const dirs = sourceDirs(root, manifest, realRoot)
    const modules = projectModules(root, dirs, realRoot)
    // Every module was resolved once and verified inside `realRoot` with unique
    // canonical targets; pass those exact canonical paths to native `norn`
    // (which refuses symlinks with O_NOFOLLOW) while preserving each logical
    // project-relative path for provenance.
    const moduleSourcePaths = new Map<string, string>(
      modules.map(({ logicalRel, real }) => [real, logicalRel]),
    )
    const pack = compilePack(realRoot, {
      modules: modules.map(({ real }) => real),
      moduleSourcePaths,
      scope: { orgId: manifest.scope.orgId, environmentId: manifest.scope.environmentId },
      root: realRoot,
      includeQuestions: options.dev ?? false,
      ...(options.forbidUnsafeZen !== undefined ? { forbidUnsafeZen: options.forbidUnsafeZen } : {}),
    })
    if (!pack.ok) return { pack, reads: [] }
    const refused = (construct: string, message: string): { readonly pack: PackResult; readonly reads: SourceDefinitionDoc[] } =>
      ({ pack: { ok: false, profile: pack.profile, failures: [{ file: ".", diagnostics: [{ code: "NORN-FLOW-LITERAL", start: { line: 1, column: 1 }, end: { line: 1, column: 1 }, construct, message }] }] }, reads: [] })
    const jsonSources = Result.try(() => projectJsonSources(root, dirs, realRoot))
    if (Result.isFailure(jsonSources)) {
      const error = jsonSources.failure
      if (error instanceof DefinitionSourceError) return refused(error.construct, error.message)
      return yield* Result.fail(error)
    }
    const { artifacts: files, definitions } = jsonSources.success
    if (options.dev) {
      const ids = new Set(definitions.map((definition) => definition.id))
      for (const { file, payload } of pack.questions) {
        const id = (payload as { readonly name?: unknown }).name
        if (typeof id !== "string" || id === "") return refused(file, `${file}: a lowered question has no name`)
        if (ids.has(id)) return refused(id, `question ${id} is declared by more than one source`)
        ids.add(id)
        definitions.push({ kind: "question", id, payload })
      }
      const conflict = untrustedBase([...files, ...pack.artifacts])
      if (conflict !== undefined) return refused("trusted base", conflict)
    }
    const owned = cellOwned([...files, ...pack.artifacts])
    const sources = new Map(pack.sources)
    for (const artifact of files) {
      const id = artifactId(artifact)
      if (sources.has(id)) return refused(id, `artifact ${id} is declared by a JSON source and by ${sources.get(id)}`)
      sources.set(id, "json")
    }
    for (const artifact of owned) sources.set(artifactId(artifact), "registry/core")
    const ids = new Set(pack.retained.map((definition) => definition.id))
    const duplicate = definitions.find((definition) => ids.has(definition.id))
    if (duplicate) return refused(duplicate.id, `definition ${duplicate.id} is declared by a JSON source and by a module`)
    // Approvals ride the set wherever it is applied; questions and dashboards are
    // the dev host's to install once it serves (`reads`).
    const approvals = definitions.filter((definition): definition is RetainedDefinitionDoc => definition.kind === "approval")
    return {
      pack: { ...pack, artifacts: [...owned, ...files, ...pack.artifacts], ...(options.dev ? { baseArtifacts: devBase(pack.baseArtifacts, [...files, ...pack.artifacts]) } : {}), sources, retained: [...pack.retained, ...approvals] },
      reads: definitions.filter((definition) => definition.kind !== "approval"),
    }
  }), error => error)
}

/** Shared project-vs-pack loader used by `norn check`, `norn compile`, `norn codegen`, and `norn plan|apply`. */
export function compileInputPack(input: string, options: InputPackOptions = {}): PackResult {
  return loadInputPack(input, options).pack
}

/** Where `compileInputPack` and `loadInputPack` read a pack from, and as which scope. */
export interface InputPackOptions {
  readonly scope?: { readonly orgId: string; readonly environmentId: string }
  readonly overrideProjectScope?: boolean
  readonly forbidUnsafeZen?: boolean
}

/**
 * `compileInputPack` for a hosted command (`norn plan`, `apply`, `check`), with
 * a project's source questions and dashboards it leaves out (`loadProjectPack`).
 * A pack that is not a project has none.
 */
export function loadInputPack(input: string, options: InputPackOptions = {}): { readonly pack: PackResult; readonly omitted: OmittedDefinition[] } {
  return Result.getOrThrowWith(Result.gen(function* () {
    const full = resolve(input)
    const stat = statSync(full)
    const unsafe = options.forbidUnsafeZen !== undefined ? { forbidUnsafeZen: options.forbidUnsafeZen } : {}
    if (stat.isDirectory() && existsSync(join(full, "norn.json"))) {
      const { root, manifest } = readProject(full)
      const effective = options.overrideProjectScope && options.scope ? { ...manifest, scope: options.scope } : manifest
      return loadProjectPack(root, effective, unsafe)
    }
    if (!options.scope) return yield* Result.fail(new ValidationError("--org and --env are required"))
    return {
      pack: compilePack(full, { scope: options.scope, root: currentProcess().cwd(), ...unsafe, ...(stat.isFile() ? { modules: [full] } : {}) }),
      omitted: [],
    }
  }), error => error)
}

/** Compile every top-level module of every source directory as one set. */
export function compileProject(root: string, manifest: Project, gen: number): CompiledEvent {
  const digest = sourceDigest(root, manifest)
  const { pack, reads } = projectPack(root, manifest, { dev: true })
  if (!pack.ok) {
    const diagnostics = pack.failures.flatMap((failure) => failure.diagnostics.map((diagnostic) => ({
      ...diagnostic,
      source: { file: failure.file, line: diagnostic.start.line, column: diagnostic.start.column },
    })))
    return { event: "compiled", gen, sourceDigest: digest, ok: false, diagnostics }
  }
  return {
    event: "compiled", gen, sourceDigest: digest, ok: true,
    artifacts: [...pack.baseArtifacts, ...pack.artifacts], definitions: [...pack.retained, ...reads], sourceMap: pack.sourceMap, warnings: pack.warnings,
  }
}

function emit(event: unknown): void {
  currentProcess().stdout.write(`${JSON.stringify(event)}\n`)
}

function option(args: readonly string[], name: string): string | undefined {
  const index = args.indexOf(name)
  const value = index < 0 ? undefined : args[index + 1]
  return value === undefined || value.startsWith("--") ? undefined : value
}

export function main(args: readonly string[]): void {
  let project: { root: string; manifest: Project }
  const projectResult = Result.try(() => readProject(option(args, "--project") ?? currentProcess().cwd()))
  if (Result.isFailure(projectResult)) {
    const error = projectResult.failure
    emit({ event: "fatal", diagnostic: error instanceof ProjectError ? error.diagnostic : { code: "cli.project.io", message: String(error) } })
    exit(3)
  } else { project = projectResult.success }
  const { root, manifest } = project
  let gen = 0
  const compile = () => {
    gen += 1
    const operationResult = Result.try(() => { emit(compileProject(root, manifest, gen)) })
    if (Result.isFailure(operationResult)) {
      const error = operationResult.failure
      // The digest can fail for the same reason the compile did; the worker survives either.
      const digest = Result.getOrElse(Result.try(() => sourceDigest(root, manifest)), () => "")
      emit({ event: "compiled", gen, sourceDigest: digest, ok: false,
        diagnostics: [error instanceof ProjectError ? error.diagnostic
          : { code: "cli.compile.internal", message: `The compiler failed on this source: ${String(error)}` }] })
    }
  }
  compile()
  if (args.includes("--once")) return
  // One batch per burst of saves: editors write several events per save.
  let timer: ReturnType<typeof setTimeout> | undefined
  const changed = () => {
    if (timer) clearTimeout(timer)
    timer = setTimeout(compile, 50)
  }
  // A source that resolves outside the project is reported by each compile, never watched.
  const dirs = Result.getOrElse(Result.try(() => sourceDirs(root, manifest)), () => [])
  const watchers: FSWatcher[] = []
  for (const dir of dirs) {
    const watcher = watch(dir.real, { recursive: true }, changed)
    watcher.on("error", () => { /* watched dir disappeared; next compile reports it */ })
    watchers.push(watcher)
  }
  // The host holds our stdin open for its lifetime: end of input means it is gone.
  currentProcess().stdin.on("end", () => {
    if (timer) clearTimeout(timer)
    for (const watcher of watchers) watcher.close()
    exit(0)
  })
  currentProcess().stdin.resume()
}

if (import.meta.main) main(currentProcess().argv.slice(2))
