import { strict as assert } from "node:assert"
import type { AppDesign, AppTerm } from "../exact/blueprint.ts"
import type { Input as StudioInput, Pick as StudioPick, Term as StudioTerm, StudioPanel } from "../exact/studio-view.ts"
import type { Active } from "./studio-form.ts"
import { form } from "./studio-form.ts"
import { vocabulary as editVocabulary } from "./studio-vocabulary.ts"
import { checkVocabulary, pruneVocabulary } from "./studio-vocabulary.ts"
import { phraseView, studioIntent } from "../exact/intent.ts"

const pick = (id: string, label = id): StudioPick => ({id,label})
const terms: StudioTerm[] = [
  {id:"amount",kind:"int",flag:true},
  {id:"department",kind:"text",flag:false},
  {id:"approved",kind:"bool",flag:false},
  {id:"due_date",kind:"date",flag:false},
  {id:"approve",kind:"step",flag:false},
  {id:"review",kind:"step",flag:true},
]
const operators = ["present","eq","ne","gt","ge","lt","le"].map(id => pick(id))
function ruleFields(overrides: Record<string,string> = {}): StudioInput[] {
  const defs: Array<[string,string,StudioPick[]]> = [
    ["kind","condition",[pick("condition"),pick("different_creator"),pick("different_updater"),pick("different_both")]],
    ["on","edit",[pick("all","Every change"),pick("create","Create"),pick("edit","Edit"),pick("approve","Approve"),pick("review","Review")]],
    ["field","amount",[pick("amount","Amount"),pick("department","Department"),pick("approved","Approved"),pick("due_date","Due date")]],
    ["operator","ge",operators],
    ["value","10",[]],
    ["combine","all",[pick("all","All conditions"),pick("any","Any condition")]],
  ]
  for (const group of ["condition1_","condition2_","condition3_","when1_","when2_"]) {
    defs.push([group+"field","",[pick("","Remove"),pick("amount","Amount"),pick("department","Department"),pick("approved","Approved"),pick("due_date","Due date")]])
    defs.push([group+"operator","ge",operators])
    defs.push([group+"value","",[]])
  }
  defs.push(["label","",[]],["key","",[]])
  return defs.map(([key,value,options],index) => ({index,key,label:key,hint:"",value:overrides[key] ?? value,options,multiline:false}))
}
const termsAsText = (intent: ReturnType<typeof studioIntent>) => intent.words.map(word => word.text).join(" ")
const companyVocabulary: AppTerm[] = [
  {key:"record",en:"the leave request",fr:"la demande de congé",es:"la solicitud de permiso",ar:"طلب الإجازة"},
  {key:"field/department",en:"cost center",fr:"centre de coût",es:"centro de coste",ar:"مركز التكلفة"},
  {key:"action/approve",en:"approve",fr:"approuver",es:"aprobar",ar:"اعتماد"},
  {key:"role/manager",en:"manager",fr:"responsable",es:"responsable",ar:"مدير"},
  {key:"stage/submitted",en:"submitted",fr:"soumise",es:"enviada",ar:"مقدّمة"},
  {key:"stage/approved",en:"approved",fr:"approuvée",es:"aprobada",ar:"معتمدة"},
]
const visible = (intent: ReturnType<typeof studioIntent>) => intent.fields.map(field => field.key)

