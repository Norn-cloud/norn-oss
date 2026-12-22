import * as Schema from "effect/Schema"
import { isRecordDate, recordIntLimit, recordKeyPattern, recordTextFits } from "./record-model.ts"

export type Mutable<T> = T extends readonly (infer U)[] ? Mutable<U>[] : T extends object ? { -readonly [K in keyof T]: Mutable<T[K]> } : T

const Strict = { onExcessProperty: "error" as const }
const SessionBinding = Schema.Struct({
  revision:Schema.String.check(Schema.isPattern(/^[a-f0-9]{64}$/)),
  authMethod:Schema.Literals(["password","magic_link","oauth"]),
})
export function sessionBinding(profile:Record<string,unknown>) {
  if (!Object.hasOwn(profile,"sessionBinding")) return undefined
  try { return decodeStrict(SessionBinding,profile.sessionBinding) }
  catch { throw Error("Invalid account session revision") }
}

const Duties = Schema.Array(Schema.String).check(Schema.isMaxLength(64))
export function memberDuties(profile:unknown, requested:readonly string[]) {
  if (!requested.length || typeof profile !== "object" || !profile || !Object.hasOwn(profile,"memberDuties") || !("memberDuties" in profile)) return []
  const duties = decodeStrict(Duties,profile.memberDuties)
  if (new Set(duties).size !== duties.length || duties.some(duty => !requested.includes(duty)))
    throw Error("Unexpected membership duties")
  return duties.sort()
}

const Text = Schema.String
const Bool = Schema.Boolean
const Identifier = Schema.String
const Key = Schema.String.check(Schema.isPattern(recordKeyPattern))
const Label = Schema.String.check(Schema.isMaxLength(120))
const Accent = Schema.Literals(["indigo", "amber", "emerald", "violet"])
const Kind = Schema.Literals(["receivables", "cash-count", "records"])
const Operator = Schema.Literals(["eq", "ne", "gt", "ge", "lt", "le", "present"])
const Destination = Schema.Literals(["record", "queue"])
const RecordText = Text.check(Schema.makeFilter<string>(recordTextFits))
const RecordDate = Text.check(Schema.makeFilter<string>(isRecordDate))
export const WorkClockSchema = Schema.Struct({
  date:RecordDate,
  timezone:Schema.String.check(Schema.isMinLength(1),Schema.isMaxLength(100)),
  asOf:Schema.String.check(Schema.makeFilter<string>(value =>
    Number.isFinite(Date.parse(value)) && new Date(value).toISOString() === value)),
})
export type WorkClock = typeof WorkClockSchema.Type
const RecordInt = Schema.Number.check(Schema.isInt(),Schema.isBetween({minimum:-recordIntLimit,maximum:recordIntLimit}))

export const AppFieldSchema = Schema.Struct({key:Key,label:Label,kind:Schema.Literals(["text","int","bool","date"]),required:Bool})
export type AppField = Mutable<typeof AppFieldSchema.Type>
export const AppRoleSchema = Schema.Struct({key:Key,label:Label,create:Bool,edit:Bool})
export type AppRole = Mutable<typeof AppRoleSchema.Type>
export const ComparisonSchema = Schema.Struct({field:Identifier,operator:Operator,value:Text})
export type Comparison = Mutable<typeof ComparisonSchema.Type>
export const AppTermSchema = Schema.Struct({key:Text,en:Text,fr:Text,es:Text,ar:Text})
export type AppTerm = Mutable<typeof AppTermSchema.Type>
export const RecordViewSchema = Schema.Struct({key:Key,label:Label,stage:Text,combine:Schema.Literals(["all","any"]),conditions:Schema.Array(ComparisonSchema)})
export type RecordView = Mutable<typeof RecordViewSchema.Type>
export const AppRuleSchema = Schema.Struct({
  kind:Schema.optional(Schema.Literals(["condition","different_creator","different_updater","different_both"])),
  combine:Schema.optional(Schema.Literals(["all","any"])),
  conditions:Schema.optional(Schema.Array(ComparisonSchema)),when:Schema.optional(Schema.Array(ComparisonSchema)),
  key:Key,label:Label,on:Identifier,field:Identifier,operator:Operator,value:Text,
})
export type AppRule = Mutable<typeof AppRuleSchema.Type>
export const AppStepSchema = Schema.Struct({task:Schema.optional(Bool),when:Schema.optional(Schema.Array(ComparisonSchema)),
  key:Key,label:Label,from:Key,to:Key,role:Key,independent:Bool})
