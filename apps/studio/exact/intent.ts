import type { Input, Pick, Term } from "./studio-view.ts"
import type { AppTerm } from "./blueprint.ts"

export type IntentWord = { id: string; text: string; input: Input[] }
export type IntentAdd = { id: string; label: string; index: number; value: string }
export type Intent = {
  label: string
  warning: string
  words: IntentWord[]
  add: IntentAdd[]
  fields: Input[]
}

type Wording = typeof english
const english = {
  label:"Intent",check:"require that",choose:"choose an action",subject:"No one may",scope:"For",all:"every change",
  create:"creating records",edit:"editing records",creator:(_title:string) => "the record they created",
  updater:(_title:string) => "the record they last edited",
  both:(_title:string) => "the record they created or last edited",
  when:"only when",and:"and",or:"or",positive:"true",negative:"false",
  condition:"Add condition",guard:"Only when",remove:"Remove",value:"value",editing:"edit",
  roleLead:"A person with the role",can:"may perform",from:"from",to:"to",step:"name this action",stage:"next stage",
  independent:"only if they are neither the creator nor last editor of the record",assigned:"subject to the app’s rules",
  incomplete:"Complete this sentence by choosing a field, operator, value and action, or remove the unfinished condition.",
  invalid:"Choose Edit or a workflow action. A new record has no previous creator or editor.",
  duplicate:"This step already checks for a different creator and last editor first. Remove this duplicate rule or turn off the step's built-in check.",
  unsupported:"Choose an operator supported by the selected field.",
  operators:{present:"has a value",eq:"equals",ne:"differs from",gt:"is above",ge:"is at least",lt:"is below",le:"is at most"},
}
const french: Wording = {
  label:"Intention",check:"vérifier que",choose:"choisir une action",subject:"Personne ne peut",scope:"Pour",all:"chaque modification",
  create:"la création",edit:"la modification",
  creator:() => "un dossier créé par la personne qui agit",
  updater:() => "un dossier modifié en dernier par la personne qui agit",
  both:() => "un dossier créé ou modifié en dernier par la personne qui agit",
  when:"uniquement si",and:"et",or:"ou",positive:"vrai",negative:"faux",
  condition:"Ajouter une condition",guard:"Uniquement si",remove:"Retirer",value:"valeur",editing:"modifier",
  roleLead:"Une personne avec le rôle",can:"peut exécuter",from:"de l’étape",to:"à l’étape",step:"nommer cette action",stage:"étape suivante",
  independent:"à condition de ne pas avoir créé le dossier ni l’avoir modifié en dernier",assigned:"selon les règles de l’application",
  incomplete:"Complétez la phrase : choisissez chaque champ, opérateur, valeur et action requis, ou retirez la condition inachevée.",
  invalid:"Choisissez Modifier ou une action du processus. Un nouveau dossier n’a pas encore d’auteur ni de dernier éditeur.",
  duplicate:"Cette étape vérifie déjà que l’auteur et le dernier éditeur sont différents. Retirez cette règle en double ou désactivez la vérification intégrée.",
  unsupported:"Choisissez un opérateur compatible avec le champ sélectionné.",
  operators:{present:"a une valeur",eq:"est égal à",ne:"est différent de",gt:"est supérieur à",ge:"vaut au moins",lt:"est inférieur à",le:"vaut au plus"},
}
const spanish: Wording = {
  label:"Intención",check:"exigir que",choose:"elegir una acción",subject:"Nadie puede",scope:"Para",all:"cada cambio",
  create:"crear registros",edit:"editar registros",
  creator:() => "un registro creado por quien realiza esta acción",
  updater:() => "un registro modificado por última vez por quien realiza esta acción",
  both:() => "un registro creado o modificado por última vez por quien realiza esta acción",
  when:"solo si",and:"y",or:"o",positive:"verdadero",negative:"falso",
  condition:"Añadir condición",guard:"Solo si",remove:"Quitar",value:"valor",editing:"editar",
  roleLead:"Una persona con el rol",can:"puede ejecutar",from:"desde la etapa",to:"hasta la etapa",step:"nombra esta acción",stage:"siguiente etapa",
  independent:"solo si no creó ni modificó el registro por última vez",assigned:"según las reglas de la aplicación",
  incomplete:"Completa la frase: elige cada campo, operador, valor y acción necesarios, o quita la condición incompleta.",
  invalid:"Elige Editar o una acción del flujo. Un registro nuevo todavía no tiene creador ni último editor.",
  duplicate:"Este paso ya comprueba que la persona sea distinta del creador y del último editor. Quita esta regla duplicada o desactiva la comprobación integrada.",
  unsupported:"Elige un operador compatible con el campo seleccionado.",
  operators:{present:"tiene un valor",eq:"es igual a",ne:"es distinto de",gt:"es mayor que",ge:"es al menos",lt:"es menor que",le:"es como máximo"},
}
const arabic: Wording = {
  label:"النية",check:"يجب أن",choose:"اختر إجراءً",subject:"لا يجوز تنفيذ",scope:"عند",all:"كل تغيير",
  create:"إنشاء السجلات",edit:"تعديل السجلات",
  creator:() => "سجل أنشأه منفّذ الإجراء",
  updater:() => "سجل كان منفّذ الإجراء آخر من عدّله",
  both:() => "سجل أنشأه منفّذ الإجراء أو كان آخر من عدّله",
  when:"فقط عندما",and:"و",or:"أو",positive:"نعم",negative:"لا",
  condition:"إضافة شرط",guard:"فقط عندما",remove:"إزالة",value:"قيمة",editing:"التعديل",
  roleLead:"يحقّ للدور",can:"تنفيذ",from:"من المرحلة",to:"إلى المرحلة",step:"سمّ هذا الإجراء",stage:"المرحلة التالية",
  independent:"بشرط ألا يكون منفّذ الإجراء منشئ السجل أو آخر من عدّله",assigned:"وفقًا لقواعد التطبيق",
  incomplete:"أكمل العبارة: اختر كل حقل وعامل وقيمة وإجراء مطلوب، أو أزل الشرط غير المكتمل.",
  invalid:"اختر التعديل أو إجراءً في سير العمل. لا يملك السجل الجديد منشئًا أو محررًا سابقًا.",
  duplicate:"يتحقق هذا الإجراء بالفعل من اختلاف المنفّذ عن منشئ السجل وآخر محرر له. أزل القاعدة المكررة أو عطّل الفحص المدمج.",
  unsupported:"اختر عاملًا يدعمه الحقل المحدد.",
  operators:{present:"له قيمة",eq:"يساوي",ne:"لا يساوي",gt:"أكبر من",ge:"على الأقل",lt:"أقل من",le:"على الأكثر"},
}