const moneyTerms: StudioTerm[] = [{id:"amount",kind:"money",flag:true}]
const moneyActions = ["open_receivable","record_report","record_credit","correct_credit","propose_allocation","open_shift"]
const moneyOperators = ["gt","ge","lt","le","eq","ne"]
function moneyFields(value = "1000.00", on = "open_receivable", operator = "le"): StudioInput[] {
  const defs: Array<[string,string,StudioPick[]]> = [
    ["on",on,moneyActions.map(id => pick(id))],
    ["operator",operator,moneyOperators.map(id => pick(id))],
    ["value",value,[]],
    ["label","Amount limit",[]],
    ["key","amount_limit",[]],
  ]
  return defs.map(([key,current,options],index) => ({index,key,label:key,hint:"",value:current,options,multiline:false}))
}
const moneyEn = studioIntent("rules","en","Receivables",moneyTerms,moneyFields())
const moneyFr = studioIntent("rules","fr","Créances",moneyTerms,moneyFields())
const moneyEs = studioIntent("rules","es","Cuentas por cobrar",moneyTerms,moneyFields())
const moneyAr = studioIntent("rules","ar","الذمم المدينة",moneyTerms,moneyFields())
assert.match(termsAsText(moneyEn),/For opening a receivable , require an amount at most 1000.00 in the transaction currency/)
assert.doesNotMatch(termsAsText(moneyEn),/USD/)
assert(termsAsText(moneyEn).endsWith("currency."))
assert.match(termsAsText(moneyFr),/Pour ouvrir une créance , le montant doit être au plus 1000.00 dans la devise de la transaction/)
assert.match(termsAsText(moneyEs),/Para abrir una cuenta por cobrar , el importe debe ser como máximo 1000.00 en la moneda de la transacción/)
assert.match(termsAsText(moneyAr),/عند فتح ذمم مدينة ، يجب أن يكون المبلغ على الأكثر 1000.00 بعملة المعاملة/)
const cashMoney = studioIntent("rules","en","Cash",moneyTerms,moneyFields("123.45","open_shift","ge"))
const cashMoneyFrench = studioIntent("rules","fr","Caisse",moneyTerms,moneyFields("123.45","open_shift","ge"))
assert.match(termsAsText(cashMoney),/in the till currency/)
assert.match(termsAsText(cashMoneyFrench),/dans la devise de caisse/)
const unsupportedLocaleMoney = studioIntent("rules","zh","Receivables",moneyTerms,moneyFields(),companyVocabulary)
assert.match(termsAsText(unsupportedLocaleMoney),/For opening a receivable/)
const customMoneyPhrase = studioIntent("rules","zh","Receivables",moneyTerms,moneyFields(),[{key:"action/open_receivable",en:"requesting approval",fr:"",es:"",ar:""}])
assert.match(termsAsText(customMoneyPhrase),/For requesting approval/)
const unsupportedLocaleRule = studioIntent("rules","zh","Leave Request",terms,ruleFields({field:"department",operator:"eq",value:"Finance"}))
assert.match(termsAsText(unsupportedLocaleRule),/For editing records , require that/)
assert.equal(unsupportedLocaleRule.words.flatMap(word => word.input).find(input => input.key === "field")?.value,"department")
const moneyValueToken = moneyEn.words.flatMap(word => word.input).find(input => input.key === "value")!
assert.equal(moneyValueToken.value,"1000.00")
for (const invalid of ["","-1","+1","1.234","1e3","1,000.00",".","01","100000000.01"]) {
  assert.notEqual(studioIntent("rules","en","Receivables",moneyTerms,moneyFields(invalid)).warning,"")
}
const moneyOperatorToken = moneyFr.words.flatMap(word => word.input).find(input => input.key === "operator")!
assert.deepEqual(moneyOperatorToken.options.map(option => option.id),moneyOperators)
assert.equal(moneyOperatorToken.options.find(option => option.id === "le")?.label,"au plus")


for (const [locale,placeholder] of [["en","choose a comparison"],["fr","choisir une comparaison"],["es","elige una comparación"],["ar","اختر المقارنة"]] as const) {
  const view=studioIntent("rules",locale,"Requests",terms,ruleFields({operator:"present"}))
  assert(view.warning && view.words.some(word=>word.text===placeholder && word.input[0]?.key==="operator"))
}
const initial = ruleFields({field:"department",operator:"eq",value:"Finance",condition1_field:"approved",condition1_operator:"eq",condition1_value:"true"})
const english = studioIntent("rules","en","Leave Request",terms,initial)
const french = studioIntent("rules","fr","Leave Request",terms,initial)
const spanish = studioIntent("rules","es","Leave Request",terms,initial)
const arabic = studioIntent("rules","ar","Leave Request",terms,initial)
for (const intent of [english,french,spanish,arabic]) {
  const slots = intent.words.flatMap(word => word.input)
  for (const [key,value] of [["field","department"],["operator","eq"],["value","Finance"],["condition1_field","approved"],["condition1_value","true"]]) {
    assert.equal(slots.find(slot => slot.key === key)?.value,value,`${key} token survives locale rendering`)
  }
  assert.ok(intent.warning === "",`complete ${intent.label} rule has no warning`)
}
assert.match(termsAsText(english),/For editing records , require that/)
assert.match(termsAsText(french),/Pour la modification , vérifier que/)
assert.match(termsAsText(spanish),/Para editar registros , exigir que/)
assert.match(termsAsText(arabic),/عند تعديل السجلات ، شرط الحقول :/)
assert.notEqual(english.words.find(word => word.id.startsWith("operator/"))?.text,french.words.find(word => word.id.startsWith("operator/"))?.text)

