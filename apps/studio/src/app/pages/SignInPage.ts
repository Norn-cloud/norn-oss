import { Command, Head, UiSchema, UiStruct } from "@effect/ui"
import { Html } from "@effect/ui/html"
import { Component } from "@effect/ui"
import { Effect, Schema } from "effect"
import { HttpClient, HttpClientRequest } from "effect/http"

import { SessionTag } from "#queries/Session"
import { Button, Card, Form, TextField } from "#ui"

export const SignInMessage = UiSchema.TaggedEnum({
  UpdatedEmail: { value: Schema.String },
  UpdatedPassword: { value: Schema.String },
  SubmittedSignIn: {},
  SucceededSignIn: {},
  FailedSignIn: { reason: Schema.String },
})

type SignInMessage = typeof SignInMessage.Type

const Refusal = Schema.Struct({ message: Schema.optionalKey(Schema.String), error: Schema.optionalKey(Schema.String) })

export class SignIn extends Command.Service<SignIn>()("studio/SignIn", {
  args: { email: Schema.String, password: Schema.String },
  success: SignInMessage,
  invalidates: () => [SessionTag],
}) {
  static readonly layer = this.toLayer(
    Effect.gen(function* () {
      const http = yield* HttpClient.HttpClient
      return ({ email, password }): Effect.Effect<SignInMessage> =>
        HttpClientRequest.post("/api/auth/sign-in/email").pipe(
          HttpClientRequest.bodyJsonUnsafe({ email, password }),
          http.execute,
          Effect.flatMap((response): Effect.Effect<SignInMessage> => {
            if (response.status >= 200 && response.status < 300) return Effect.succeed(SignInMessage.SucceededSignIn())
            if (response.status === 429) return Effect.succeed(SignInMessage.FailedSignIn({ reason: "Too many attempts. Wait a few minutes and try again." }))
            return response.json.pipe(
              Effect.flatMap(Schema.decodeUnknownEffect(Refusal)),
              Effect.map((refusal) => SignInMessage.FailedSignIn({ reason: refusal.message ?? refusal.error ?? `Sign-in failed (${response.status}).` })),
              Effect.orElseSucceed(() => SignInMessage.FailedSignIn({ reason: `Sign-in failed (${response.status}).` })),
            )
          }),
          Effect.orElseSucceed(() => SignInMessage.FailedSignIn({ reason: "Studio could not reach its server." })),
        )
    }),
  )
}

export const SignInPageNoDeps = Html.component({
  name: "SignInPage",
  model: Schema.Struct({ email: Schema.String, password: Schema.String, error: Schema.NullOr(Schema.String), submitting: Schema.Boolean }),
  message: SignInMessage,
  restore: (model) => UiStruct.evolve(model, { password: "", submitting: false }),
}).make({
  init: () => ({ email: "", password: "", error: null, submitting: false }),
  update: ($, message) =>
    SignInMessage.match(message, {
      UpdatedEmail: ({ value }) => $.evolve({ email: value }),
      UpdatedPassword: ({ value }) => $.evolve({ password: value }),
      SubmittedSignIn: () =>
        $.model.submitting || $.model.email === "" || $.model.password === ""
          ? $.model
          : $.evolve({ submitting: true, error: null }).run(SignIn.make({ email: $.model.email, password: $.model.password })),
      SucceededSignIn: () => $.evolve({ submitting: false, password: "" }),
      FailedSignIn: ({ reason }) => $.evolve({ submitting: false, error: reason }),
    }),
  head: () => [Head.title("Sign in")],
  view: (h, model) =>
    h.main.class("flex min-h-svh items-center justify-center bg-sidebar p-6").children(
      Card(h).class("w-full max-w-sm").children(
        h.div.class("flex flex-col gap-5 p-6").children(
          h.div.class("space-y-1").children(h.h1.class("text-title").children("Sign in"), h.p.class("text-body text-muted-foreground").children("Sign in to Norn Studio.")),
          Form(h, SignInMessage.SubmittedSignIn()).children(
            TextField(h, { key: "email", label: "Email", name: "email", type: "email", value: model.email, onUpdate: (value) => SignInMessage.UpdatedEmail({ value }) }),
            TextField(h, { key: "password", label: "Password", name: "password", type: "password", value: model.password, onUpdate: (value) => SignInMessage.UpdatedPassword({ value }) }),
            model.error === null ? null : h.p.attr("role", "alert").class("text-body text-destructive-text").children(model.error),
            Button(h, { onPress: SignInMessage.SubmittedSignIn(), variant: "primary", busy: model.submitting, submit: true }).children(model.submitting ? "Signing in…" : "Sign in"),
          ),
        ),
      ),
    ),
})

export const SignInPage = SignInPageNoDeps.pipe(Component.provide([SignIn.layer]))