export type AppStep = Mutable<typeof AppStepSchema.Type>
export const RecordModelSchema = Schema.Struct({fields:Schema.Array(AppFieldSchema),roles:Schema.Array(AppRoleSchema),rules:Schema.Array(AppRuleSchema),initial:Text,steps:Schema.Array(AppStepSchema)})
export type RecordModel = Mutable<typeof RecordModelSchema.Type>
const LegacyStepSchema=Schema.Struct({...AppStepSchema.fields,after:Destination})
const LegacyModelSchema=Schema.Struct({...RecordModelSchema.fields,steps:Schema.Array(LegacyStepSchema)})
export function recordCreateCommandSchema(object:Pick<CompanyObject,"model"|"history">) {
  const scalar = {int:RecordInt,bool:Bool,date:RecordDate,text:RecordText}
  const fieldTypes:Record<string,Schema.ConstraintDecoder<unknown>>={reference:RecordText}
  for (const field of object.model.fields) fieldTypes[field.key]=scalar[field.kind]
  const ids=object.history ? Schema.Struct({record:Text,event:Text}) : Schema.Struct({record:Text})
  return Schema.Struct({ids,input:Schema.Struct(fieldTypes),idempotencyKey:Text.check(Schema.isMinLength(1))})
}

export const FieldMapSchema = Schema.Struct({column:Text,field:Text,transform:Schema.Literals(["copy","trim","upper","lower","constant"])})
export type FieldMap = Mutable<typeof FieldMapSchema.Type>
export const DataStepSchema = Schema.Struct({key:Key,label:Label,field:Text,operation:Schema.Literals(["trim","upper","lower","replace","prefix","suffix","require","reject","copy"]),value:Text,replacement:Text,when:Schema.optional(Schema.Array(ComparisonSchema))})
export type DataStep = Mutable<typeof DataStepSchema.Type>
export const DataPipelineSchema = Schema.Struct({steps:Schema.optional(Schema.Array(DataStepSchema)),name:Text,keyColumn:Text,fields:Schema.Array(FieldMapSchema)})
export type DataPipeline = Mutable<typeof DataPipelineSchema.Type>
export const PageBlockSchema = Schema.Struct({key:Key,kind:Schema.Literals(["instruction","field","total","count","list"]),label:Label,field:Text,stage:Text,text:Text})
export type PageBlock = Mutable<typeof PageBlockSchema.Type>
export const ScenarioActionSchema = Schema.Struct({action:Text,user:Text,expect:Text,values:Schema.Record(Text,Text)})
export type ScenarioAction = Mutable<typeof ScenarioActionSchema.Type>
export const DecisionCaseSchema = Schema.Struct({key:Text,label:Label,steps:Schema.Array(ScenarioActionSchema)})
export type DecisionCase = Mutable<typeof DecisionCaseSchema.Type>
export const RecordFeedSchema = Schema.Struct({app:Text,view:Text,columns:Schema.Array(Schema.Struct({column:Text,field:Text})),inbox:Schema.optional(Bool)})
export type RecordFeed = Mutable<typeof RecordFeedSchema.Type>

export const SharedPageSchema = Schema.Struct({id:Text,title:Text,space:Text,accent:Accent,icon:Text,size:Schema.Number,role:Text,view:Text,titleField:Text,summaryField:Text,blocks:Schema.Array(Text)})
export type SharedPage = Mutable<typeof SharedPageSchema.Type>

const projectionFields = {
  id:Text,title:Text,space:Text,accent:Accent,size:Schema.Number,
  titleField:Schema.optional(Text),summaryField:Schema.optional(Text),
  icon:Schema.optional(Text),blocks:Schema.optional(Schema.Array(PageBlockSchema)),
  views:Schema.optional(Schema.Array(RecordViewSchema)),vocabulary:Schema.optional(Schema.Array(AppTermSchema)),
  outbound:Schema.optional(Schema.Struct({destination:Text,fields:Schema.Array(Schema.Struct({field:Text,property:Text}))})),
  sampleCsv:Schema.optional(Text),scenario:Schema.optional(Schema.Array(ScenarioActionSchema)),
  examples:Schema.optional(Schema.Array(DecisionCaseSchema)),
  surfaces:Schema.optional(Schema.Array(SharedPageSchema)),
  feed:Schema.optional(RecordFeedSchema),pipeline:Schema.Union([DataPipelineSchema,Schema.Null]),
  destinations:Schema.Record(Text,Destination),
}
export const LegacyAppDesignSchema = Schema.Struct({...projectionFields,kind:Kind,model:LegacyModelSchema,history:Schema.optional(Bool)})
export type LegacyAppDesign = Mutable<typeof LegacyAppDesignSchema.Type>
export const LegacyGroupSchema = Schema.Struct({key:Key,label:Text,members:Schema.Array(Text),duties:Schema.Array(Schema.Struct({app:Text,role:Text}))})
export type LegacyGroup = Mutable<typeof LegacyGroupSchema.Type>
export const LegacyBlueprintSchema = Schema.Struct({apps:Schema.Array(LegacyAppDesignSchema),assignments:Schema.Array(Schema.Struct({app:Text,user:Text,role:Text})),groups:Schema.optional(Schema.Array(LegacyGroupSchema))})
export type LegacyBlueprint = Mutable<typeof LegacyBlueprintSchema.Type>