const languages = {en:english,fr:french,es:spanish,ar:arabic}
const option = (id: string, label: string) => ({id,label})
const lower = (label: string) => label.toLowerCase()

export function studioIntent(section: string, locale: string, title: string, terms: Term[], fields: Input[], vocabulary: AppTerm[] = []): Intent {
  if (!Object.hasOwn(languages,locale) || !Array.isArray(terms) || !Array.isArray(fields)) throw Error("Choose a supported sentence language.")
  const t = languages[locale as keyof typeof languages]
  const localized = (key: string, fallback: string) => vocabulary.find(term => term.key === key)?.[locale as "en"|"fr"|"es"|"ar"]?.trim() || fallback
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
    const ops = field(operator).options.filter(o => term?.kind === "int" || ["present","eq","ne"].includes(o.id))
    visible.set(operator,{...field(operator),options:ops})
    const selectedOperator = get(operator)
    if (!selectedOperator) warn(t.incomplete)
    else if (!ops.some(o => o.id === selectedOperator)) warn(t.unsupported)
    choose(operator,ops.map(o => option(o.id,t.operators[o.id as keyof Wording["operators"]])))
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
  if (section === "views") {
    const copy = {
      en:["Show records in","all stages","where"],
      fr:[get("stage") ? "Afficher les dossiers à l’étape" : "Afficher les dossiers à","toutes les étapes","si"],
      es:["Mostrar registros en","todas las etapas","cuando"],
      ar:["عرض السجلات في","جميع المراحل","عندما"],
    } as const
    const [show,every,matching] = copy[locale as keyof typeof copy]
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
    const actorText = locale === "en" ? {
      creator:`${noun} they created`,updater:`${noun} they last edited`,both:`${noun} they created or last edited`,
    } : locale === "fr" ? {
      creator:`si la personne qui agit a créé ${noun}`,updater:`si la personne qui agit a modifié ${noun} en dernier`,both:`si la personne qui agit a créé ${noun} ou l’a modifié en dernier`,
    } : locale === "es" ? {
      creator:`si quien actúa creó ${noun}`,updater:`si quien actúa fue la última persona en modificar ${noun}`,both:`si quien actúa creó ${noun} o fue la última persona en modificar ${noun}`,
    } : {
      creator:`إذا كان منفّذ الإجراء هو من أنشأ ${noun}`,updater:`إذا كان منفّذ الإجراء هو آخر من عدّل ${noun}`,both:`إذا كان منفّذ الإجراء هو من أنشأ ${noun} أو آخر من عدّل ${noun}`,
    }
    const types = [option("condition",locale === "ar" ? "شرط الحقول" : t.check),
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
    if (requiredGuards.length) say(locale === "ar" ? "،" : ",")
    if (!types.some(o => o.id === type)) warn(t.incomplete)
    if (independent) {
      say(t.subject)
      choose("on",action,t.step)
      if (locale === "ar" && !noun) say("على")
      choose("kind",types)
      if (!scopes.some(o => o.id === get("on"))) warn(t.invalid)
      else if (terms.some(term => term.kind === "step" && term.id === get("on") && term.flag)) warn(t.duplicate)
    } else {
      say(t.scope)
      choose("on",action)
      say(locale === "ar" ? "،" : ",")
      choose("kind",types)
      if (locale === "ar") say(":")
      comparison("")
      for (const extra of clauses.filter(f => f.value)) {
        choose("combine",[option("all",t.and),option("any",t.or)])
        if (get("combine") !== "all" && get("combine") !== "any") warn(t.incomplete)
        comparison(extra.key.slice(0,-5))
      }
      append(clauses,t.condition)
    }
    for (const key of ["label","key"]) if (source.has(key)) visible.set(key,field(key))
  } else if (section === "workflow" && source.has("role")) {
    const requiredGuards = guards.filter(f => f.value)
    requiredGuards.forEach((guard,index) => {
      say(index === 0 ? t.when : t.and)
      comparison(guard.key.slice(0,-5))
    })
    if (requiredGuards.length) say(locale === "ar" ? "،" : ",")
    say(t.roleLead)
    choose("role",field("role").options.map(o => option(o.id,localized("role/" + o.id,o.label))))
    if (!get("role")) warn(t.incomplete)
    say(t.can)
    const actionKey = (source.has("key") ? get("key") : "") || terms.find(term => term.kind === "current")?.id || ""
    choose("label",[],t.step,localized("action/" + actionKey,get("label")) || t.step)
    if (!get("label")) warn(t.incomplete)
    say(t.from)
    choose("from",field("from").options.map(o => option(o.id,localized("stage/" + o.id,o.label))))
    if (!get("from")) warn(t.incomplete)
    say(t.to)
    choose("to",[],t.stage,localized("stage/" + get("to"),get("to")) || t.stage)
    if (!get("to")) warn(t.incomplete)
    choose("independent",[option("yes",t.independent),option("no",t.assigned)])
    if (!get("independent")) warn(t.incomplete)
    for (const key of ["key","after"]) if (source.has(key)) visible.set(key,field(key))
  } else return {label:"",words,add,fields,warning:warning || t.incomplete}
  append(guards,t.guard)
  say(".")
  return {label:t.label,words,add,warning,fields:fields.filter(f => visible.has(f.key)).map(f => visible.get(f.key)!)}
}