const all = studioIntent("rules","en","Leave Request",terms,ruleFields({condition1_field:"approved",condition1_operator:"eq",condition1_value:"true",combine:"all",when1_field:"amount",when1_operator:"ge",when1_value:"10"}))
assert.match(termsAsText(all),/^Only when Amount is at least 10 , for editing records/)
assert.match(termsAsText(all),/and Approved equals true/)
const any = studioIntent("rules","en","Leave Request",terms,ruleFields({condition1_field:"approved",condition1_operator:"eq",condition1_value:"true",condition2_field:"department",condition2_operator:"eq",condition2_value:"Finance",combine:"any"}))
assert.match(termsAsText(any),/or Department equals Finance/)
const twoGuards = studioIntent("rules","es","Leave Request",terms,ruleFields({when1_field:"amount",when1_operator:"ge",when1_value:"10",when2_field:"approved",when2_operator:"eq",when2_value:"true"}))
assert.match(termsAsText(twoGuards),/^Solo si Amount es al menos 10 y Approved es igual a verdadero , para/)
const arabicConditions = studioIntent("rules","ar","طلبات الإجازة",terms,ruleFields({condition1_field:"approved",condition1_operator:"eq",condition1_value:"true",condition2_field:"department",condition2_operator:"eq",condition2_value:"Finance",combine:"any",when1_field:"amount",when1_operator:"ge",when1_value:"10"}))
assert.match(termsAsText(arabicConditions),/^فقط عندما Amount على الأقل 10 ، عند تعديل السجلات ، شرط الحقول : Amount على الأقل 10 أو Approved يساوي نعم أو Department يساوي Finance/)
assert.equal(arabicConditions.words.flatMap(word => word.input).find(field => field.key === "operator")?.options.find(option => option.id === "eq")?.label,"يساوي")

