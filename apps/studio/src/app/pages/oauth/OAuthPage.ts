import { Command, Component, Head, Query, UiSchema, type View } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Effect, Option, Schema } from "effect"
import { HttpClient, HttpClientRequest } from "effect/http"
import { AsyncResult } from "effect/reactivity"

import { EXPECTED_ORG_HEADER } from "#services/NornHost"
import { Button, Card, ReadWaiting, TextInput } from "#ui"

const CONSENT_APPROVAL_HEADER = "x-norn-consent-approval"

export const signedQuery = (search: string): string | undefined => {
  const params = new URLSearchParams(search)
  if (!params.has("sig")) return undefined
  const signed = new Set(params.getAll("ba_param"))
  if (signed.size === 0) return undefined
  const kept = new URLSearchParams()
  for (const [key, value] of params) {
    if (key === "sig" || key === "ba_param" || signed.has(key)) kept.append(key, value)
  }
  return kept.toString()
}

const UrlBody = Schema.Struct({ url: Schema.optionalKey(Schema.String), message: Schema.optionalKey(Schema.String) })

export const nextUrl = (body: unknown, origin: string): string | null => {
  const decoded = Schema.decodeUnknownOption(UrlBody)(body)
  if (decoded._tag === "None") return null
  const raw = decoded.value.url?.trim() ?? ""
  if (raw === "") return null
  try {
    const next = new URL(raw, origin)
    if (next.protocol === "https:") return next.href
    if (next.protocol === "http:" && (next.origin === origin || next.hostname === "localhost" || next.hostname === "127.0.0.1" || next.hostname === "[::1]")) {
      return next.href
    }
    return null
  } catch {
    return null
  }
}

const errorMessage = (body: unknown, fallback: string): string => {
  const decoded = Schema.decodeUnknownOption(UrlBody)(body)
  if (decoded._tag === "Some" && decoded.value.message !== undefined && decoded.value.message !== "") return decoded.value.message
  return fallback
}

const hostOf = (value: string | null | undefined): string | null => {
  if (value === null || value === undefined || value === "") return null
  try {
    return new URL(value).host
  } catch {
    return null
  }
}

const OAuthFrame = <M, C extends View.Children<M>>(h: Html.H<M>, options: { readonly title: string; readonly description: string; readonly children: C }) =>
  h.main.class("flex min-h-svh items-center justify-center bg-canvas p-4").children(
    h.div.class("flex w-full max-w-sm flex-col gap-6").children(
      h.div.class("flex items-center gap-2 text-body text-foreground").children(
        h.span.class("flex size-8 items-center justify-center rounded-(--radius-row) bg-primary text-meta text-primary-foreground").children("N"),
        "Norn",
      ),
      Card(h).children(
        h.div.class("flex flex-col gap-1.5 border-b border-line p-5").children(
          h.h1.class("text-heading text-foreground").children(options.title),
          h.p.class("text-body text-muted-foreground").children(options.description),
        ),
        h.div.class("flex flex-col gap-4 p-5").children(options.children),
      ),
    ),
  )

export const OAuthSignInMessage = UiSchema.TaggedEnum({
  UpdatedEmail: { value: Schema.String },
  UpdatedPassword: { value: Schema.String },
  Submitted: {},
  Succeeded: { url: Schema.String },
  Failed: { message: Schema.String },
})

export class SubmitOAuthSignIn extends Command.Service<SubmitOAuthSignIn>()("oauth/SubmitOAuthSignIn", {
  args: { email: Schema.String, password: Schema.String, query: Schema.String },
  success: OAuthSignInMessage,
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const http = yield* HttpClient.HttpClient
      return ({ email, password, query }) =>
        HttpClientRequest.post("/api/auth/sign-in/email").pipe(
          HttpClientRequest.setHeader("accept", "application/json"),
          HttpClientRequest.bodyJsonUnsafe({ email, password, oauth_query: query }),
          http.execute,
          Effect.flatMap((response) =>
            response.json.pipe(
              Effect.orElseSucceed((): unknown => null),
              Effect.map((body) => {
                const origin = typeof window === "undefined" ? "http://localhost" : window.location.origin
                if (response.status >= 200 && response.status < 300) {
                  const next = nextUrl(body, origin)
                  if (next !== null) {
                    if (typeof window !== "undefined") window.location.assign(next)
                    return OAuthSignInMessage.Succeeded({ url: next })
                  }
                  return OAuthSignInMessage.Failed({ message: "Signed in, but the connection could not continue. Start it again from your assistant." })
                }
                if (response.status === 429) return OAuthSignInMessage.Failed({ message: "Too many attempts. Wait a few minutes and try again." })
                return OAuthSignInMessage.Failed({ message: errorMessage(body, "Sign-in failed.") })
              }),
            ),
          ),
          Effect.orElseSucceed(() => OAuthSignInMessage.Failed({ message: "The sign-in service did not answer. Try again." })),
        )
    }),
  )
}

