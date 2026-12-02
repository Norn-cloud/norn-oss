import { expect, test } from "bun:test"
import { Schema } from "effect"

import { compile, lifecyclesIn } from "../../src/app/domain/flows/LifecycleGraph.ts"
import { ArtifactEnvelope } from "../../src/app/domain/Workspace.ts"
import { editorUpdate, initialModel, LifecycleEditorMessage } from "../../src/app/pages/canvas/LifecycleEditor.ts"
import salesOrder from "../../../../registry/core/artifacts/commerce.SalesOrder.entity.json"

const envelope = Schema.decodeUnknownSync(ArtifactEnvelope)(salesOrder)
const [lifecycle] = lifecyclesIn([envelope])

test("editing a lifecycle compiles back to the definition, and undo restores it", () => {
  if (lifecycle === undefined) throw new Error("the fixture declares a lifecycle")
  const props = { artifacts: [envelope], lifecycle, typeName: null, fieldName: null }
  const start = initialModel(props)
  expect(start.history.present.nodes.map(({ id }) => id)).toContain("draft")
  const added = editorUpdate(start, LifecycleEditorMessage.ClickedAddState())
  expect(added.selection).toEqual({ nodes: ["new_state"], edges: [] })
  const stepped = editorUpdate(added, LifecycleEditorMessage.PickedStepTarget({ target: "draft" }))
  const clash = editorUpdate(editorUpdate(stepped, LifecycleEditorMessage.ChoseState({ id: "new_state", shift: false })), LifecycleEditorMessage.CommittedField({ field: "name", value: "draft" }))
  expect(clash.notice).toBe("There is already a state named draft")
  const compiled = compile(envelope, lifecycle, stepped.history.present).envelope
  const lifecycles = compiled.kind === "entity" && "objectType" in compiled.payload ? compiled.payload.objectType.lifecycles ?? [] : []
  expect(lifecycles[0]?.transitions?.find(({ id }) => id === "new_state_to_draft")).toEqual({ id: "new_state_to_draft", from: ["new_state"], to: "draft" })
  const undone = editorUpdate(editorUpdate(stepped, LifecycleEditorMessage.ClickedUndo()), LifecycleEditorMessage.ClickedUndo())
  expect(undone.history.present).toEqual(start.history.present)
})
