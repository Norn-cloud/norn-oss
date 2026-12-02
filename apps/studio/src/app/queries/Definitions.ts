import { Command, Query } from "@effect/ui"
import { Effect, Option, Schema } from "effect"
import type { HttpClient } from "effect/http"

import { Scope } from "#domain/Account"
import { CellError, CellRefused, CellUnavailable, NotServed, Undecodable } from "#domain/Cell"
import { Admission, DefinitionKind, DefinitionPage, Installed, StoredDefinition, findingsOf, type DefinitionKind as Kind, type Installed as InstalledType } from "#domain/Definition"
import { cellGetText, cellPostText, plainJson, type Exchange } from "#services/CellJson"

export const DefinitionsTag = Query.Tag("cell/Definitions")

const ListBody = Schema.Struct({
  items: Schema.optionalKey(
    Schema.Array(Schema.Struct({ id: Schema.String, title: Schema.optionalKey(Schema.NullOr(Schema.String)), version: Schema.Number, lifecycle: Schema.optionalKey(Schema.String), updatedAtMs: Schema.optionalKey(Schema.Number) })),
  ),
  cursor: Schema.optionalKey(Schema.NullOr(Schema.String)),
})

const CodeBody = Schema.Struct({ code: Schema.optionalKey(Schema.String), message: Schema.optionalKey(Schema.String) })

const codeOf = (text: string): typeof CodeBody.Type => Option.getOrElse(Schema.decodeUnknownOption(CodeBody)(plainJson(text)), () => ({}))

const failure = ({ status, text }: Exchange, what: string): CellError => {
  const body = codeOf(text)
  if (status === 404) return new NotServed({ what })
  if (body.code !== undefined && status !== 503) return new CellRefused({ status, code: body.code, message: body.message ?? "" })
  return new CellUnavailable({ status })
}

export class ListDefinitions extends Query.Service<ListDefinitions>()("cell/ListDefinitions", {
  args: { scope: Scope, kind: DefinitionKind, cursor: Schema.NullOr(Schema.String) },
  success: DefinitionPage,
  error: CellError,
  staleTime: "30 seconds",
  tags: [DefinitionsTag],
}) {
  static readonly layer = this.toLayer(({ scope, kind, cursor }) =>
    cellGetText(scope, `/v1/definitions:list?${new URLSearchParams({ kind, limit: "50", ...(cursor === null ? {} : { cursor }) }).toString()}`).pipe(
      Effect.flatMap((answer): Effect.Effect<DefinitionPage, CellError> => {
        if (answer.status !== 200) return Effect.fail(failure(answer, `Saved ${kind}s`))
        return Schema.decodeUnknownEffect(ListBody)(plainJson(answer.text)).pipe(
          Effect.map((body) => ({
            items: (body.items ?? []).map((row) => ({ id: row.id, title: row.title ?? "", version: row.version, lifecycle: row.lifecycle ?? "", updatedAtMs: row.updatedAtMs ?? 0 })),
            cursor: body.cursor ?? null,
          })),
          Effect.mapError((issue) => new Undecodable({ what: `The ${kind} list`, issue: String(issue) })),
        )
      }),
    ),
  )
}

export class GetDefinition extends Query.Service<GetDefinition>()("cell/GetDefinition", {
  args: { scope: Scope, id: Schema.String },
  success: Schema.NullOr(StoredDefinition),
  error: CellError,
  staleTime: "30 seconds",
  tags: [DefinitionsTag],
}) {
  static readonly layer = this.toLayer(({ scope, id }) =>
    cellGetText(scope, `/v1/definitions/${encodeURIComponent(id)}`).pipe(
      Effect.flatMap((answer): Effect.Effect<StoredDefinition | null, CellError> => {
        if (answer.status === 404 && codeOf(answer.text).code === "definition.not_found") return Effect.succeed(null)
        if (answer.status !== 200) return Effect.fail(failure(answer, "This definition"))
        return Schema.decodeUnknownEffect(StoredDefinition)(plainJson(answer.text)).pipe(
          Effect.map((stored) => (stored.lifecycle === "retired" ? null : stored)),
          Effect.mapError((issue) => new Undecodable({ what: "The definition", issue: String(issue) })),
        )
      }),
    ),
  )
}

