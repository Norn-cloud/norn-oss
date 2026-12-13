import { test } from "bun:test"
import assert from "node:assert/strict"
import { join } from "node:path"
import { canonicalJson } from "../src/canonical.ts"
import * as C from "../src/builder/connector.ts"
import { compileDefinitions } from "../src/native-compiler.ts"
import { TOOL_ROOT } from "../src/profile.ts"
const options = { scope: { orgId: "acme", environmentId: "dev" }, sourcePath: "connector.source.ts" }
const compiled = compileDefinitions(join(TOOL_ROOT, "fixtures/definitions/connector.source.ts"), options)
const artifacts = () => {
  if (!compiled.ok) throw new Error(JSON.stringify(compiled.diagnostics))
  return compiled.artifacts
}

test("syntax and data builders emit identical canonical bytes", () => {
  const built = C.lowerConnector(C.connector({
    id: "private.mail", title: "Mailbox", version: "0.1.0",
    auth: { kind: "oauth2", authId: "mail", authorizationUrl: "https://example.com/oauth/authorize", tokenUrl: "https://example.com/oauth/token", scopes: ["mail.readonly"], clientSecretRef: "MAIL_CLIENT_SECRET" },
    resources: [{ kind: "cursor", resourceId: "messages", endpoint: "/messages", cursorParam: "pageToken", nextCursorPath: "/nextPageToken", itemsPath: "/messages", missingItemsIsEmpty: true }],
    mappings: [{ kind: "external_id", resourceId: "messages", sourcePath: "/id", targetObjectKind: "mail.Message", externalSource: "mail" }],
    cursor: { cursorId: "mail", resourceId: "messages", storageKey: "mail.messages" }, deadLetterPolicy: { maxFailures: 3, route: "ledger" },
    poll: { feeds: [{ resourceId: "messages", recordKeyPath: "/id" }] },
  }), options)
  if (!built.ok) throw new Error(JSON.stringify(built.diagnostics))
  assert.equal(canonicalJson(artifacts()[0]), canonicalJson(built.artifact))
})