for (const [kind,phrase] of [
  ["different_creator","the record they created"],
  ["different_updater","the record they last edited"],
  ["different_both","the record they created or last edited"],
] as const) {
  const view = studioIntent("rules","en","Leave Request",terms,ruleFields({kind,on:"approve"}))
  assert.match(termsAsText(view),new RegExp(phrase,"i"))
  assert.deepEqual(visible(view).filter(key => ["field","operator","value","combine","condition1_field"].includes(key)),[])
  assert.ok(view.fields.some(field => field.key === "on" && !field.options.some(o => o.id === "all" || o.id === "create")))
}
const customEnglishActor = studioIntent("rules","en","Leave requests",terms,ruleFields({kind:"different_creator",on:"approve"}),companyVocabulary)
const customFrenchActor = studioIntent("rules","fr","Leave requests",terms,ruleFields({kind:"different_creator",on:"approve"}),companyVocabulary)
const customSpanishActor = studioIntent("rules","es","Leave requests",terms,ruleFields({kind:"different_creator",on:"approve"}),companyVocabulary)
const customArabicActor = studioIntent("rules","ar","Leave requests",terms,ruleFields({kind:"different_creator",on:"approve"}),companyVocabulary)
assert.match(termsAsText(customEnglishActor),/No one may approve the leave request they created/)
assert.match(termsAsText(customFrenchActor),/Personne ne peut approuver si la personne qui agit a créé la demande de congé/)
assert.match(termsAsText(customSpanishActor),/Nadie puede aprobar si quien actúa creó la solicitud de permiso/)
assert.match(termsAsText(customArabicActor),/لا يجوز تنفيذ اعتماد إذا كان منفّذ الإجراء هو من أنشأ طلب الإجازة/)
const customField = studioIntent("rules","ar","Leave requests",terms,ruleFields({field:"department",operator:"eq",value:"Finance"}),companyVocabulary)
const fieldToken = customField.words.flatMap(word => word.input).find(input => input.key === "field")!
assert.equal(fieldToken.value,"department")
assert.equal(fieldToken.options.find(option => option.id === "department")?.label,"مركز التكلفة")
assert.ok(fieldToken.options.some(option => option.id === "department"))
const customActionToken = customEnglishActor.words.flatMap(word => word.input).find(input => input.key === "on")!
assert.equal(customActionToken.value,"approve")
assert.equal(customActionToken.options.find(option => option.id === "approve")?.label,"approve")
const pluralTitleActor = studioIntent("rules","en","Leave requests",terms,ruleFields({kind:"different_creator",on:"approve"}))
assert.match(termsAsText(pluralTitleActor),/the record they created/)
assert.doesNotMatch(termsAsText(pluralTitleActor),/requests they created/)
const arabicActor = studioIntent("rules","ar","طلبات الإجازة",terms,ruleFields({kind:"different_both",on:"approve"}))
assert.match(termsAsText(arabicActor),/لا يجوز تنفيذ approve على سجل أنشأه منفّذ الإجراء أو كان آخر من عدّله/)
const frenchActor = studioIntent("rules","fr","Demande de congé",terms,ruleFields({kind:"different_both",on:"edit"}))
assert.match(termsAsText(frenchActor),/un dossier créé ou modifié en dernier par la personne qui agit/)
const spanishActor = studioIntent("rules","es","Solicitud de permiso",terms,ruleFields({kind:"different_creator",on:"approve"}))
assert.match(termsAsText(spanishActor),/un registro creado por quien realiza esta acción/)
assert.equal(studioIntent("rules","en","Leave Request",terms,ruleFields({kind:"different_creator",on:"create"})).warning.startsWith("Choose Edit"),true)
assert.equal(studioIntent("rules","en","Leave Request",terms,ruleFields({kind:"different_creator",on:"review"})).warning.startsWith("This step already checks"),true)

const operatorsFor = (id: string) => {
  const v = studioIntent("rules","en","Leave Request",terms,ruleFields({field:id,operator:"present"}))
  return v.fields.find(field => field.key === "operator")?.options.map(o => o.id)
}
assert.deepEqual(operatorsFor("amount"),["eq","ne","gt","ge","lt","le"])
assert.deepEqual(operatorsFor("department"),["present","eq","ne"])
for (const id of ["approved","due_date"]) assert.deepEqual(operatorsFor(id),["eq","ne"])
for (const id of ["amount","approved","due_date"]) assert.match(studioIntent("rules","en","Leave Request",terms,ruleFields({field:id,operator:"present"})).warning,/operator supported/)
const present = studioIntent("rules","en","Leave Request",terms,ruleFields({field:"department",operator:"present"}))
assert.ok(!visible(present).includes("value"))
const boolean = studioIntent("rules","en","Leave Request",terms,ruleFields({field:"approved",operator:"eq",value:"true"}))
assert.deepEqual(boolean.fields.find(field => field.key === "value")?.options.map(o => o.label),["true","false"])
const blank = studioIntent("rules","en","Leave Request",terms,ruleFields({field:"",operator:"",value:""}))
assert.match(blank.warning,/Complete this sentence/)
const badOperator = studioIntent("rules","en","Leave Request",terms,ruleFields({field:"department",operator:"gt",value:"Finance"}))
assert.match(badOperator.warning,/Choose an operator supported/)
assert.ok(blank.add.some(action => action.id === "condition1_field"))
assert.ok(!visible(blank).includes("condition1_operator"))
const guarded = studioIntent("rules","en","Leave Request",terms,ruleFields({when1_field:"amount",when1_operator:"ge",when1_value:"10"}))
assert.ok(guarded.fields.some(field => field.key === "when1_operator"))
assert.ok(guarded.add.some(action => action.id === "when2_field"))

