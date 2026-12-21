import { parseExpression, ExpressionError } from "./expression.ts"
import type { DraftType } from "./studio-schema.ts"
import { supportsComparison } from "./record-model.ts"
import type { Input, Pick, Term } from "./studio-view.ts"
import { behaviorText } from "./behavior-locale.ts"
import { amountInMinorUnits, maximumInMinorUnits, type AppTerm } from "./blueprint.ts"

export type IntentWord = { id: string; text: string; input: Input[] }
export type IntentAdd = { id: string; label: string; index: number; value: string }
export type Intent = {
  label: string
  warning: string
  words: IntentWord[]
  add: IntentAdd[]
  fields: Input[]
}

export function phraseView(intent: Intent) {
  const words: (IntentWord & { suffix:string })[] = []
  for (const word of intent.words) {
    const previous = words.at(-1)
    if (previous && !word.input.length && [".",",","،"].includes(word.text)) previous.suffix += word.text
    else words.push({...word,suffix:""})
  }
  return {...intent,words}
}

type Wording = typeof english
const english = {
  label:"Intent",check:"require that",choose:"choose an action",subject:"No one may",scope:"For",all:"every change",
  create:"creating records",edit:"editing records",creator:(_title:string) => "the record they created",
  updater:(_title:string) => "the record they last edited",
  both:(_title:string) => "the record they created or last edited",
  when:"only when",and:"and",or:"or",positive:"true",negative:"false",
  taskLead:"Show this step",taskOptions:{yes:"in My work and Needs attention",no:"only on the record"},
  actionRequired:"Name this action to complete the connection.",destinationRequired:"Choose a destination stage.",
  condition:"Add condition",guard:"Only when",remove:"Remove",comparison:"choose a comparison",value:"value",editing:"edit",
  roleLead:"A person with the role",can:"may perform",from:"from",to:"to",step:"name this action",stage:"next stage",
  assign:"Assign the",duty:"duty to",companyScope:"across the company",person:"Choose a person and duty.",
  independent:"only if they are neither the creator nor last editor of the record",assigned:"subject to the company’s rules",
  incomplete:"Complete this sentence by choosing a field, operator, value and action, or remove the unfinished condition.",
  invalid:"Choose Edit or a workflow action. A new record has no previous creator or editor.",
  duplicate:"This step already checks for a different creator and last editor first. Remove this duplicate rule or turn off the step's built-in check.",
  unsupported:"Choose an operator supported by the selected field.",
  moneyError:"Enter an unsigned amount with up to two decimal places.",
  operators:{present:"has a value",eq:"equals",ne:"differs from",gt:"is above",ge:"is at least",lt:"is below",le:"is at most"},
  pipeline:{start:"For each row",
    with:"with",from:"from",into:"into",onlyWhen:"only when",requireBlank:"a non-blank value",rejectBlank:"a blank value",exact:"the exact value",
    operations:{trim:"trim spaces in",lower:"convert to lowercase in",upper:"convert to uppercase in",replace:"replace",prefix:"add a prefix",suffix:"add a suffix",copy:"copy",require:"require",reject:"reject"},
    in:"in",to:"to",operationOptions:{trim:"Trim spaces",lower:"Lowercase",upper:"Uppercase",replace:"Replace",prefix:"Add a prefix",suffix:"Add a suffix",copy:"Copy field",require:"Require value",reject:"Reject value"}},
}
const french: Wording = {
  label:"Intention",check:"vérifier que",choose:"choisir une action",subject:"Personne ne peut",scope:"Pour",all:"chaque modification",
  create:"la création",edit:"la modification",
  creator:() => "un dossier créé par la personne qui agit",
  updater:() => "un dossier modifié en dernier par la personne qui agit",
  both:() => "un dossier créé ou modifié en dernier par la personne qui agit",
  when:"uniquement si",and:"et",or:"ou",positive:"vrai",negative:"faux",
  taskLead:"Afficher cette étape",taskOptions:{yes:"dans Mon travail et À traiter",no:"uniquement sur le dossier"},
  actionRequired:"Nommez cette action pour terminer la connexion.",destinationRequired:"Choisissez une étape de destination.",
  condition:"Ajouter une condition",guard:"Uniquement si",remove:"Retirer",comparison:"choisir une comparaison",value:"valeur",editing:"modifier",
  roleLead:"Une personne avec le rôle",can:"peut exécuter",from:"de l’étape",to:"à l’étape",step:"nommer cette action",stage:"étape suivante",
  assign:"Attribuer le rôle",duty:"à",companyScope:"dans toute l’entreprise",person:"Choisissez une personne et un rôle.",
  independent:"à condition de ne pas avoir créé le dossier ni l’avoir modifié en dernier",assigned:"selon les règles de l’entreprise",
  incomplete:"Complétez la phrase : choisissez chaque champ, opérateur, valeur et action requis, ou retirez la condition inachevée.",
  invalid:"Choisissez Modifier ou une action du processus. Un nouveau dossier n’a pas encore d’auteur ni de dernier éditeur.",
  duplicate:"Cette étape vérifie déjà que l’auteur et le dernier éditeur sont différents. Retirez cette règle en double ou désactivez la vérification intégrée.",
  unsupported:"Choisissez un opérateur compatible avec le champ sélectionné.",
  moneyError:"Saisissez un montant positif avec au plus deux décimales.",
  operators:{present:"a une valeur",eq:"est égal à",ne:"est différent de",gt:"est supérieur à",ge:"vaut au moins",lt:"est inférieur à",le:"vaut au plus"},
  pipeline:{start:"Pour chaque ligne",
    with:"par",from:"depuis",into:"dans",onlyWhen:"uniquement si",requireBlank:"une valeur non vide",rejectBlank:"une valeur vide",exact:"la valeur exacte",
    operations:{trim:"supprimer les espaces dans",lower:"convertir en minuscules dans",upper:"convertir en majuscules dans",replace:"remplacer",prefix:"ajouter un préfixe",suffix:"ajouter un suffixe",copy:"copier",require:"exiger",reject:"rejeter"},
    in:"dans",to:"à",operationOptions:{trim:"Supprimer les espaces",lower:"Minuscules",upper:"Majuscules",replace:"Remplacer",prefix:"Ajouter un préfixe",suffix:"Ajouter un suffixe",copy:"Copier un champ",require:"Exiger une valeur",reject:"Rejeter une valeur"}},
}
const spanish: Wording = {
  label:"Intención",check:"exigir que",choose:"elegir una acción",subject:"Nadie puede",scope:"Para",all:"cada cambio",
  create:"crear registros",edit:"editar registros",
  creator:() => "un registro creado por quien realiza esta acción",
  updater:() => "un registro modificado por última vez por quien realiza esta acción",
  both:() => "un registro creado o modificado por última vez por quien realiza esta acción",
  when:"solo si",and:"y",or:"o",positive:"verdadero",negative:"falso",
  taskLead:"Mostrar este paso",taskOptions:{yes:"en Mi trabajo y Pendientes",no:"solo en el registro"},
  actionRequired:"Asigna un nombre a la acción para completar la conexión.",destinationRequired:"Elige una etapa de destino.",
  condition:"Añadir condición",guard:"Solo si",remove:"Quitar",comparison:"elige una comparación",value:"valor",editing:"editar",
  roleLead:"Una persona con el rol",can:"puede ejecutar",from:"desde la etapa",to:"hasta la etapa",step:"nombra esta acción",stage:"siguiente etapa",
  assign:"Asignar el rol",duty:"a",companyScope:"en toda la empresa",person:"Elige una persona y un rol.",
  independent:"solo si no creó ni modificó el registro por última vez",assigned:"según las reglas de la empresa",
  incomplete:"Completa la frase: elige cada campo, operador, valor y acción necesarios, o quita la condición incompleta.",
  invalid:"Elige Editar o una acción del flujo. Un registro nuevo todavía no tiene creador ni último editor.",
  duplicate:"Este paso ya comprueba que la persona sea distinta del creador y del último editor. Quita esta regla duplicada o desactiva la comprobación integrada.",
  unsupported:"Elige un operador compatible con el campo seleccionado.",
  moneyError:"Introduce un importe sin signo y con un máximo de dos decimales.",
  operators:{present:"tiene un valor",eq:"es igual a",ne:"es distinto de",gt:"es mayor que",ge:"es al menos",lt:"es menor que",le:"es como máximo"},
  pipeline:{start:"Para cada fila",
    with:"por",from:"desde",into:"en",onlyWhen:"solo si",requireBlank:"un valor no vacío",rejectBlank:"un valor vacío",exact:"el valor exacto",
    operations:{trim:"quitar espacios en",lower:"convertir a minúsculas en",upper:"convertir a mayúsculas en",replace:"reemplazar",prefix:"añadir un prefijo",suffix:"añadir un sufijo",copy:"copiar",require:"exigir",reject:"rechazar"},
    in:"en",to:"a",operationOptions:{trim:"Quitar espacios",lower:"Minúsculas",upper:"Mayúsculas",replace:"Reemplazar",prefix:"Añadir un prefijo",suffix:"Añadir un sufijo",copy:"Copiar un campo",require:"Exigir un valor",reject:"Rechazar un valor"}},
}
const arabic: Wording = {
  label:"النية",check:"يجب أن",choose:"اختر إجراءً",subject:"لا يجوز تنفيذ",scope:"عند",all:"كل تغيير",
  create:"إنشاء السجلات",edit:"تعديل السجلات",
  creator:() => "سجل أنشأه منفّذ الإجراء",
  updater:() => "سجل كان منفّذ الإجراء آخر من عدّله",
  both:() => "سجل أنشأه منفّذ الإجراء أو كان آخر من عدّله",
  when:"فقط عندما",and:"و",or:"أو",positive:"نعم",negative:"لا",
  taskLead:"اعرض هذه الخطوة",taskOptions:{yes:"في عملي والمهام المطلوبة",no:"في السجل فقط"},
  actionRequired:"سمّ هذا الإجراء لإكمال الربط.",destinationRequired:"اختر مرحلة وجهة.",
  condition:"إضافة شرط",guard:"فقط عندما",remove:"إزالة",comparison:"اختر المقارنة",value:"قيمة",editing:"التعديل",
  roleLead:"يحقّ للدور",can:"تنفيذ",from:"من المرحلة",to:"إلى المرحلة",step:"سمّ هذا الإجراء",stage:"المرحلة التالية",
  assign:"إسناد واجب",duty:"إلى",companyScope:"على مستوى الشركة",person:"اختر شخصًا وواجبًا.",
  independent:"بشرط ألا يكون منفّذ الإجراء منشئ السجل أو آخر من عدّله",assigned:"وفقًا لقواعد الشركة",
  incomplete:"أكمل العبارة: اختر كل حقل وعامل وقيمة وإجراء مطلوب، أو أزل الشرط غير المكتمل.",
  invalid:"اختر التعديل أو إجراءً في سير العمل. لا يملك السجل الجديد منشئًا أو محررًا سابقًا.",
  duplicate:"يتحقق هذا الإجراء بالفعل من اختلاف المنفّذ عن منشئ السجل وآخر محرر له. أزل القاعدة المكررة أو عطّل الفحص المدمج.",
  unsupported:"اختر عاملًا يدعمه الحقل المحدد.",
  moneyError:"أدخل مبلغًا موجبًا مع منزلتين عشريتين كحد أقصى.",
  operators:{present:"له قيمة",eq:"يساوي",ne:"لا يساوي",gt:"أكبر من",ge:"على الأقل",lt:"أقل من",le:"على الأكثر"},
  pipeline:{start:"لكل صف",
    with:"بـ",from:"من",into:"إلى",onlyWhen:"فقط عندما",requireBlank:"قيمة غير فارغة",rejectBlank:"قيمة فارغة",exact:"القيمة المطابقة",
    operations:{trim:"أزل المسافات من",lower:"حوّل إلى أحرف صغيرة في",upper:"حوّل إلى أحرف كبيرة في",replace:"استبدل",prefix:"أضف بادئة",suffix:"أضف لاحقة",copy:"انسخ",require:"اشترط",reject:"ارفض"},
    in:"في",to:"إلى",operationOptions:{trim:"إزالة المسافات",lower:"أحرف صغيرة",upper:"أحرف كبيرة",replace:"استبدال",prefix:"إضافة بادئة",suffix:"إضافة لاحقة",copy:"نسخ حقل",require:"اشتراط قيمة",reject:"رفض قيمة"}},
}