export const OAuthSignInPageNoDeps = Html.component({
  name: "OAuthSignInPage",
  props: Schema.Struct({ search: Schema.String }),
  model: Schema.Struct({ email: Schema.String, password: Schema.String, pending: Schema.Boolean, failure: Schema.NullOr(Schema.String) }),
  message: OAuthSignInMessage,
}).make({
  init: () => ({ email: "", password: "", pending: false, failure: null }),
  update: ($, message) =>
    OAuthSignInMessage.match(message, {
      UpdatedEmail: ({ value }) => $.evolve({ email: value }),
      UpdatedPassword: ({ value }) => $.evolve({ password: value }),
      Submitted: () => {
        const query = signedQuery($.props.search)
        if (query === undefined) return $.model
        return $.evolve({ pending: true, failure: null }).run(SubmitOAuthSignIn.make({ email: $.model.email, password: $.model.password, query }))
      },
      Succeeded: () => $.evolve({ pending: false }),
      Failed: ({ message: failure }) => $.evolve({ pending: false, failure }),
    }),
  head: () => [Head.title("Sign in to connect assistant")],
  view: (h, model) => {
    const query = signedQuery(h.props.search)
    if (query === undefined) {
      return OAuthFrame(h, { title: "Link expired", description: "Start connecting Norn again from your assistant.", children: [] })
    }
    return OAuthFrame(h, {
      title: "Sign in to Norn",
      description: "Your assistant asked to connect to Norn. Sign in with your Studio account to continue.",
      children: [
        h.form.class("flex flex-col gap-4").on("submit", OAuthSignInMessage.Submitted()).children(
          TextInput(h, { label: "Email", value: model.email, onInput: (value) => OAuthSignInMessage.UpdatedEmail({ value }), disabled: model.pending }),
          h.label.class("grid min-w-0 gap-1.5 text-body").children(
            h.span.class("text-meta text-muted-foreground").children("Password"),
            h.input
              .attr("type", "password")
              .attr("autocomplete", "current-password")
              .class("h-9 w-full min-w-0 rounded-(--radius-search) border border-input bg-background px-3 text-body text-foreground shadow-control outline-none focus-visible:outline-2 focus-visible:outline-ring")
              .disabled(model.pending)
              .value(model.password)
              .on("input", ({ value }) => OAuthSignInMessage.UpdatedPassword({ value })),
          ),
          model.failure === null ? null : h.p.attr("role", "alert").class("text-body text-destructive-text").children(model.failure),
          Button(h, { onPress: OAuthSignInMessage.Submitted(), variant: "primary", submit: true, busy: model.pending }).class("w-full").children(model.pending ? "Signing in…" : "Sign in"),
        ),
      ],
    })
  },
})

export const OAuthSignInPage = OAuthSignInPageNoDeps.pipe(Component.provide([SubmitOAuthSignIn.layer]))

const ConsentContext = Schema.Struct({
  requesterName: Schema.String,
  requesterSite: Schema.NullOr(Schema.String),
  userEmail: Schema.NullOr(Schema.String),
  organizationId: Schema.NullOr(Schema.String),
  organizationName: Schema.NullOr(Schema.String),
  approvalToken: Schema.NullOr(Schema.String),
  error: Schema.NullOr(Schema.String),
})
type ConsentContext = typeof ConsentContext.Type

const PublicClientBody = Schema.Struct({ client_name: Schema.optionalKey(Schema.String), client_uri: Schema.optionalKey(Schema.String) })
const ContextBody = Schema.Struct({
  user: Schema.Struct({ email: Schema.String }),
  organization: Schema.NullOr(Schema.Struct({ id: Schema.String, name: Schema.String })),
  approvalToken: Schema.NullOr(Schema.String),
})

const ConsentTag = Query.Tag("oauth/Consent")

