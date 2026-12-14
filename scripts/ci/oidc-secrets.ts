import { appendFileSync } from "node:fs"
import {
  type AppError,
  Effect,
  Schema,
  ScriptError,
  currentProcess,
  getEnv,
  request,
  runMain,
  writeErrLine,
  writeLine,
} from "./lib/runtime.ts"

const OidcTokenResponse = Schema.Struct({ value: Schema.String })
const LoginResponse = Schema.Struct({ accessToken: Schema.String })
const SecretEntry = Schema.Struct({
  secretKey: Schema.String,
  secretValue: Schema.Unknown,
})
const SecretsResponse = Schema.Struct({
  secrets: Schema.Array(SecretEntry),
})

function isOneLine(value: string | undefined): value is string {
  return typeof value === "string" && value.length > 0 && !value.includes("\n") && !value.includes("\r")
}

function maskValue(value: string): Effect.Effect<void> {
  return writeLine(`::add-mask::${value.replaceAll("%", "%25")}`)
}

function fetchJson(
  url: string,
  init: RequestInit,
  failureMessage: string,
): Effect.Effect<unknown, ScriptError> {
  return Effect.gen(function* () {
    const response = yield* Effect.mapError(
      request(url, { ...init, signal: AbortSignal.timeout(30_000) }),
      () => new ScriptError({ message: failureMessage, exitCode: 1 }),
    )
    if (!response.ok) {
      return yield* Effect.fail(new ScriptError({ message: failureMessage, exitCode: 1 }))
    }
    const text = yield* Effect.tryPromise({
      try: () => response.text(),
      catch: () => new ScriptError({ message: failureMessage, exitCode: 1 }),
    })
    return yield* Effect.try({
      try: () => JSON.parse(text) as unknown,
      catch: () => new ScriptError({ message: failureMessage, exitCode: 1 }),
    })
  })
}

export function readOidcSecrets(argv: readonly string[]): Effect.Effect<number, AppError> {
  return Effect.gen(function* () {
    let optional = false
    let args = argv
    if (args[0] === "--optional") {
      optional = true
      args = args.slice(1)
    }
    const fail = (reason: string): Effect.Effect<never, ScriptError> =>
      Effect.fail(new ScriptError({ message: reason, exitCode: optional ? 0 : 1 }))

    const run = Effect.gen(function* () {
      if (args.length < 3) {
        return yield* fail("usage: oidc-secrets.ts [--optional] <env> <path> NAME…")
      }
      const envName = args[0]!
      const secretPath = args[1]!
      const names = args.slice(2)
      for (const name of names) {
        if (!/^[A-Z][A-Z0-9_]*$/.test(name)) {
          return yield* fail(`not a secret name: ${name}`)
        }
      }
      const vaultApi = getEnv("OIDC_VAULT_API")
      const identityId = getEnv("OIDC_IDENTITY_ID")
      const projectId = getEnv("OIDC_PROJECT_ID")
      if (!isOneLine(vaultApi) || !isOneLine(identityId) || !isOneLine(projectId)) {
        return yield* fail("set OIDC_VAULT_API, OIDC_IDENTITY_ID and OIDC_PROJECT_ID, one line each")
      }
      if (!vaultApi.startsWith("https://")) {
        return yield* fail("OIDC_VAULT_API must use https://")
      }
      const oidcUrl = getEnv("ACTIONS_ID_TOKEN_REQUEST_URL")
      const oidcToken = getEnv("ACTIONS_ID_TOKEN_REQUEST_TOKEN")
      if (!oidcUrl || !oidcToken) {
        return yield* fail("no OIDC token: the job needs permissions: id-token: write (a fork gets none)")
      }
      const api = vaultApi.replace(/\/+$/, "")

      const jwtRaw = yield* fetchJson(
        `${oidcUrl}&audience=https://github.com/Norn-cloud`,
        { headers: { Authorization: `bearer ${oidcToken}` } },
        "the GitHub OIDC token request failed",
      )
      const jwtParsed = yield* Effect.mapError(
        Schema.decodeUnknownEffect(OidcTokenResponse)(jwtRaw),
        () => new ScriptError({ message: "the GitHub OIDC token request failed", exitCode: 1 }),
      )
      if (!isOneLine(jwtParsed.value)) {
        return yield* fail("the GitHub OIDC token is not one line")
      }
      yield* maskValue(jwtParsed.value)

      const loginRaw = yield* fetchJson(
        `${api}/v1/auth/oidc-auth/login`,
        {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ identityId, jwt: jwtParsed.value }),
        },
        "the OIDC secret store login failed",
      )
      const loginParsed = yield* Effect.mapError(
        Schema.decodeUnknownEffect(LoginResponse)(loginRaw),
        () => new ScriptError({ message: "the OIDC secret store login failed", exitCode: 1 }),
      )
      if (!isOneLine(loginParsed.accessToken)) {
        return yield* fail("the OIDC access token is not one line")
      }
      yield* maskValue(loginParsed.accessToken)

      const query = new URLSearchParams({
        workspaceId: projectId,
        environment: envName,
        secretPath,
      })
      const secretsRaw = yield* fetchJson(
        `${api}/v3/secrets/raw?${query.toString()}`,
        { headers: { Authorization: `Bearer ${loginParsed.accessToken}` } },
        `the secret store read of ${envName} ${secretPath} failed`,
      )
      const secretsParsed = yield* Effect.mapError(
        Schema.decodeUnknownEffect(SecretsResponse)(secretsRaw),
        () => new ScriptError({
          message: `each of ${names.join(" ")} must be in ${envName} ${secretPath} exactly once, a non-empty single line without NUL`,
          exitCode: 1,
        }),
      )

      // Validate the entire set before masking or writing any output.
      const resolved: string[] = []
      for (const name of names) {
        const matches = secretsParsed.secrets
          .filter(entry => entry.secretKey === name)
          .map(entry => entry.secretValue)
        if (matches.length !== 1) {
          return yield* fail(
            `each of ${names.join(" ")} must be in ${envName} ${secretPath} exactly once, a non-empty single line without NUL`,
          )
        }
        const val = matches[0]
        if (
          typeof val !== "string" ||
          val.length === 0 ||
          val.includes("\r") ||
          val.includes("\n") ||
          val.includes("\0")
        ) {
          return yield* fail(
            `each of ${names.join(" ")} must be in ${envName} ${secretPath} exactly once, a non-empty single line without NUL`,
          )
        }
        resolved.push(val)
      }

      for (const value of resolved) {
        yield* maskValue(value)
      }

      const githubOutput = getEnv("GITHUB_OUTPUT")
      if (!githubOutput) {
        return yield* fail("GITHUB_OUTPUT must be set")
      }
      let out = ""
      for (let i = 0; i < names.length; i += 1) {
        out += `${names[i]!.toLowerCase()}=${resolved[i]!}\n`
      }
      yield* Effect.try({
        try: () => appendFileSync(githubOutput, out, "utf8"),
        catch: cause => new ScriptError({ message: `writing GITHUB_OUTPUT failed: ${String(cause)}`, exitCode: 1 }),
      })
      yield* writeLine(`oidc-secrets: read ${names.length} secret(s) from ${envName} ${secretPath}`)
      return 0
    })

    return yield* Effect.catch(run, err =>
      optional
        ? Effect.as(writeLine(`::warning::oidc-secrets: ${err.message}; continuing without it`), 0)
        : Effect.as(writeErrLine(`::error::oidc-secrets: ${err.message}`), 1),
    )
  })
}

if (import.meta.main) {
  await Effect.runPromise(runMain(readOidcSecrets(currentProcess().argv.slice(2))))
}