const assignmentFields: StudioInput[] = [
  {index:0,key:"user",label:"Person",hint:"",value:"sam",options:[pick("sam","Sam"),pick("kim","Kim")],multiline:false},
  {index:1,key:"duty",label:"Duty",hint:"",value:"reviewer",options:[pick("reviewer","Reviewer"),pick("editor","Editor")],multiline:false},
  {index:2,key:"members",label:"Assign a list instead",hint:"",value:"",options:[],multiline:true},
]
const assignmentWords = {
  en:"Assign the Reviewer duty to Sam across the company.",
  fr:"Attribuer le rôle Reviewer à Sam dans toute l’entreprise.",
  es:"Asignar el rol Reviewer a Sam en toda la empresa.",
  ar:"إسناد واجب Reviewer إلى Sam على مستوى الشركة.",
} as const
for (const locale of ["en","fr","es","ar"] as const) {
  const intent=studioIntent("people",locale,"Leave requests",terms,assignmentFields)
  assert.equal(termsAsText(intent),assignmentWords[locale])
  assert.deepEqual(intent.fields.map(field=>field.key),["user","duty","members"])
  assert.deepEqual(intent.fields.find(field=>field.key==="duty")?.options.map(item=>item.label),["Reviewer","Editor"])
  assert.equal(intent.warning,"")
}
const listed = studioIntent("people","en","Leave requests",terms,assignmentFields.map(f=>f.key==="members"?{...f,value:"Kim"}:f))
assert.equal(termsAsText(listed),"Assign the Reviewer duty to the people listed below across the company.")
assert.deepEqual(listed.fields.map(field=>field.key),["duty","members"])
const translatedAssignment = studioIntent("people","fr","Demandes",terms,assignmentFields,[{key:"duty/reviewer",en:"Reviewer",fr:"réviseuse",es:"",ar:""}])
assert.match(termsAsText(translatedAssignment),/réviseuse/)
assert.match(studioIntent("people","en","Leave requests",terms,assignmentFields.map(field=>field.key==="user"?{...field,value:""}:field)).warning,/Choose a person and duty/)
const workflowFields: StudioInput[] = [
  {index:0,key:"role",label:"Role",hint:"",value:"manager",options:[pick("manager","Manager")],multiline:false},
  {index:1,key:"label",label:"Action",hint:"",value:"Approve leave",options:[],multiline:false},
  {index:2,key:"from",label:"From",hint:"",value:"submitted",options:[pick("submitted","Submitted")],multiline:false},
  {index:3,key:"to",label:"To",hint:"",value:"approved",options:[],multiline:false},
  {index:4,key:"independent",label:"Review",hint:"",value:"yes",options:[],multiline:false},
  {index:5,key:"key",label:"Action key",hint:"",value:"approve",options:[],multiline:false},
  ...ruleFields().filter(field => field.key.startsWith("when")),
]
const workflow = studioIntent("workflow","en","Leave Request",terms,workflowFields)
const arabicWorkflow = studioIntent("workflow","ar","طلبات الإجازة",terms,workflowFields)
const customWorkflow = studioIntent("workflow","fr","Demandes",[{id:"approve",kind:"current",flag:false}],workflowFields,companyVocabulary)
assert.equal(workflow.warning,"")
assert.equal(arabicWorkflow.warning,"")
assert.match(termsAsText(arabicWorkflow),/يحقّ للدور Manager تنفيذ Approve leave من المرحلة Submitted إلى المرحلة approved بشرط/)
assert.match(termsAsText(customWorkflow),/Une personne avec le rôle responsable peut exécuter approuver de l’étape soumise à l’étape approuvée/)
const customRoleToken = customWorkflow.words.flatMap(word => word.input).find(input => input.key === "role")!
assert.equal(customRoleToken.value,"manager")
assert.equal(customRoleToken.options.find(option => option.id === "manager")?.label,"responsable")
assert.equal(customWorkflow.words.flatMap(word => word.input).find(input => input.key === "label")?.value,"Approve leave")
const unassignedEnglish = studioIntent("workflow","en","Leave Request",terms,workflowFields.map(field => field.key === "independent" ? {...field,value:"no"} : field))
const unassignedFrench = studioIntent("workflow","fr","Demande de congé",terms,workflowFields.map(field => field.key === "independent" ? {...field,value:"no"} : field))
const unassignedSpanish = studioIntent("workflow","es","Solicitud de permiso",terms,workflowFields.map(field => field.key === "independent" ? {...field,value:"no"} : field))
const unassignedArabic = studioIntent("workflow","ar","طلب إجازة",terms,workflowFields.map(field => field.key === "independent" ? {...field,value:"no"} : field))
assert.match(termsAsText(unassignedEnglish),/subject to the company’s rules/)
assert.match(termsAsText(unassignedFrench),/selon les règles de l’entreprise/)
assert.match(termsAsText(unassignedSpanish),/según las reglas de la empresa/)
assert.match(termsAsText(unassignedArabic),/وفقًا لقواعد الشركة/)
assert.match(termsAsText(workflow),/A person with the role Manager may perform Approve leave from Submitted to approved only if they are neither the creator nor last editor of the record/)
const guardedWorkflow = studioIntent("workflow","fr","Demande de congé",terms,workflowFields.map(field => field.key === "when1_field" ? {...field,value:"amount"} : field.key === "when1_value" ? {...field,value:"10"} : field))
assert.match(termsAsText(guardedWorkflow),/^Uniquement si Amount vaut au moins 10 , une personne/)
for (const intent of [guardedWorkflow,arabicWorkflow,workflow,english,french]) {
  const displayed = phraseView(intent).words
  assert.deepEqual(displayed.flatMap(w => w.input),intent.words.flatMap(w => w.input))
  assert.equal(displayed.map(w => w.text + w.suffix).join(" "),termsAsText(intent).replace(/ ([.,،])/g,"$1"))
  assert(!displayed.some(w => !w.input.length && [".",",","،"].includes(w.text)))
}
const incompleteWorkflow = studioIntent("workflow","en","Leave Request",terms,workflowFields.map(field => field.key === "role" ? {...field,value:""} : field))
assert.match(incompleteWorkflow.warning,/Complete this sentence/)
const connectionTerms: StudioTerm[]=[{id:"connect/approved/draft",kind:"current",flag:false}]
const connectionFields: StudioInput[]=[
  {index:0,key:"label",label:"Action",hint:"",value:"",options:[],multiline:false},
  {index:1,key:"key",label:"Action key",hint:"",value:"",options:[],multiline:false},
  {index:2,key:"role",label:"Duty",hint:"",value:"reviewer",options:[pick("reviewer","Reviewer")],multiline:false},
  {index:3,key:"from",label:"From",hint:"",value:"approved",options:[pick("approved","Approved")],multiline:false},
  {index:4,key:"to",label:"To",hint:"",value:"draft",options:[pick("draft","Draft")],multiline:false},
  {index:5,key:"independent",label:"Independent",hint:"",value:"no",options:[],multiline:false},
  {index:6,key:"task",label:"Task",hint:"",value:"yes",options:[pick("yes","Yes"),pick("no","No")],multiline:false},
]
const connectionRoute={en:"from approved to Draft",fr:"de l’étape approuvée à l’étape Draft",es:"desde la etapa aprobada hasta la etapa Draft",ar:"من المرحلة معتمدة إلى المرحلة Draft"} as const
const connectionTask={en:"Show this step in My work and Needs attention",fr:"Afficher cette étape dans Mon travail et À traiter",es:"Mostrar este paso en Mi trabajo y Pendientes",ar:"اعرض هذه الخطوة في عملي والمهام المطلوبة"} as const
for(const locale of ["en","fr","es","ar"] as const){
  const intent=studioIntent("workflow",locale,"Leave requests",connectionTerms,connectionFields,companyVocabulary)
  assert.equal(intent.warning,locale==="en"?"Name this action to complete the connection.":locale==="fr"?"Nommez cette action pour terminer la connexion.":locale==="es"?"Asigna un nombre a la acción para completar la conexión.":"سمّ هذا الإجراء لإكمال الربط.")
  assert.deepEqual(intent.fields.map(field=>field.key),["label","key","role","independent","task"])
  assert.match(termsAsText(intent),/approved|approuvée|aprobada|معتمدة/)
  const completed=studioIntent("workflow",locale,"Leave requests",connectionTerms,connectionFields.map(field=>field.key==="label"?{...field,value:"Reopen"}:field),companyVocabulary)
  assert.equal(completed.warning,"")
  assert.equal(termsAsText(completed).split(connectionRoute[locale]).length,2,termsAsText(completed))
  assert.ok(termsAsText(completed).includes(connectionTask[locale]),termsAsText(completed))
  assert(!completed.words.some(w=>w.input.some(i=>i.key==="from"||i.key==="to")))
  const task=completed.words.flatMap(word=>word.input).find(input=>input.key==="task")!
  assert.equal(task.value,"yes")
  assert.deepEqual(task.options.map(item=>item.id),["yes","no"])
  const optional=studioIntent("workflow",locale,"Leave requests",connectionTerms,connectionFields.map(field=>field.key==="task"?{...field,value:"no"}:field),companyVocabulary)
  assert.ok(termsAsText(optional).includes({en:"only on the record",fr:"uniquement sur le dossier",es:"solo en el registro",ar:"في السجل فقط"}[locale]))
}