const AdmitBody = Schema.Struct({ admitted: Schema.Boolean, restatement: Schema.optionalKey(Schema.String), restatementSha256: Schema.optionalKey(Schema.String) })

const hex = (bytes: ArrayBuffer): string => Array.from(new Uint8Array(bytes), (byte) => byte.toString(16).padStart(2, "0")).join("")

export const verifiedWords = (text: string | undefined, sha256: string | undefined): Effect.Effect<{ readonly text: string; readonly sha256: string } | null> =>
  text === undefined || sha256 === undefined || !/^[0-9a-f]{64}$/.test(sha256)
    ? Effect.succeed(null)
    : Effect.promise(() => crypto.subtle.digest("SHA-256", new TextEncoder().encode(text))).pipe(Effect.map((digest) => (hex(digest) === sha256 ? { text, sha256 } : null)))

export const admitDefinition = (scope: Scope, kind: Kind, id: string, payload: unknown): Effect.Effect<Admission, CellError, HttpClient.HttpClient> =>
  cellPostText(scope, "/v1/definitions:admit", { kind, id, payload }).pipe(
    Effect.flatMap((answer): Effect.Effect<Admission, CellError> => {
      if (answer.status !== 200) return Effect.fail(failure(answer, "The definition checker"))
      return Schema.decodeUnknownEffect(AdmitBody)(plainJson(answer.text)).pipe(
        Effect.map((body) =>
          body.admitted
            ? Admission.cases.Admitted.make({ restatement: body.restatement ?? null, restatementSha256: body.restatementSha256 ?? null })
            : Admission.cases.Rejected.make({ findings: findingsOf(plainJson(answer.text)) }),
        ),
        Effect.mapError((issue) => new Undecodable({ what: "The admission", issue: String(issue) })),
      )
    }),
  )

export class AdmitDefinition extends Query.Service<AdmitDefinition>()("cell/AdmitDefinition", {
  args: { scope: Scope, kind: DefinitionKind, id: Schema.String, payload: Schema.Unknown },
  success: Admission,
  error: CellError,
  staleTime: "5 minutes",
}) {
  static readonly layer = this.toLayer(({ scope, kind, id, payload }) => admitDefinition(scope, kind, id, payload))
}

const InstalledBody = Schema.Struct({ installed: Schema.Literal(true), id: Schema.String, version: Schema.Number })

export const installedOf = (answer: Exchange): Effect.Effect<InstalledType, CellError> => {
  const body = plainJson(answer.text)
  const saved = Schema.decodeUnknownOption(InstalledBody)(body)
  if (answer.status === 200 && Option.isSome(saved)) return Effect.succeed(Installed.cases.Saved.make({ id: saved.value.id, version: saved.value.version }))
  const code = codeOf(answer.text).code
  if (answer.status === 409 && code === "definition.version_conflict") return Effect.succeed(Installed.cases.Conflict.make({}))
  if (answer.status === 422) return Effect.succeed(Installed.cases.Rejected.make({ findings: findingsOf(body) }))
  return Effect.fail(failure(answer, "The definition route"))
}

export const installDefinition = (scope: Scope, kind: Kind, id: string, payload: unknown, expectedVersion?: number, extra: Readonly<Record<string, unknown>> = {}): Effect.Effect<InstalledType, CellError, HttpClient.HttpClient> =>
  cellPostText(scope, "/v1/definitions:install", { kind, id, payload, ...extra, ...(expectedVersion === undefined ? {} : { expectedVersion }) }).pipe(Effect.flatMap(installedOf))

export const retireDefinition = (scope: Scope, id: string, expectedVersion: number): Effect.Effect<InstalledType, CellError, HttpClient.HttpClient> =>
  cellPostText(scope, `/v1/definitions/${encodeURIComponent(id)}:retire`, { expectedVersion }).pipe(Effect.flatMap(installedOf))


export class RefreshDefinitions extends Command.Service<RefreshDefinitions>()("cell/RefreshDefinitions", {
  invalidates: () => [DefinitionsTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}
