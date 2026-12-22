import * as Schema from "effect/Schema"
import { ViewWidgetSchema } from "./view-widgets.ts"
import { AppProjectionSchema, BlueprintSchema, CompanyObjectSchema, type Mutable } from "./studio-schema.ts"

const Text = Schema.String
const Names = Schema.Array(Text)
const Name = Text.check(Schema.isPattern(/^[a-zA-Z][a-zA-Z0-9_]*$/))
const Target = Text.check(Schema.isMaxLength(256),Schema.makeFilter<string>(value=>!!value.trim()))
const Whole = Schema.Number.check(Schema.makeFilter<number>(Number.isSafeInteger))
const Decimal = Text.check(Schema.isPattern(/^-?(0|[1-9]\d*)(\.\d+)?$/))
const Digest = Text.check(Schema.isPattern(/^[a-f0-9]{64}$/))
const Version = Schema.Number.check(Schema.isInt(),Schema.isGreaterThan(0))
const Kind = Schema.Literals(["text","int","bool","enum","date","instant","decimal","currency"])
const Scope = Schema.Literals(["record","setup","import"])
const Destination = Schema.Literals(["record","queue"])
export const WorkBindingSchema = Schema.Struct({
  action:Text,scope:Scope,after:Destination,
  ids:Schema.Array(Name).check(Schema.isMinLength(1),Schema.isMaxLength(32)),roles:Names.check(Schema.isMinLength(1)),
  inputs:Schema.Array(Schema.Struct({name:Name,kind:Kind})),
})
const pageFields = {
  id:Text,title:Text,accent:Schema.Literals(["indigo","amber","emerald","violet"]),
  source:Text,
}
const Widgets=Schema.Array(ViewWidgetSchema).check(Schema.isMinLength(1),Schema.isMaxLength(24))
export const ViewLayoutSchema = Schema.Struct({ ...pageFields,widgets:Widgets })
export const ViewPageSchema = Schema.Struct({ ...ViewLayoutSchema.fields,definition:Digest })
export type ViewPage = Mutable<typeof ViewPageSchema.Type>
export const WorkPageSchema = Schema.Struct({
  ...pageFields,definition:Digest,widgets:Schema.optionalKey(Widgets),
  size:Schema.Number.check(Schema.isInt(),Schema.isBetween({minimum:1,maximum:24})),
  bindings:Schema.Array(WorkBindingSchema).check(Schema.isMinLength(1),Schema.isMaxLength(24)),
})
export type WorkPage = Mutable<typeof WorkPageSchema.Type>
export type WorkBinding = Mutable<typeof WorkBindingSchema.Type>
export type WorkScope = typeof Scope.Type
export type WorkDestination = typeof Destination.Type
export const WorkCommandSchema = Schema.Struct({
  action:Text,ids:Schema.Record(Text,Target),input:Schema.Record(Text,Schema.Union([Text,Whole,Schema.Boolean])),
})
export type WorkCommand = Mutable<typeof WorkCommandSchema.Type>
const inputs = {text:Text,int:Whole,bool:Schema.Boolean,enum:Text,date:Text,instant:Text,decimal:Decimal,currency:Text}
const emptyInput = Schema.Record(Text,Schema.Never)
export function boundCommandSchema(binding:WorkBinding) {
  return Schema.Struct({
    action:Schema.Literal(binding.action),
    ids:Schema.Struct(Object.fromEntries(binding.ids.map(id=>[id,Target]))),
    input:binding.inputs.length ? Schema.Struct(Object.fromEntries(binding.inputs.map(({name,kind})=>[name,inputs[kind]]))) : emptyInput,
  })
}
const {outbound:_outbound,scenario:_scenario,sampleCsv:_sample,vocabulary:_words,examples:_examples,...publicFields} = AppProjectionSchema.fields
export const WorkAccessSchema = Schema.Struct({
  source:Text,
  grants:Schema.Array(Schema.Struct({role:Text,action:Text,when:Schema.Array(Schema.Struct({field:Text,equals:Text})).check(Schema.isMaxLength(8)),
    cleared:Schema.optional(Schema.Array(Names).check(Schema.isMaxLength(16)))})).check(Schema.isMaxLength(256)),
  separate:Schema.Array(Schema.Struct({action:Text,fields:Names.check(Schema.isMaxLength(8))})).check(Schema.isMaxLength(64)),
})
export type WorkAccess = typeof WorkAccessSchema.Type
export const WorkCatalogSchema = Schema.Struct({
  objects:Schema.Array(CompanyObjectSchema).check(Schema.isMaxLength(12)),
  apps:Schema.Array(Schema.Struct(publicFields)).check(Schema.isMaxLength(12)),
  access:Schema.optional(Schema.Array(WorkAccessSchema).check(Schema.isMaxLength(12))),
})
export type WorkCatalog = Mutable<typeof WorkCatalogSchema.Type>
const release = {
  revision:Version,author:Text,at:Text,nativeVersion:Version,receipt:Digest,digest:Digest,
  pages:Schema.Array(WorkPageSchema),
}
export const StoredReleaseSchema = Schema.Struct({...release,blueprint:Schema.Unknown})
const LiveVersionSchema = Schema.Struct({...release,blueprint:BlueprintSchema})
export type LiveVersion = Mutable<typeof LiveVersionSchema.Type>
export const StudioActionSchema = Schema.Struct({command:Text,values:Names,digest:Text})
export type StudioAction = Mutable<typeof StudioActionSchema.Type>
export const StudioRequestSchema = Schema.Struct({stamp:Text,input:Schema.Unknown})