const dataFields: StudioInput[] = [
  {index:0,key:"label",label:"Step label",hint:"",value:"Normalize name",options:[],multiline:false},
  {index:1,key:"key",label:"Step key",hint:"",value:"normalize_name",options:[],multiline:false},
  {index:2,key:"field",label:"Target field",hint:"",value:"department",options:[pick("department","Department"),pick("approved","Approved")],multiline:false},
  {index:3,key:"operation",label:"Operation",hint:"",value:"replace",options:["trim","lower","upper","replace","prefix","suffix","copy","require","reject"].map(id=>pick(id)),multiline:false},
  {index:4,key:"value",label:"Value or source field",hint:"",value:"Corp",options:[],multiline:false},
  {index:5,key:"replacement",label:"Replace with",hint:"",value:"Company",options:[],multiline:false},
  ...ruleFields().filter(field=>field.key.startsWith("when")).map((field,index)=>({...field,index:index+6})),
]
const dataTerms: StudioTerm[]=[
  {id:"department",kind:"text",flag:false},{id:"approved",kind:"bool",flag:false},
]
const dataIntents=(locale:"en"|"fr"|"es"|"ar",operation="replace",extra:Record<string,string>={})=>studioIntent("data",locale,"Leave requests",dataTerms,
  dataFields.map(field=>({...field,value:extra[field.key]??(field.key==="operation"?operation:field.value)})),
  [{key:"field/department",en:"Department",fr:"Service",es:"Departamento",ar:"القسم"}])
