import { Schema } from "effect"

export const Scope = Schema.Struct({ orgId: Schema.String, environmentId: Schema.String })
export type Scope = typeof Scope.Type

export const Account = Schema.Struct({
  user: Schema.Struct({ id: Schema.String, name: Schema.String, email: Schema.String }),
  organization: Schema.NullOr(Schema.Struct({ id: Schema.String, name: Schema.String, role: Schema.String })),
  local: Schema.optionalKey(Schema.Struct({ current: Schema.String, accounts: Schema.Array(Schema.Struct({ as: Schema.String, label: Schema.String })) })),
  environmentId: Schema.optional(Schema.NullOr(Schema.String)),
})
export type Account = typeof Account.Type

export const Session = Schema.TaggedUnion({
  SignedOut: {},
  SignedIn: { account: Account },
})
export type Session = typeof Session.Type

export const scopeOf = (account: Account): Scope | null => {
  const environmentId = account.environmentId ?? null
  return account.organization === null || environmentId === null ? null : { orgId: account.organization.id, environmentId }
}

export const scopeKey = (scope: Scope): string => `${scope.orgId}:${scope.environmentId}`

export class SessionUnavailable extends Schema.TaggedError<SessionUnavailable>()("SessionUnavailable", {
  status: Schema.Number,
}) {}
