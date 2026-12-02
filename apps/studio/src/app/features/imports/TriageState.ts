import { UiSchema } from "@effect/ui"
import { Schema } from "effect"

import { AliasMode, AliasStatusFilter, RowFilter, SupersessionChoice, TriageStep, type AliasCandidate, type SupersessionConflict } from "#domain/ImportTriage"

export const AliasDraft = Schema.Struct({
  mode: AliasMode,
  target: Schema.String,
  label: Schema.String,
  externalKey: Schema.String,
  note: Schema.String,
  pickerText: Schema.String,
  pickerOpen: Schema.Boolean,
})
export type AliasDraft = typeof AliasDraft.Type

export const ConflictDraft = Schema.Struct({ choice: SupersessionChoice, note: Schema.String, allCells: Schema.Boolean })
export type ConflictDraft = typeof ConflictDraft.Type

export const Drag = Schema.Struct({ x: Schema.Number, y: Schema.Number, panX: Schema.Number, panY: Schema.Number })

export const ImportsModel = Schema.Struct({
  step: TriageStep,
  aliasFilter: Schema.String,
  aliasStatus: AliasStatusFilter,
  aliases: Schema.Record(Schema.String, AliasDraft),
  artifactId: Schema.String,
  artifactSelectOpen: Schema.Boolean,
  zoom: Schema.Number,
  panX: Schema.Number,
  panY: Schema.Number,
  showBoxes: Schema.Boolean,
  drag: Schema.NullOr(Drag),
  brokenMedia: Schema.Array(Schema.String),
  focusedRow: Schema.NullOr(Schema.String),
  focusedField: Schema.NullOr(Schema.String),
  rowFilter: RowFilter,
  edits: Schema.Record(Schema.String, Schema.String),
  conflicts: Schema.Record(Schema.String, ConflictDraft),
})
export type ImportsModel = typeof ImportsModel.Type

export const ImportsMessage = UiSchema.TaggedEnum({
  SelectedStep: { step: TriageStep },
  ClickedRefresh: {},
  ClickedRetryWorkspace: {},
  UpdatedAliasFilter: { text: Schema.String },
  PickedAliasStatus: { status: AliasStatusFilter },
  PickedAliasMode: { aliasId: Schema.String, mode: AliasMode },
  RequestedOpenTargetPicker: { aliasId: Schema.String },
  RequestedCloseTargetPicker: { aliasId: Schema.String },
  UpdatedTargetPickerText: { aliasId: Schema.String, text: Schema.String },
  PickedTarget: { aliasId: Schema.String, target: Schema.NullOr(Schema.String) },
  ClickedSelectSuggestion: { aliasId: Schema.String, target: Schema.String },
  UpdatedCreateLabel: { aliasId: Schema.String, text: Schema.String },
  UpdatedCreateKey: { aliasId: Schema.String, text: Schema.String },
  UpdatedIgnoreNote: { aliasId: Schema.String, text: Schema.String },
  RequestedOpenArtifactSelect: {},
  RequestedCloseArtifactSelect: {},
  PickedArtifact: { artifactId: Schema.String },
  ClickedZoomIn: {},
  ClickedZoomOut: {},
  ClickedFit: {},
  ClickedPan: { dx: Schema.Number, dy: Schema.Number },
  ToggledBoxes: {},
  PressedViewerKey: { key: Schema.String },
  PressedViewer: { x: Schema.Number, y: Schema.Number },
  MovedViewerPointer: { x: Schema.Number, y: Schema.Number },
  ReleasedViewer: {},
  FailedArtifactImage: { uri: Schema.String },
  ClickedBox: { rowId: Schema.String, fieldId: Schema.String },
  PickedRowFilter: { filter: RowFilter },
  ClickedRow: { rowId: Schema.String },
  FocusedField: { rowId: Schema.String, fieldId: Schema.String },
  UpdatedField: { key: Schema.String, value: Schema.String, baseline: Schema.String },
  ClickedResetField: { key: Schema.String },
  ClickedJumpToAliases: {},
  PickedSupersessionChoice: { conflictId: Schema.String, choice: SupersessionChoice },
  UpdatedSupersessionNote: { conflictId: Schema.String, text: Schema.String },
  ToggledAllCells: { conflictId: Schema.String, all: Schema.Boolean },
})
export type ImportsMessage = typeof ImportsMessage.Type

export const ZOOM = { min: 50, max: 300, step: 25, pan: 40 } as const

export const initialModel: ImportsModel = {
  step: "aliases",
  aliasFilter: "",
  aliasStatus: "all",
  aliases: {},
  artifactId: "",
  artifactSelectOpen: false,
  zoom: 100,
  panX: 0,
  panY: 0,
  showBoxes: true,
  drag: null,
  brokenMedia: [],
  focusedRow: null,
  focusedField: null,
  rowFilter: "all",
  edits: {},
  conflicts: {},
}

export const initialAliasDraft = (alias: AliasCandidate): AliasDraft => ({
  mode: "match",
  target: "",
  label: alias.externalHandle.replace(/^@/, ""),
  externalKey: alias.externalHandle,
  note: "",
  pickerText: "",
  pickerOpen: false,
})

export const aliasDraftOf = (model: ImportsModel, alias: AliasCandidate): AliasDraft => model.aliases[alias.id] ?? initialAliasDraft(alias)

export const conflictDraftOf = (model: ImportsModel, conflict: SupersessionConflict): ConflictDraft =>
  model.conflicts[conflict.id] ?? { choice: conflict.defaultChoice, note: "", allCells: false }