export class GetConsentContext extends Query.Service<GetConsentContext>()("oauth/GetConsentContext", {
  args: { clientId: Schema.String, query: Schema.String },
  success: ConsentContext,
  error: Schema.Never,
  staleTime: "0 seconds",
  tags: [ConsentTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const http = yield* HttpClient.HttpClient
      return ({ clientId, query }) =>
        Effect.gen(function* () {
          const client = yield* HttpClientRequest.get(`/api/auth/oauth2/public-client?${new URLSearchParams({ client_id: clientId }).toString()}`).pipe(
            HttpClientRequest.setHeader("accept", "application/json"),
            http.execute,
            Effect.flatMap((response) => (response.status >= 200 && response.status < 300 ? response.json : Effect.succeed(null))),
            Effect.map((body) => Option.getOrNull(Schema.decodeUnknownOption(PublicClientBody)(body))),
            Effect.orElseSucceed(() => null),
          )
          const requesterName = client?.client_name !== undefined && client.client_name.trim() !== "" ? client.client_name : "An unnamed application"
          const requesterSite = hostOf(client?.client_uri)
          return yield* HttpClientRequest.post("/api/oauth/consent-context").pipe(
            HttpClientRequest.setHeader("accept", "application/json"),
            HttpClientRequest.bodyJsonUnsafe({ oauth_query: query }),
            http.execute,
            Effect.flatMap((response) =>
              response.json.pipe(
                Effect.orElseSucceed((): unknown => null),
                Effect.map((body): ConsentContext => {
                  if (response.status < 200 || response.status >= 300) {
                    return {
                      requesterName,
                      requesterSite,
                      userEmail: null,
                      organizationId: null,
                      organizationName: null,
                      approvalToken: null,
                      error: errorMessage(body, `Could not check your active workspace (${response.status}).`),
                    }
                  }
                  const decoded = Schema.decodeUnknownOption(ContextBody)(body)
                  if (decoded._tag === "None") {
                    return {
                      requesterName,
                      requesterSite,
                      userEmail: null,
                      organizationId: null,
                      organizationName: null,
                      approvalToken: null,
                      error: "Could not read your active workspace from Studio.",
                    }
                  }
                  const token = decoded.value.approvalToken !== null && decoded.value.approvalToken !== "" ? decoded.value.approvalToken : null
                  return {
                    requesterName,
                    requesterSite,
                    userEmail: decoded.value.user.email,
                    organizationId: decoded.value.organization?.id ?? null,
                    organizationName: decoded.value.organization?.name ?? null,
                    approvalToken: token,
                    error: null,
                  }
                }),
              ),
            ),
            Effect.orElseSucceed(
              (): ConsentContext => ({
                requesterName,
                requesterSite,
                userEmail: null,
                organizationId: null,
                organizationName: null,
                approvalToken: null,
                error: "Could not reach Studio to check your active workspace.",
              }),
            ),
          )
        })
    }),
  )
}

export class RetryConsentContext extends Command.Service<RetryConsentContext>()("oauth/RetryConsentContext", {
  invalidates: () => [ConsentTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}

export const OAuthConsentMessage = UiSchema.TaggedEnum({
  ClickedDecide: { accept: Schema.Boolean },
  ClickedRetry: {},
  Succeeded: { url: Schema.String },
  Failed: { message: Schema.String },
})

export class SubmitOAuthConsent extends Command.Service<SubmitOAuthConsent>()("oauth/SubmitOAuthConsent", {
  args: { accept: Schema.Boolean, query: Schema.String, organizationId: Schema.NullOr(Schema.String), approvalToken: Schema.NullOr(Schema.String) },
  success: OAuthConsentMessage,
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const http = yield* HttpClient.HttpClient
      return ({ accept, query, organizationId, approvalToken }) => {
        const base = HttpClientRequest.post("/api/auth/oauth2/consent").pipe(
          HttpClientRequest.setHeader("accept", "application/json"),
          HttpClientRequest.bodyJsonUnsafe({ accept, oauth_query: query }),
        )
        const request =
          accept && organizationId !== null && approvalToken !== null
            ? base.pipe(HttpClientRequest.setHeader(EXPECTED_ORG_HEADER, organizationId), HttpClientRequest.setHeader(CONSENT_APPROVAL_HEADER, approvalToken))
            : base
        return http.execute(request).pipe(
          Effect.flatMap((response) =>
            response.json.pipe(
              Effect.orElseSucceed((): unknown => null),
              Effect.map((body) => {
                const origin = typeof window === "undefined" ? "http://localhost" : window.location.origin
                if (response.status >= 200 && response.status < 300) {
                  const next = nextUrl(body, origin)
                  if (next !== null) {
                    if (typeof window !== "undefined") window.location.assign(next)
                    return OAuthConsentMessage.Succeeded({ url: next })
                  }
                }
                return OAuthConsentMessage.Failed({ message: errorMessage(body, "The decision was not recorded. Start connecting again from your assistant.") })
              }),
            ),
          ),
          Effect.orElseSucceed(() => OAuthConsentMessage.Failed({ message: "The decision was not recorded. Start connecting again from your assistant." })),
        )
      }
    }),
  )
}

