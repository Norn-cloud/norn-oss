import { test } from "bun:test"
import assert from "node:assert/strict"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { canonicalJson } from "../src/canonical.ts"
import * as C from "../src/builder/connector.ts"
import { mkdtempSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { compileDefinitions } from "../src/native-compiler.ts"
import { Arbitrary, Effect, between, checkOracle, matching } from "./property.ts"

const options = { scope: { orgId: "acme", environmentId: "dev" }, sourcePath: "connector.source.ts" }
const shapes = [
  {
    auth: { kind: "oauth2", authId: "mail", authorizationUrl: "https://example.com/oauth/authorize", tokenUrl: "https://example.com/oauth/token", scopes: ["mail.readonly"], clientSecretRef: "MAIL_CLIENT_SECRET" },
    resources: [{ kind: "cursor", resourceId: "messages", endpoint: "/messages", cursorParam: "pageToken", nextCursorPath: "/nextPageToken", itemsPath: "/messages", missingItemsIsEmpty: true }],
    mappings: [{ kind: "external_id", resourceId: "messages", sourcePath: "/id", targetObjectKind: "mail.Message", externalSource: "mail" }],
    cursor: { cursorId: "mail", resourceId: "messages", storageKey: "mail.messages" },
    poll: { feeds: [{ resourceId: "messages", recordKeyPath: "/id" }] },
  },
  {
    auth: { kind: "api_key", authId: "ledger", placement: "header", name: "Authorization", secretRef: "LEDGER_READ_KEY", prefix: "token ", format: { kind: "pair", separator: ":" }, extraHeaders: [{ name: "X-App-Key", secretRef: "LEDGER_APP_KEY" }] },
    resources: [{ kind: "paginated", resourceId: "entries", endpoint: "/entries", method: "GET", pageParam: "start", pageSizeParam: "limit", pageMode: "offset", pageStart: 0, pageSize: 100, itemsPath: "/data", queryParams: { fields: "id" } }],
    mappings: [{ kind: "field", resourceId: "entries", sourcePath: "/id", targetObjectKind: "ledger.Entry", targetField: "name" }],
  },
  {
    auth: { kind: "none" },
    resources: [{ kind: "delta", resourceId: "events", endpoint: "/events", sinceParam: "since", updatedAtPath: "/updated", itemsPath: "/events" }],
    mappings: [],
  },
] as const

const connectors = Arbitrary.all({
  shape: between(0, shapes.length - 1),
  id: matching(/^private\.[a-z]{1,12}$/),
  title: matching(/^[A-Z][a-z]{0,15}$/),
  version: matching(/^[1-9]\.[0-9]\.[0-9]$/),
  maxFailures: between(1, 50),
})

test("the syntax compiler and the data builder emit identical connector bytes", () => Effect.runPromise(checkOracle(
  "Norn.connector source and C.connector data lower to the same canonical artifact",
  Arbitrary.map(connectors, ({ shape, id, title, version, maxFailures }) => ({
    id, title, version, ...shapes[shape]!, ...(shape === 0 ? { deadLetterPolicy: { maxFailures, route: "ledger" } } : {}),
  })),
  {
    oracle: spec => Effect.acquireUseRelease(
      Effect.sync(() => mkdtempSync(join(tmpdir(), "norn-connector-"))),
      dir => Effect.sync(() => {
        const file = join(dir, "connector.source.ts")
        writeFileSync(file, `import { Norn } from "@norn/authoring"\nexport const Connector = Norn.connector(${JSON.stringify(spec)})\n`)
        const compiled = compileDefinitions(file, options)
        if (!compiled.ok) assert.fail(JSON.stringify(compiled.diagnostics))
        return canonicalJson(compiled.artifacts[0]!)
      }),
      dir => Effect.sync(() => rmSync(dir, { recursive: true, force: true })),
    ),
    subject: spec => Effect.sync(() => {
      const built = C.lowerConnector(C.connector(spec as unknown as Parameters<typeof C.connector>[0]), options)
      if (!built.ok) assert.fail(JSON.stringify(built.diagnostics))
      return canonicalJson(built.artifact)
    }),
  },
  { runs: 12, maxShrinks: 4 },
)), 120_000)
