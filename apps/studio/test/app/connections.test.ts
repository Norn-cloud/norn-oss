import { expect, test } from "bun:test"
import { HtmlLocator, HtmlScene } from "@effect/ui/html/testing"
import { Locator, Story } from "@effect/ui/testing"
import { Effect, Schema } from "effect"

import { ArtifactEnvelope, Workspace } from "../../src/app/domain/Workspace.ts"
import { CONNECTION_TYPE } from "../../src/app/domain/Connections.ts"
import { ConnectionsCall, ConnectionsMessage, ConnectionsPageNoDeps } from "../../src/app/pages/connections/ConnectionsPage.ts"
import { SourceConnectionsNoDeps, SyncSource } from "../../src/app/features/connections/SourceConnections.ts"
import { LoadUpload, UploadCsvMessage, UploadCsvNoDeps, UploadFile } from "../../src/app/features/connections/UploadCsv.ts"

const scope = { orgId: "org_a", environmentId: "env_a" }

test("disconnecting an account asks first, then sends the gateway's delete and shows its refusal with the fix it names", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(ConnectionsPageNoDeps, { scope })
    s.loaded("status", { gateway: "gateway.example", linked: false })
    s.send(ConnectionsMessage.ClickedDisconnect({ key: "mail:inbox:acc_1", app: "mail", requirement: "inbox", account: "acc_1", label: "Work mail" }))
    expect(s.pending).toEqual([])
    s.send(ConnectionsMessage.ConfirmedDisconnect())
    expect(s.model.disconnecting).toBeNull()
    expect(s.pending.map((run) => run.command.args)).toEqual([{ scope, key: "mail:inbox:acc_1", path: "/apps/mail/accounts/inbox/acc_1", method: "DELETE", body: undefined, redirect: false }])
    const problem = { code: "connectors.ask_admin", message: "Only an organization admin can do this.", action: { _tag: "ask_admin" as const } }
    s.resolve(ConnectionsCall, ConnectionsMessage.FailedConnectorCall({ key: "mail:inbox:acc_1", problem }))
    expect(s.model.problems["mail:inbox:acc_1"]).toEqual(problem)
    expect(s.model.busy).toEqual([])
  }).pipe(Effect.scoped, Effect.runSync))

const connectionType = Schema.decodeUnknownSync(ArtifactEnvelope)({ artifactId: "source.Connection.entity", kind: "entity", name: "Connection", version: "0.1.0", payload: { objectType: { name: CONNECTION_TYPE } } })

test("source connections show what each read and landed, and sync on request", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(SourceConnectionsNoDeps, { scope })
    s.loaded("workspace", Workspace.cases.Live.make({ scope, artifacts: [connectionType] }))
      .loaded("connections", { records: [{ id: "c1", values: { system: "erp", label: "Ledger", target: "ledger.example", status: "failed", rows_read: 120, rows_landed: 118, last_error_code: "source.timeout", last_error_message: "The source timed out." } }] })
      .expect(Locator.text("Ledger")).toExist()
      .expect(Locator.text("Failed")).toExist()
      .expect(Locator.text("source.timeout: The source timed out.")).toExist()
      .click(HtmlLocator.role("button", { name: /Sync now/ }))
      .resolve(SyncSource, { _tag: "FailedSync", id: "c1", reason: "The cell refused this read (source.busy)." })
      .expect(Locator.text("The cell refused this read (source.busy).")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))

test("an upload starts when the file is chosen, then loads with the reader's typing", () =>
  Effect.gen(function* () {
    const s = yield* Story.make(UploadCsvNoDeps, { scope })
    const file = new File(["id,amount\n1,2.50\n"], "sales.csv", { type: "text/csv" })
    s.send(UploadCsvMessage.ChoseFile({ file }))
    expect(s.model.uploading).toBe(true)
    const completed = { uri: "u", sha256: "abc", size: 16, rows: 1, columns: [{ name: "id", inferred: "integer" as const, nullable: false, samples: ["1"] }, { name: "amount", inferred: "decimal" as const, nullable: false, samples: ["2.50"] }] }
    s.resolve(UploadFile, UploadCsvMessage.SucceededUploadFile({ attempt: 0, uploaded: { uploadId: "up_1", completed } }))
    expect(s.model.choices).toEqual({ id: { include: true, key: true, type: "integer", measure: false }, amount: { include: true, key: false, type: "decimal", measure: true } })
    s.send(UploadCsvMessage.UpdatedTypeName({ text: " Sale " }))
    s.send(UploadCsvMessage.ClickedLoad({ as: "dataset" }))
    expect(s.pending.map((run) => run.command.args)).toEqual([{
      scope,
      attempt: 0,
      uploadId: "up_1",
      as: "dataset",
      typing: { typeName: "Sale", key: ["id"], sha256: "abc", columns: [{ id: "id", type: "integer", include: true, measure: false }, { id: "amount", type: "decimal", include: true, measure: true }] },
    }])
    s.resolve(LoadUpload, UploadCsvMessage.SucceededLoad({ attempt: 0, outcome: { _tag: "NoEngine", objectType: "upload.Sale" } }))
    expect(s.model.outcome).toEqual({ _tag: "NoEngine", objectType: "upload.Sale" })
  }).pipe(Effect.scoped, Effect.runSync))
