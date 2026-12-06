import { Schema } from "effect"

export const Kind = Schema.Literals(["text", "integer", "decimal", "boolean", "datetime"])
export type Kind = typeof Kind.Type
export const KINDS: readonly Kind[] = ["text", "integer", "decimal", "boolean", "datetime"]

export const Inferred = Schema.Literals(["string", "text", "decimal", "integer", "boolean", "date", "datetime"])
export type Inferred = typeof Inferred.Type

export const Begun = Schema.Struct({ uploadId: Schema.String, putUrl: Schema.String, putHeaders: Schema.Record(Schema.String, Schema.String) })
export type Begun = typeof Begun.Type

export const UploadColumn = Schema.Struct({
  id: Schema.optionalKey(Schema.String),
  name: Schema.String,
  inferred: Inferred,
  nullable: Schema.Boolean,
  samples: Schema.Array(Schema.Unknown),
})
export type UploadColumn = typeof UploadColumn.Type

export const Completed = Schema.Struct({
  uri: Schema.String,
  sha256: Schema.String,
  size: Schema.NumberFromString,
  rows: Schema.NumberFromString,
  columns: Schema.Array(UploadColumn),
})
export type Completed = typeof Completed.Type

export const Defined = Schema.Struct({ objectType: Schema.String })

export const DatasetLoaded = Schema.Struct({
  objectType: Schema.String,
  rows: Schema.NumberFromString,
  rejected: Schema.NumberFromString,
  reasons: Schema.Record(Schema.String, Schema.NumberFromString),
  millis: Schema.NumberFromString,
})
export type DatasetLoaded = typeof DatasetLoaded.Type

export const RecordsLoaded = Schema.Struct({ objectType: Schema.String })

export const ColumnChoice = Schema.Struct({ include: Schema.Boolean, key: Schema.Boolean, type: Kind, measure: Schema.Boolean })
export type ColumnChoice = typeof ColumnChoice.Type

export const DefineColumn = Schema.Struct({ id: Schema.String, type: Kind, include: Schema.Boolean, measure: Schema.Boolean })
export type DefineColumn = typeof DefineColumn.Type

export const Typing = Schema.Struct({ typeName: Schema.String, key: Schema.Array(Schema.String), columns: Schema.Array(DefineColumn), sha256: Schema.String })
export type Typing = typeof Typing.Type

export const numericKind = (type: Kind): boolean => type === "integer" || type === "decimal"

export const columnId = (column: UploadColumn): string =>
  column.id ?? column.name.trim().toLowerCase().replace(/[^a-z0-9]+/g, "_").replace(/^_+|_+$/g, "")

export const kindOf = (inferred: Inferred): Kind => (inferred === "string" ? "text" : inferred === "date" ? "datetime" : inferred)

export const initialChoices = (completed: Completed): Readonly<Record<string, ColumnChoice>> =>
  Object.fromEntries(
    completed.columns.map((column, index) => {
      const type = kindOf(column.inferred)
      return [columnId(column), { include: true, key: index === 0, type, measure: type === "decimal" && index !== 0 }]
    }),
  )

export const choiceOf = (choices: Readonly<Record<string, ColumnChoice>>, column: UploadColumn): ColumnChoice =>
  choices[columnId(column)] ?? { include: true, key: false, type: kindOf(column.inferred), measure: false }

export const typingOf = (typeName: string, completed: Completed, choices: Readonly<Record<string, ColumnChoice>>): Typing => ({
  typeName: typeName.trim(),
  key: completed.columns.flatMap((column) => {
    const choice = choiceOf(choices, column)
    return choice.key && choice.include ? [columnId(column)] : []
  }),
  columns: completed.columns.map((column) => {
    const choice = choiceOf(choices, column)
    return { id: columnId(column), type: choice.type, include: choice.include, measure: choice.include && numericKind(choice.type) && choice.measure }
  }),
  sha256: completed.sha256,
})

export const Outcome = Schema.TaggedUnion({
  Dataset: { objectType: Schema.String, loaded: DatasetLoaded },
  Records: { objectType: Schema.String },
  NoEngine: { objectType: Schema.String },
})
export type Outcome = typeof Outcome.Type