const dataEn=dataIntents("en")
const dataFr=dataIntents("fr")
const dataEs=dataIntents("es")
const dataAr=dataIntents("ar")
assert.match(termsAsText(dataEn),/For each row replace Corp with Company in Department/)
assert.match(termsAsText(dataFr),/Pour chaque ligne remplacer Corp par Company dans Service/)
assert.match(termsAsText(dataEs),/Para cada fila reemplazar Corp por Company en Departamento/)
assert.match(termsAsText(dataAr),/لكل صف استبدل Corp بـ Company في القسم/)
for (const intent of [dataEn,dataFr,dataEs,dataAr]) {
  assert.equal(intent.warning,"")
  assert.deepEqual(visible(intent),["label","key","field","operation","value","replacement"])
}
assert.match(termsAsText(dataIntents("en","copy",{value:"approved"})),/copy from Approved into Department/)
assert.deepEqual(visible(dataIntents("en","copy",{value:"approved"})),["label","key","field","operation","value"])
assert.match(termsAsText(dataIntents("en","require",{value:""})),/require a non-blank value in Department/)
assert.match(termsAsText(dataIntents("en","reject",{value:""})),/reject a blank value in Department/)
for (const operation of ["require","reject"]) {
  const blank=dataIntents("en",operation,{value:""})
  assert(visible(blank).includes("value"))
  assert.equal(blank.words.flatMap(word=>word.input).filter(input=>input.key==="value").length,1)
}
assert.deepEqual(visible(dataIntents("en","trim")),["label","key","field","operation"])
assert.match(termsAsText(dataIntents("en","prefix",{value:"leave-"})),/add a prefix leave- to Department/)
const conditionalData=dataIntents("fr","replace",{when1_field:"department",when1_operator:"eq",when1_value:"Finance"})
assert.match(termsAsText(conditionalData),/uniquement si Service est égal à Finance/)
assert.deepEqual(visible(conditionalData),["label","key","field","operation","value","replacement","when1_field","when1_operator","when1_value"])
const incompleteData=dataIntents("en","replace",{value:""})
assert.match(incompleteData.warning,/Complete this sentence/)
const unsupportedData=dataFields.map(field=>field.key==="operation"?{...field,value:"unknown"}:field)
assert.match(studioIntent("data","en","Leave requests",dataTerms,unsupportedData).warning,/Complete this sentence/)