export const AppProjectionSchema = Schema.Struct({...projectionFields,source:Text})
export type AppProjection = Mutable<typeof AppProjectionSchema.Type>
export const CompanyObjectSchema = Schema.Struct({source:Text,name:Text,nativeLabel:Schema.optional(Text),kind:Kind,history:Schema.optional(Bool),
  independentOf:Schema.optional(Schema.Struct({source:Text,reason:Text})),model:RecordModelSchema,bindings:Schema.Record(Text,Text)})
export type CompanyObject = Mutable<typeof CompanyObjectSchema.Type>
export const CompanyDutySchema = Schema.Struct({id:Text,label:Text})
export type CompanyDuty = Mutable<typeof CompanyDutySchema.Type>
export const AssignmentSchema = Schema.Struct({user:Text,duty:Text})
export type Assignment = Mutable<typeof AssignmentSchema.Type>
export const GroupSchema = Schema.Struct({key:Key,label:Text,members:Schema.Array(Text),duties:Schema.Array(Text)})
export type Group = Mutable<typeof GroupSchema.Type>
export const AppDesignSchema = Schema.Struct({...AppProjectionSchema.fields,...CompanyObjectSchema.fields})
export type AppDesign = Mutable<typeof AppDesignSchema.Type>
export const BlueprintSchema = Schema.Struct({objects:Schema.Array(CompanyObjectSchema),duties:Schema.Array(CompanyDutySchema),apps:Schema.Array(AppProjectionSchema),assignments:Schema.Array(AssignmentSchema),groups:Schema.optional(Schema.Array(GroupSchema))})
export type Blueprint = Mutable<typeof BlueprintSchema.Type>

export const PortableAppSchema = Schema.Struct({
  kind:Kind,accent:Accent,size:Schema.Number,titleField:Schema.optional(Text),summaryField:Schema.optional(Text),
  history:Schema.optional(Bool),icon:Schema.optional(Text),blocks:Schema.optional(Schema.Array(PageBlockSchema)),
  views:Schema.optional(Schema.Array(RecordViewSchema)),vocabulary:Schema.optional(Schema.Array(AppTermSchema)),
  model:LegacyModelSchema,pipeline:Schema.Union([DataPipelineSchema,Schema.Null]),
  destinations:Schema.Record(Text,Destination),
})
export type PortableApp = Mutable<typeof PortableAppSchema.Type>
export const PortableEnvelopeSchema = Schema.Struct({format:Schema.Literal("norn-studio-app"),version:Schema.Literal(1),app:PortableAppSchema})
export type PortableEnvelope = Mutable<typeof PortableEnvelopeSchema.Type>

export function decodeStrict<S extends Schema.ConstraintDecoder<unknown>>(schema:S,input:unknown):Mutable<S["Type"]> {
  return Schema.decodeUnknownSync(schema,Strict)(input) as Mutable<S["Type"]>
}
export const decodeBlueprint = (input:unknown) => decodeStrict(BlueprintSchema,input)
export const decodeAppDesign = (input:unknown) => decodeStrict(AppDesignSchema,input)
export const decodeLegacyBlueprint = (input:unknown) => decodeStrict(LegacyBlueprintSchema,input)
export const decodeLegacyAppDesign = (input:unknown) => decodeStrict(LegacyAppDesignSchema,input)
export const decodePortableApp = (input:unknown) => decodeStrict(PortableAppSchema,input)
export const decodePortableEnvelope = (input:unknown) => decodeStrict(PortableEnvelopeSchema,input)