export const OAuthConsentPageNoDeps = Html.component({
  name: "OAuthConsentPage",
  props: Schema.Struct({ search: Schema.String }),
  model: Schema.Struct({ pending: Schema.Boolean, failure: Schema.NullOr(Schema.String) }),
  message: OAuthConsentMessage,
  queries: {
    context: {
      query: GetConsentContext,
      args: ({ props }) => {
        const query = signedQuery(props.search)
        const clientId = new URLSearchParams(props.search).get("client_id")
        return query === undefined || clientId === null ? undefined : { clientId, query }
      },
    },
  },
}).make({
  init: () => ({ pending: false, failure: null }),
  update: ($, message) =>
    OAuthConsentMessage.match(message, {
      ClickedRetry: () => $.evolve({ failure: null }).run(RetryConsentContext.make()),
      ClickedDecide: ({ accept }) => {
        const query = signedQuery($.props.search)
        if (query === undefined) return $.model
        const ctx = AsyncResult.isSuccess($.queries.context) ? $.queries.context.value : null
        if (accept && (ctx === null || ctx.organizationId === null || ctx.approvalToken === null)) {
          return $.evolve({ failure: "Select an active workspace in Studio before authorizing an assistant." })
        }
        return $.evolve({ pending: true, failure: null }).run(
          SubmitOAuthConsent.make({
            accept,
            query,
            organizationId: ctx?.organizationId ?? null,
            approvalToken: ctx?.approvalToken ?? null,
          }),
        )
      },
      Succeeded: () => $.evolve({ pending: false }),
      Failed: ({ message: failure }) => $.evolve({ pending: false, failure }),
    }),
  head: () => [Head.title("Authorize assistant")],
  view: (h, model) => {
    const query = signedQuery(h.props.search)
    const params = new URLSearchParams(h.props.search)
    const clientId = params.get("client_id")
    const callbackHost = hostOf(params.get("redirect_uri"))
    if (query === undefined || clientId === null) {
      return OAuthFrame(h, { title: "Link expired", description: "Start connecting Norn again from your assistant.", children: [] })
    }
    if (!AsyncResult.isSuccess(h.queries.context)) {
      return OAuthFrame(h, {
        title: "Checking connection request…",
        description: "Loading the application details and your active workspace.",
        children: [ReadWaiting(h, "Checking connection request", "lines")],
      })
    }
    const ctx = h.queries.context.value
    if (ctx.error !== null) {
      return OAuthFrame(h, {
        title: `Allow ${ctx.requesterName} to use Norn?`,
        description: "Your active workspace could not be verified right now.",
        children: [
          h.p.attr("role", "alert").class("text-body text-destructive-text").children(ctx.error),
          model.failure === null ? null : h.p.attr("role", "alert").class("text-body text-destructive-text").children(model.failure),
          h.div.class("flex gap-2 pt-2").children(
            Button(h, { onPress: OAuthConsentMessage.ClickedDecide({ accept: false }), variant: "outline", disabled: model.pending }).class("flex-1").children("Deny"),
            Button(h, { onPress: OAuthConsentMessage.ClickedRetry(), variant: "primary", disabled: model.pending }).class("flex-1").children("Retry"),
          ),
        ],
      })
    }
    const ready = ctx.organizationId !== null && ctx.organizationName !== null && ctx.approvalToken !== null
    return OAuthFrame(h, {
      title: `Allow ${ctx.requesterName} to use Norn?`,
      description: ready && ctx.userEmail !== null ? `It will act as ${ctx.userEmail} in ${ctx.organizationName}.` : "You do not have an active workspace to connect right now.",
      children: [
        h.p.class("text-body text-foreground").children("It can read what you may read and ask Norn to run actions you may run. Norn's rules decide every request, exactly as they do in Studio, and refuse anything you could not do yourself."),
        ctx.requesterSite === null && callbackHost === null
          ? null
          : h.dl.class("grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-body text-muted-foreground").children(
              ctx.requesterSite === null ? null : h.dt.children("Site"),
              ctx.requesterSite === null ? null : h.dd.class("font-mono").children(h.bdi.attr("dir", "ltr").children(ctx.requesterSite)),
              callbackHost === null ? null : h.dt.children("Returns to"),
              callbackHost === null ? null : h.dd.class("font-mono").children(h.bdi.attr("dir", "ltr").children(callbackHost)),
            ),
        h.p.class("text-meta text-muted-foreground").children("You can disconnect it at any time in your assistant's settings."),
        model.failure === null ? null : h.p.attr("role", "alert").class("text-body text-destructive-text").children(model.failure),
        h.div.class("flex gap-2 pt-2").children(
          Button(h, { onPress: OAuthConsentMessage.ClickedDecide({ accept: false }), variant: "outline", disabled: model.pending }).class("flex-1").children("Deny"),
          Button(h, { onPress: OAuthConsentMessage.ClickedDecide({ accept: true }), variant: "primary", disabled: model.pending || !ready, busy: model.pending }).class("flex-1").children("Allow"),
        ),
      ],
    })
  },
})

export const OAuthConsentPage = OAuthConsentPageNoDeps.pipe(
  Component.provide([GetConsentContext.layer, RetryConsentContext.layer, SubmitOAuthConsent.layer]),
)