const vocabularyApp: AppDesign = {
  id:"vocabulary-check",source:"company_vocabulary",name:"Vocabulary",bindings:{manager:"company_vocabulary_manager"},title:"Vocabulary",space:"work",accent:"indigo",size:1,kind:"records",pipeline:null,destinations:{},
  model:{fields:[{key:"department",label:"Department",kind:"text",required:false}],roles:[{key:"manager",label:"Manager",create:true,edit:true}],rules:[],initial:"draft",
    steps:[{key:"approve",label:"Approve",from:"draft",to:"approved",role:"manager",independent:false}]},
  vocabulary:[{key:"record",en:"the request",fr:"",es:"",ar:""}],
}
checkVocabulary(vocabularyApp)
const translatedApp: AppDesign = {...vocabularyApp,vocabulary:[{key:"record",en:"",fr:"la demande",es:"",ar:""}]}
const vocabularyPanel = {section:"vocabulary",item:"record",fields:[],controls:[],notes:[],rows:[]} as unknown as StudioPanel
const vocabularyForm = form(vocabularyPanel)
editVocabulary(vocabularyForm,{app:translatedApp} as unknown as Active)
assert.equal(vocabularyPanel.rows.find(row => row.id === "record")?.tag,"la demande")
assert.deepEqual(vocabularyPanel.fields.map(field => field.key),["en","fr","es","ar"])
assert.deepEqual(vocabularyPanel.controls.map(control => control.id),["save","clear"])
assert.equal(studioIntent("rules","fr","Vocabulary",terms,ruleFields({kind:"different_creator",on:"approve"}),vocabularyApp.vocabulary).words.find(word => word.input.some(input => input.key === "kind"))?.text,"un dossier créé par la personne qui agit")
assert.throws(() => checkVocabulary({...vocabularyApp,vocabulary:[...vocabularyApp.vocabulary!,...vocabularyApp.vocabulary!]}),/repeats a term/)
assert.throws(() => checkVocabulary({...vocabularyApp,vocabulary:[{key:"field/missing",en:"Missing",fr:"",es:"",ar:""}]}),/unknown term/)
assert.throws(() => checkVocabulary({...vocabularyApp,vocabulary:[{key:"record",en:"",fr:"",es:"",ar:""}]}),/at least one translation/)
assert.throws(() => checkVocabulary({...vocabularyApp,vocabulary:[{key:"record",en:"x".repeat(81),fr:"",es:"",ar:""}]}),/too long/)
assert.throws(() => checkVocabulary({...vocabularyApp,vocabulary:[{key:"record",en:"ok\u0000bad",fr:"",es:"",ar:""}]}),/control characters/)
const staleVocabulary = {...vocabularyApp,vocabulary:[...vocabularyApp.vocabulary!,{key:"field/retired",en:"Old field",fr:"",es:"",ar:""}]}
pruneVocabulary(staleVocabulary)
assert.deepEqual(staleVocabulary.vocabulary?.map(term => term.key),["record"])
const arabicIncomplete = studioIntent("rules","ar","طلبات الإجازة",terms,ruleFields({field:"",operator:"",value:""}))
assert.match(arabicIncomplete.warning,/أكمل العبارة/)
console.log("Studio intent sentence checks passed")
