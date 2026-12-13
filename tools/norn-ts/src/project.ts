import { currentProcess } from "./runtime-process.ts"
import { Data, Effect, Schema, Result } from "effect"
import { existsSync, readFileSync } from "./file-system.ts"
import { dirname, isAbsolute, resolve } from "node:path"
import type { Diagnostic } from "./native-compiler.ts"

export interface Project {
  readonly format: "norn-project/1"
  readonly name: string
  readonly sources: readonly string[]
  readonly scope: { readonly orgId: string; readonly environmentId: string }
  readonly dev: { readonly port: number; readonly actor: string; readonly principals?: readonly DevPrincipal[] }
  readonly cell: string
}

export interface DevPrincipal {
  readonly actor: string
  readonly roles: readonly string[]
}

export class ProjectError extends Data.TaggedError("ProjectError")<{ message: string }> {
  readonly diagnostic: Diagnostic
  constructor(readonly code: string, message: string, readonly exitCode: 1 | 2 | 3 = 1) {
    super({ message })
    this.diagnostic = { code, message, construct: "project", start: { line: 1, column: 1 }, end: { line: 1, column: 1 } }
  }
}

const text = Schema.String.check(Schema.makeFilter(value => value.trim().length > 0))
const name = text.check(Schema.isTrimmed())
const inside = text.check(Schema.makeFilter(value =>
  !isAbsolute(value) && !/^[a-z]:/i.test(value) && !value.split(/[\\/]/).includes("..")))
const principal = Schema.Struct({
  actor: name,
  roles: Schema.NonEmptyArray(name).check(Schema.isUnique()),
})
const project = Schema.Struct({
  format: Schema.Literal("norn-project/1"),
  name: text,
  sources: Schema.NonEmptyArray(inside).check(Schema.isUnique()),
  scope: Schema.Struct({ orgId: text, environmentId: text }),
  dev: Schema.Struct({
    port: Schema.Int.check(Schema.isBetween({ minimum: 0, maximum: 65535 })),
    actor: text,
    principals: Schema.optionalKey(Schema.Array(principal).check(Schema.isMaxLength(16))),
  }).check(Schema.makeFilter(({ actor, principals = [] }) => {
    const reserved = new Set([actor, `${actor}+reviewer`, "developer", "reviewer"])
    const names = principals.map(item => item.actor)
    return new Set(names).size === names.length && names.every(id => !reserved.has(id))
  })),
  cell: inside,
})

const decodeProject = (value: unknown) => Effect.mapError(
  Schema.decodeUnknownEffect(project)(value, { onExcessProperty: "error" }),
  () => new ProjectError("cli.project.invalid_manifest", "Invalid norn.json; use norn-project/1 with explicit sources, scope, dev and cell, and remove unknown keys."),
)

export function parseProject(value: unknown): Project {
  return Effect.runSync(decodeProject(value))
}

export function readProject(start = currentProcess().cwd()): { root: string; manifest: Project } {
  return Result.getOrThrowWith(Result.gen(function* () {
    let root = resolve(start)
    while (!existsSync(resolve(root, "norn.json"))) {
      const parent = dirname(root)
      if (parent === root) return yield* Result.fail(new ProjectError("cli.project.not_found", "No norn.json found; run norn init <dir> first."))
      root = parent
    }
    const source = Effect.try({
      try: () => JSON.parse(readFileSync(resolve(root, "norn.json"), "utf8")) as unknown,
      catch: () => new ProjectError("cli.project.invalid_manifest", "Cannot read norn.json; repair its JSON and check file permissions."),
    })
    return { root, manifest: Effect.runSync(Effect.flatMap(source, decodeProject)) }
  }), error => error)
}
