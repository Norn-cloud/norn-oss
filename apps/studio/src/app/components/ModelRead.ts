import { AsyncResult } from "effect/reactivity"

import type { CellError } from "#domain/Cell"
import { Model, type RecordedDefinitions } from "#domain/Model"
import type { Workspace } from "#domain/Workspace"

export const recordedArgs = (workspace: AsyncResult.AsyncResult<Workspace, unknown>): {} | undefined =>
  AsyncResult.isSuccess(workspace) && workspace.value._tag === "Recorded" ? {} : undefined

export const modelOf = (
  workspace: AsyncResult.AsyncResult<Workspace, CellError>,
  recorded: AsyncResult.AsyncResult<RecordedDefinitions, CellError>,
): AsyncResult.AsyncResult<Model, CellError> =>
  AsyncResult.flatMap(workspace, (value): AsyncResult.AsyncResult<Model, CellError> =>
    value._tag === "Live"
      ? AsyncResult.success(Model.cases.Live.make({ scope: value.scope, artifacts: value.artifacts }))
      : AsyncResult.map(recorded, (artifacts) => Model.cases.Recorded.make({ artifacts })),
  )
