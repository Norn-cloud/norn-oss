import { appMarks } from "./navigation.ts"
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
    throw Error("Unexpected membership roles")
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

export const AppFieldSchema = Schema.Struct({key:Key,label:Label,kind:Schema.Literals(["text","int","bool","date"]),required:Bool,nullable:Schema.optionalKey(Schema.Literal(true))})
export type AppField = Mutable<typeof AppFieldSchema.Type>
export const AppRoleSchema = Schema.Struct({key:Key,label:Label,create:Bool,edit:Bool})
export type AppRole = Mutable<typeof AppRoleSchema.Type>
export const ComparisonSchema = Schema.Struct({field:Identifier,operator:Operator,value:Text,other:Schema.optional(Bool)})
export type Comparison = Mutable<typeof ComparisonSchema.Type>
export const AppTermSchema = Schema.Struct({key:Text,en:Text,fr:Text,es:Text,ar:Text})
export type AppTerm = Mutable<typeof AppTermSchema.Type>
export const RecordViewSchema = Schema.Struct({key:Key,label:Label,stage:Text,combine:Schema.Literals(["all","any"]),conditions:Schema.Array(ComparisonSchema)})
export type RecordView = Mutable<typeof RecordViewSchema.Type>
export const AppRuleSchema = Schema.Struct({
  kind:Schema.optional(Schema.Literals(["condition","different_creator","different_updater","different_both"])),
  combine:Schema.optional(Schema.Literals(["all","any"])),
  conditions:Schema.optional(Schema.Array(ComparisonSchema)),when:Schema.optional(Schema.Array(ComparisonSchema)),
  key:Key,label:Label,arabic:Schema.optional(Label),on:Identifier,field:Identifier,operator:Operator,value:Text,other:Schema.optional(Bool),off:Schema.optional(Bool),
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
  for (const field of object.model.fields) fieldTypes[field.key]=field.kind==="date" && field.nullable ? Schema.optionalKey(RecordDate) : scalar[field.kind]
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

export const SharedPageSchema = Schema.Struct({id:Text,title:Text,space:Text,accent:Accent,icon:Text,size:Schema.Number,role:Text,view:Text,titleField:Text,summaryField:Text,blocks:Schema.Array(Text),place:Schema.optional(Text),app:Schema.optional(Text),mark:Schema.optional(Schema.Literals(appMarks))})
export type SharedPage = Mutable<typeof SharedPageSchema.Type>

const projectionFields = {
  id:Text,title:Text,space:Text,place:Schema.optional(Text),app:Schema.optional(Text),accent:Accent,size:Schema.Number,
  titleField:Schema.optional(Text),summaryField:Schema.optional(Text),
  icon:Schema.optional(Text),mark:Schema.optional(Schema.Literals(appMarks)),blocks:Schema.optional(Schema.Array(PageBlockSchema)),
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
const text = Schema.String
const optional = Schema.optional
const strings = Schema.Array(text)
const integer = Schema.Number.check(Schema.isInt())
const atom = Schema.Union([text, Schema.Boolean, integer])
const decimal = Schema.Struct({
  kind:Schema.Literal("decimal"), scale:integer, lo:text, hi:text,
  rounding:optional(Schema.Literals(["refuse","toward_zero","half_even","half_away_from_zero","floor"])),
  additivity:optional(Schema.Struct({kind:Schema.Literals(["additive","semi_additive","non_additive"])})),
  unit:optional(Schema.Struct({system:Schema.Literals(["ucum","qudt"]),code:text})),
  currencySource:optional(Schema.Struct({links:optional(strings),property:text})),
})
const scalar = Schema.Union([
  Schema.Struct({kind:Schema.Literals(["bool","currency","date","instant","duration"])}),
  Schema.Struct({kind:Schema.Literal("text"),maxBytes:integer}),
  Schema.Struct({kind:Schema.Literal("int"),lo:integer,hi:integer}),
  Schema.Struct({kind:Schema.Literal("enum"),values:strings}),
  decimal,
])
type Value = typeof scalar.Type
  | {readonly kind:"option"; readonly inner:Value}
  | {readonly kind:"named"; readonly name:string; readonly inner:Value}
  | {readonly kind:"list"; readonly maxLen:number; readonly inner:Value}
  | {readonly kind:"record"; readonly members:readonly {readonly name:string; readonly type:Value}[]}
const inner = Schema.suspend(():Schema.Codec<Value> => DraftTypeSchema)
export const DraftTypeSchema = Schema.Union([
  scalar,
  Schema.Struct({kind:Schema.Literal("option"),inner}),
  Schema.Struct({kind:Schema.Literal("named"),name:text,inner}),
  Schema.Struct({kind:Schema.Literal("list"),maxLen:integer,inner}),
  Schema.Struct({kind:Schema.Literal("record"),members:Schema.Array(Schema.Struct({name:text,type:inner}))}),
])
export type DraftType = Mutable<Value>
export const DraftFieldSchema = Schema.Struct({
  name:text,type:DraftTypeSchema,marking:optional(text),
  collaborative:optional(Schema.Struct({driver:optional(Schema.Literals(["loro","yrs"])),checkpointAction:optional(text),presence:optional(Schema.Boolean)})),
})
export type DraftField = Mutable<typeof DraftFieldSchema.Type>
export const DraftLinkSchema = Schema.Struct({
  name:text,target:text,cardinality:Schema.Literals(["one","optional","many","oneOrMore"]),
})
export type DraftLink = Mutable<typeof DraftLinkSchema.Type>
export const DraftCollectionSchema = Schema.Struct({
  name:text,of:text,max:optional(integer),rowId:optional(text),order:optional(text),cascade:optional(Schema.Boolean),
})
export type DraftCollection = Mutable<typeof DraftCollectionSchema.Type>
export const DraftSeriesSchema = Schema.Struct({
  prefix:text,pad:optional(integer),property:optional(text),reset:optional(Schema.Literals(["none","yearly","monthly"])),
})
export type DraftSeries = Mutable<typeof DraftSeriesSchema.Type>
const display = Schema.Struct({
  label:optional(text),hidden:optional(Schema.Boolean),technical:optional(Schema.Boolean),
  values:optional(Schema.Record(text,Schema.Struct({label:text,tone:optional(Schema.Literals(["neutral","info","positive","warning","critical"]))}))),
})
const members = {name:text,fields:Schema.Array(DraftFieldSchema),links:Schema.Array(DraftLinkSchema),markings:optional(strings)}
export const DraftInterfaceSchema = Schema.Struct({...members,extends:optional(strings),disjointWith:optional(strings),description:optional(text)})
export type DraftInterface = Mutable<typeof DraftInterfaceSchema.Type>
export const DraftObjectSchema = Schema.Struct({
  ...members,implements:strings,extends:optional(text),consumption:optional(Schema.Literals(["unrestricted","affine","linear"])),
  unique:Schema.Array(strings),namingSeries:optional(DraftSeriesSchema),ownedRows:Schema.Array(DraftCollectionSchema),
  distinctFrom:optional(Schema.Array(Schema.Struct({target:text,reason:text}))),
  title:optional(text),description:optional(text),titleProperty:optional(text),summaryColumns:optional(strings),
  presentation:optional(Schema.Record(text,display)),
  catalog:optional(Schema.Struct({tier:Schema.Literals(["config","master"]),action:text,rows:Schema.Array(Schema.Struct({key:text,fields:Schema.JsonObject}))})),
  lifecycle:optional(Schema.Struct({states:strings,initial:text,endings:optional(Schema.Record(text,Schema.Literals(["completed","compensated","cancelled","breached_visible","resting"])))})),
})
export type DraftObject = Mutable<typeof DraftObjectSchema.Type>
export const DraftSettingSchema = Schema.Struct({key:text,type:DraftTypeSchema,value:atom,effectiveFrom:text,effectiveTo:optional(text)})
export type DraftSetting = Mutable<typeof DraftSettingSchema.Type>
export const declarationKinds = ["action","effect","expression","guard","refusal","rule","law","invariant","lifecycle","policy","marking","view","aggregate","observation","connector","ledger","noOverlap"] as const
export const DraftDeclarationSchema = Schema.Struct({
  kind:text.check(Schema.isMinLength(1)),id:text,owner:optional(text),spec:Schema.JsonObject,
})
export type DraftDeclaration<Kind extends string = string, Spec extends Schema.JsonObject = Schema.JsonObject> =
  Mutable<typeof DraftDeclarationSchema.Type> & {kind:Kind;spec:Spec}
export type KnownDeclaration = DraftDeclaration<typeof declarationKinds[number]>
export const DraftDomainSchema = Schema.Struct({
  name:optional(text),namespace:text,version:text,scope:Schema.Array(Schema.Literals(["org","tenant","workspace","environment","business_unit"])),
  access:text,timezone:optional(text),readerRoles:optional(strings),
  pack:optional(Schema.Struct({id:text,revision:optional(text),requires:optional(strings)})),
  objects:Schema.Array(DraftObjectSchema),interfaces:Schema.Array(DraftInterfaceSchema),settings:Schema.Array(DraftSettingSchema),
  declarations:Schema.Array(DraftDeclarationSchema),
})
export type DraftDomain = Mutable<typeof DraftDomainSchema.Type>

export const InstalledObjectSchema = Schema.Struct({
  name:text,binding:Schema.optional(text),fields:Schema.Array(DraftFieldSchema),links:Schema.Array(DraftLinkSchema),
})
export type InstalledObject = Mutable<typeof InstalledObjectSchema.Type>
export const SourceConditionSchema = Schema.Struct({field:Text,operator:Schema.Literals(["eq","ne","gt","ge","lt","le","present","empty"]),value:Text,other:Schema.optional(Bool)})
const sourceTest = {on:Schema.Array(Text).check(Schema.isMinLength(1)),conditions:Schema.Array(SourceConditionSchema).check(Schema.isMinLength(1),Schema.isMaxLength(14)),either:Schema.optional(Bool),off:Schema.optional(Bool)}
export const SourceTestSchema = Schema.Struct(sourceTest)
export type SourceTest = Mutable<typeof SourceTestSchema.Type>
export const SourceRuleSchema = Schema.Struct({object:Text,key:Text,label:Label,arabic:Schema.optional(Label),...sourceTest,
  source:Schema.optional(SourceTestSchema),next:Schema.optional(SourceTestSchema),before:Schema.optional(SourceTestSchema),by:Text,at:Text})
export type SourceRule = Mutable<typeof SourceRuleSchema.Type>

export const InstalledModuleSchema = Schema.Struct({
  namespace:text.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}$/)),digest:text.check(Schema.isPattern(/^[a-f0-9]{64}$/)),roles:strings,objects:Schema.Array(InstalledObjectSchema),
})
export type InstalledModule = Mutable<typeof InstalledModuleSchema.Type>

export const BlueprintSchema = Schema.Struct({sourceRules:Schema.optional(Schema.Array(SourceRuleSchema)),modules:Schema.optional(Schema.Array(InstalledModuleSchema)),domains:Schema.optional(Schema.Array(DraftDomainSchema)),objects:Schema.Array(CompanyObjectSchema),duties:Schema.Array(CompanyDutySchema),apps:Schema.Array(AppProjectionSchema),assignments:Schema.Array(AssignmentSchema),groups:Schema.optional(Schema.Array(GroupSchema))})
export type Blueprint = Mutable<typeof BlueprintSchema.Type>

export const PortableAppSchema = Schema.Struct({
  kind:Kind,accent:Accent,size:Schema.Number,titleField:Schema.optional(Text),summaryField:Schema.optional(Text),
  history:Schema.optional(Bool),icon:Schema.optional(Text),mark:Schema.optional(Schema.Literals(appMarks)),blocks:Schema.optional(Schema.Array(PageBlockSchema)),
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
