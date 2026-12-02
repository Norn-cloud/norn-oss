import { test } from "bun:test"
import { HtmlLocator, HtmlScene } from "@effect/ui/html/testing"
import { Locator } from "@effect/ui/testing"
import { Effect, Schema } from "effect"

import { ArtifactEnvelope, Workspace } from "../../src/app/domain/Workspace.ts"
import { WorkflowsPageNoDeps } from "../../src/app/pages/workflows/WorkflowsPage.ts"
import salesOrder from "../../../../registry/core/artifacts/commerce.SalesOrder.entity.json"

const envelope = Schema.decodeUnknownSync(ArtifactEnvelope)(salesOrder)

test("a recorded lifecycle draws as a tree, and pinning a step shows its detail", () =>
  Effect.gen(function* () {
    const s = yield* HtmlScene.make(WorkflowsPageNoDeps, { scope: null })
    s.loaded("workspace", Workspace.cases.Recorded.make({}))
      .loaded("recorded", [envelope])
      .expect(Locator.text("Starts here")).toExist()
      .click(HtmlLocator.role("button", { name: /^1\s*Submit(?!ted)/ }))
      .expect(Locator.text("Pinned step")).toExist()
      .expect(Locator.text("Allowed only when")).toExist()
  }).pipe(Effect.scoped, Effect.runSync))