const languages = {en:english,fr:french,es:spanish,ar:arabic}
const option = (id: string, label: string) => ({id,label})
const lower = (label: string) => label.toLowerCase()

export function studioIntent(section: string, locale: string, title: string, terms: Term[], fields: Input[], vocabulary: AppTerm[] = []): Intent {
  if (!Array.isArray(terms) || !Array.isArray(fields)) throw Error("Choose a sentence language and valid inputs.")
  if (section==="declarations") {
    const selected=(key:string)=>fields.find(f=>f.key===key)?.value
    const checked=fields.filter(field=>{
      if (field.key==="linkValue") return selected("binding")==="@id"
      if (field.key.includes(".") && selected("refusal")) return field.key.startsWith(selected("refusal")+".")
      return true
    }).map(field=>{
      const term=terms.find(t=>t.id===field.key)
      if (!field.multiline || !term || !field.value.trim()) return field
      const meta=JSON.parse(term.kind) as {types:Record<string,DraftType>,expected?:DraftType,targets?:Record<string,DraftType>}
      const {types}=meta
      const expected=meta.targets?.[fields.find(f=>f.key==="target")?.value??""]??meta.expected
      const scope=Object.fromEntries(Object.entries(types).map(([name,type])=>[name,{type,source:name}]))
      try {
        const tree=parseExpression(field.value,scope,expected)
        const type=tree.type ?? expected?.kind ?? ""
        return {...field,hint:type==="bool" && locale!=="ar" ? "Boolean" : behaviorText(type,locale)}
      } catch (error) {
        const span=error instanceof ExpressionError ? " ["+(error.start+1)+"–"+Math.max(error.end,error.start+1)+"] "+field.value.slice(error.start,error.end) : ""
        return {...field,hint:"! "+(error instanceof Error ? error.message : String(error))+span}
      }
    })
    return {label:"",words:[],warning:"",add:[],fields:checked}
  }
  const language = Object.hasOwn(languages,locale) ? locale as keyof typeof languages : "en"
  const t = languages[language]
  const localized = (key: string, fallback: string) => vocabulary.find(term => term.key === key)?.[language]?.trim() || fallback
  const words: IntentWord[] = []
  const add: IntentAdd[] = []
  const visible = new Map<string,Input>()
  const source = new Map(fields.map(field => [field.key,field]))
  const field = (key: string) => {
    const input = source.get(key)
    if (!input) throw Error("This rule has changed. Reopen it to continue.")
    return input
  }
  const get = (key: string) => field(key).value
  let warning = ""
  const warn = (message: string) => { if (!warning) warning = message }
  const say = (text: string) => {
    const initial = words.length === 0
    const clause = [",","،"].includes(words.at(-1)?.text ?? "")
    const start = initial ? text.slice(0,1).toUpperCase() : clause ? text.slice(0,1).toLowerCase() : text.slice(0,1)
    words.push({id:"word/" + words.length,text:start + text.slice(1),input:[]})
  }
  const choose = (key: string, options?: Pick[], fallback?: string, display?: string) => {
    const input = field(key)
    const annotation = {...input,options:options ?? input.options}
    const value = annotation.options.find(o => o.id === input.value)?.label ?? (annotation.options.length ? "" : input.value)
    words.push({id:key + "/" + words.length,text:display ?? (value || fallback || t.value),input:[annotation]})
    if (!visible.has(key)) visible.set(key,input)
  }
  const active = (group: string) => fields.filter(f => f.key.startsWith(group) && f.key.endsWith("_field"))
  const clauses = active("condition")
  const guards = active("when")
  function append(items: Input[], label: string) {
    const target = items.find(f => !f.value)
    const first = target?.options.find(o => o.id)
    if (target && first) add.push({id:target.key,label,index:target.index,value:first.id})
  }
  function comparison(prefix: string) {
    const key = prefix + "field"
    const operator = prefix + "operator"
    const value = prefix + "value"
    const fieldInput = field(key)
    const term = terms.find(term => term.kind !== "step" && term.id === get(key))
    const fieldOptions = fieldInput.options.map(o => o.id ? option(o.id,localized("field/" + o.id,o.label)) : option("",t.remove))
    choose(key,fieldOptions)
    if (!get(key)) warn(t.incomplete)
    else if (!fieldInput.options.some(o => o.id === get(key))) warn(t.unsupported)
    const ops = field(operator).options.filter(o => supportsComparison(term?.kind ?? "",o.id))
    visible.set(operator,{...field(operator),options:ops})
    const selectedOperator = get(operator)
    if (!selectedOperator) warn(t.incomplete)
    else if (!ops.some(o => o.id === selectedOperator)) warn(t.unsupported)
    choose(operator,ops.map(o => option(o.id,t.operators[o.id as keyof Wording["operators"]])),t.comparison)
    if (selectedOperator === "present") return
    if (!selectedOperator || !ops.some(o => o.id === selectedOperator)) return
    if (term?.kind === "bool") {
      const flags = [option("true",t.positive),option("false",t.negative)]
      visible.set(value,{...field(value),options:flags})
      if (!get(value)) warn(t.incomplete)
      else if (!flags.some(o => o.id === get(value))) warn(t.unsupported)
      choose(value,flags)
    } else {
      if (!get(value)) warn(t.incomplete)
      choose(value)
    }
  }
  if (section === "rules" && !source.has("kind") && terms.some(term => term.kind === "money") &&
      ["on","operator","value"].every(key => source.has(key))) {
    const copy = {
      en:{start:"For",middle:", require an amount",currency:"in the transaction currency",till:"in the till currency",
        actions:{open_receivable:"opening a receivable",record_report:"recording a report",record_credit:"recording a credit",correct_credit:"correcting a credit",propose_allocation:"proposing an allocation",open_shift:"opening a cash shift"},
        operators:{gt:"greater than",ge:"at least",lt:"less than",le:"at most",eq:"exactly",ne:"not equal to"}},
      fr:{start:"Pour",middle:", le montant doit être",currency:"dans la devise de la transaction",till:"dans la devise de caisse",
        actions:{open_receivable:"ouvrir une créance",record_report:"enregistrer un rapport",record_credit:"enregistrer un crédit",correct_credit:"corriger un crédit",propose_allocation:"proposer une affectation",open_shift:"ouvrir un poste de caisse"},
        operators:{gt:"supérieur à",ge:"au moins",lt:"inférieur à",le:"au plus",eq:"exactement",ne:"différent de"}},
      es:{start:"Para",middle:", el importe debe ser",currency:"en la moneda de la transacción",till:"en la moneda de caja",
        actions:{open_receivable:"abrir una cuenta por cobrar",record_report:"registrar un informe",record_credit:"registrar un crédito",correct_credit:"corregir un crédito",propose_allocation:"proponer una asignación",open_shift:"abrir un turno de caja"},
        operators:{gt:"mayor que",ge:"al menos",lt:"menor que",le:"como máximo",eq:"exactamente",ne:"distinto de"}},
      ar:{start:"عند",middle:"، يجب أن يكون المبلغ",currency:"بعملة المعاملة",till:"بعملة الصندوق",
        actions:{open_receivable:"فتح ذمم مدينة",record_report:"تسجيل تقرير",record_credit:"تسجيل رصيد",correct_credit:"تصحيح رصيد",propose_allocation:"اقتراح توزيع",open_shift:"فتح وردية الصندوق"},
        operators:{gt:"أكبر من",ge:"على الأقل",lt:"أقل من",le:"على الأكثر",eq:"يساوي",ne:"لا يساوي"}},
    } as const
    const wording = copy[language]
    const actionIds = Object.keys(wording.actions) as Array<keyof typeof wording.actions>
    const actionOptions = field("on").options.filter(item => actionIds.includes(item.id as keyof typeof wording.actions))
      .map(item => option(item.id,localized("action/" + item.id,wording.actions[item.id as keyof typeof wording.actions])))
    const operatorIds = Object.keys(wording.operators) as Array<keyof typeof wording.operators>
    const operatorOptions = field("operator").options.filter(item => operatorIds.includes(item.id as keyof typeof wording.operators))
      .map(item => option(item.id,wording.operators[item.id as keyof typeof wording.operators]))
    visible.set("on",{...field("on"),options:actionOptions})
    visible.set("operator",{...field("operator"),options:operatorOptions})
    for (const key of ["label","key"]) if (source.has(key)) visible.set(key,field(key))
    say(wording.start)
    choose("on",actionOptions)
    say(wording.middle)
    choose("operator",operatorOptions)
    const amount = get("value")
    choose("value")
    if (!actionOptions.some(item => item.id === get("on")) || !operatorOptions.some(item => item.id === get("operator"))) warn(t.incomplete)
    const units = amountInMinorUnits(amount)
    const till = get("on") === "open_shift"
    if (!amount) warn(t.incomplete)
    else if (units === undefined || units > maximumInMinorUnits(till)) warn(t.moneyError)
    say(till ? wording.till : wording.currency)
  } else if (section === "views") {
    const copy = {
      en:["Show records in","all stages","where"],
      fr:[get("stage") ? "Afficher les dossiers à l’étape" : "Afficher les dossiers à","toutes les étapes","si"],
      es:["Mostrar registros en","todas las etapas","cuando"],
      ar:["عرض السجلات في","جميع المراحل","عندما"],
    } as const
    const [show,every,matching] = copy[language]
    for (const key of ["label","key"]) if (source.has(key)) visible.set(key,field(key))
    say(show)
    choose("stage",field("stage").options.map(o => option(o.id,o.id ? localized("stage/" + o.id,o.label) : every)))
    const conditions = clauses.filter(f => f.value)
    for (const [index,input] of conditions.entries()) {
      if (!index) say(matching)
      else choose("combine",[option("all",t.and),option("any",t.or)])
      comparison(input.key.slice(0,-5))
    }
    append(clauses,t.condition)
  } else if (section === "rules") {
    const type = get("kind") || "condition"
    const independent = ["different_creator","different_updater","different_both"].includes(type)
    const noun = localized("record","")
    const actorText = language === "en" ? {
      creator:`${noun} they created`,updater:`${noun} they last edited`,both:`${noun} they created or last edited`,
    } : language === "fr" ? {
      creator:`si la personne qui agit a créé ${noun}`,updater:`si la personne qui agit a modifié ${noun} en dernier`,both:`si la personne qui agit a créé ${noun} ou l’a modifié en dernier`,
    } : language === "es" ? {
      creator:`si quien actúa creó ${noun}`,updater:`si quien actúa fue la última persona en modificar ${noun}`,both:`si quien actúa creó ${noun} o fue la última persona en modificar ${noun}`,
    } : {
      creator:`إذا كان منفّذ الإجراء هو من أنشأ ${noun}`,updater:`إذا كان منفّذ الإجراء هو آخر من عدّل ${noun}`,both:`إذا كان منفّذ الإجراء هو من أنشأ ${noun} أو آخر من عدّل ${noun}`,
    }
    const types = [option("condition",language === "ar" ? "شرط الحقول" : t.check),
      option("different_creator",noun ? actorText.creator : t.creator(title)),
      option("different_updater",noun ? actorText.updater : t.updater(title)),
      option("different_both",noun ? actorText.both : t.both(title))]
    const scopes = field("on").options.filter(o => !independent || (o.id !== "all" && o.id !== "create"))
    visible.set("on",{...field("on"),options:scopes})
    const action = scopes.map(o => option(o.id,o.id === "all" ? t.all : o.id === "create" ? t.create :
      o.id === "edit" ? independent ? t.editing : t.edit : lower(localized("action/" + o.id,o.label)) || t.choose))
    const requiredGuards = guards.filter(f => f.value)
    requiredGuards.forEach((guard,index) => {
      say(index === 0 ? t.when : t.and)
      comparison(guard.key.slice(0,-5))
    })
    if (requiredGuards.length) say(language === "ar" ? "،" : ",")
    if (!types.some(o => o.id === type)) warn(t.incomplete)
    if (independent) {
      say(t.subject)
      choose("on",action,t.step)
      if (language === "ar" && !noun) say("على")
      choose("kind",types)
      if (!scopes.some(o => o.id === get("on"))) warn(t.invalid)
      else if (terms.some(term => term.kind === "step" && term.id === get("on") && term.flag)) warn(t.duplicate)
    } else {
      say(t.scope)
      choose("on",action)
      say(language === "ar" ? "،" : ",")
      choose("kind",types)
      if (language === "ar") say(":")
      comparison("")
      for (const extra of clauses.filter(f => f.value)) {
        choose("combine",[option("all",t.and),option("any",t.or)])
        if (get("combine") !== "all" && get("combine") !== "any") warn(t.incomplete)
        comparison(extra.key.slice(0,-5))
      }
      append(clauses,t.condition)
    }
    for (const key of ["label","key"]) if (source.has(key)) visible.set(key,field(key))
  } else if (section === "data" && source.has("operation") && source.has("field")) {
    const operationWords: Record<string,string> = {...t.pipeline.operations}
    const optionWords: Record<string,string> = {...t.pipeline.operationOptions}
    const targetOptions=field("field").options.map(item=>option(item.id,item.id?localized("field/"+item.id,item.label):t.remove))
    const operationInput=field("operation")
    const operationOptions=operationInput.options.map(item=>option(item.id,optionWords[item.id] ?? item.label))
    const operation=get("operation")
    if (!get("field") || !field("field").options.some(item=>item.id===get("field"))) warn(t.incomplete)
    if (!operation || !Object.hasOwn(operationWords,operation)) warn(t.incomplete)
    say(t.pipeline.start)
    if (operation && Object.hasOwn(operationWords,operation)) choose("operation",operationOptions,undefined,operationWords[operation])
    if (operation==="trim" || operation==="lower" || operation==="upper") {
      choose("field",targetOptions)
    } else if (operation==="replace") {
      if (!get("value")) warn(t.incomplete)
      choose("value",[],t.value)
      say(t.pipeline.with)
      choose("replacement",[],t.value)
      say(t.pipeline.in)
      choose("field",targetOptions)
    } else if (operation==="prefix" || operation==="suffix") {
      if (!get("value")) warn(t.incomplete)
      choose("value",[],t.value)
      say(t.pipeline.to)
      choose("field",targetOptions)
    } else if (operation==="copy") {
      say(t.pipeline.from)
      const sources=field("field").options.filter(item=>item.id).map(item=>option(item.id,localized("field/"+item.id,item.label)))
      visible.set("value",{...field("value"),options:sources})
      if (!sources.some(item=>item.id===get("value"))) warn(t.incomplete)
      choose("value",sources)
      say(t.pipeline.into)
      choose("field",targetOptions)
    } else if (operation==="require" || operation==="reject") {
      if (get("value")) { say(t.pipeline.exact); choose("value") }
      else choose("value",[],t.pipeline[operation==="require"?"requireBlank":"rejectBlank"])
      say(t.pipeline.in)
      choose("field",targetOptions)
    }
    const activeGuards=guards.filter(item=>item.value)
    activeGuards.forEach((guard,index)=>{
      say(index===0?t.pipeline.onlyWhen:t.and)
      comparison(guard.key.slice(0,-5))
    })
    for (const key of ["label","key"]) if (source.has(key)) visible.set(key,field(key))
    if (operation==="replace") visible.set("replacement",field("replacement"))
  } else if (section === "people" && source.has("user") && source.has("duty")) {
    const user = field("user")
    const duty = field("duty")
    const users = user.options.filter(item => item.id)
    const duties = duty.options.filter(item => item.id)
    const list = source.has("members") && get("members").trim() !== ""
    if (!list) visible.set("user",user)
    visible.set("duty",{...duty,options:duties.map(item=>option(item.id,localized("duty/"+item.id,item.label)))})
    if ((!list && !users.some(item=>item.id===get("user"))) || !duties.some(item=>item.id===get("duty"))) warn(t.person)
    say(t.assign)
    choose("duty",duty.options.filter(item=>item.id).map(item=>option(item.id,localized("duty/"+item.id,item.label))))
    say(t.duty)
    if (list) say({en:"the people listed below",fr:"la liste ci-dessous",es:"las personas de la lista",ar:"الأشخاص في القائمة أدناه"}[language])
    else choose("user",users,{en:"choose a person",fr:"choisir une personne",es:"elegir una persona",ar:"اختر شخصًا"}[language])
    say(t.companyScope)
    if (source.has("members")) visible.set("members",field("members"))
  } else if (section === "workflow" && source.has("role")) {
    const connecting = terms.some(term=>term.kind==="current" && term.id.startsWith("connect/"))
    const requiredGuards = guards.filter(f => f.value)
    requiredGuards.forEach((guard,index) => {
      say(index === 0 ? t.when : t.and)
      comparison(guard.key.slice(0,-5))
    })
    if (requiredGuards.length) say(language === "ar" ? "،" : ",")
    say(t.roleLead)
    choose("role",field("role").options.map(o => option(o.id,localized("role/" + o.id,o.label))))
    if (!get("role")) warn(t.incomplete)
    say(t.can)
    const actionKey = (source.has("key") ? get("key") : "") || terms.find(term => term.kind === "current")?.id || ""
    choose("label",[],t.step,localized("action/" + actionKey,get("label")) || t.step)
    if (!get("label")) warn(connecting ? t.actionRequired : t.incomplete)
    say(t.from)
    const stages = (key:string) => field(key).options.map(o => option(o.id,localized("stage/" + o.id,o.label)))
    if (connecting) say(stages("from")[0]?.label ?? get("from"))
    else choose("from",stages("from"))
    if (!get("from")) warn(t.incomplete)
    say(t.to)
    if (connecting) say(stages("to")[0]?.label ?? get("to"))
    else choose("to",[],t.stage,localized("stage/" + get("to"),get("to")) || t.stage)
    if (!get("to")) warn(t.destinationRequired)
    choose("independent",[option("yes",t.independent),option("no",t.assigned)])
    if (source.has("task")) {
      say(".")
      say(t.taskLead)
      const choices = field("task").options
      const taskOptions = choices.map(item=>option(item.id,t.taskOptions[item.id as keyof typeof t.taskOptions] ?? item.label))
      choose("task",taskOptions)
      if (!taskOptions.some(item=>item.id===get("task"))) warn(t.incomplete)
    }
    if (!get("independent")) warn(t.incomplete)
    for (const key of ["key","after"]) if (source.has(key)) visible.set(key,field(key))
  } else return {label:"",words,add,fields,warning:warning || t.incomplete}
  append(guards,t.guard)
  const last = words.at(-1)
  if (last && last.input.length === 0) last.text += "."
  else say(".")
  return {label:t.label,words,add,warning,fields:fields.filter(f => visible.has(f.key)).map(f => visible.get(f.key)!)}
}
