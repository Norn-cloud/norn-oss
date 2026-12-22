import { recordInitials } from "./work-items.ts"

export const identityKinds = ["person", "organization", "place", "document", "money", "product", "time", "work", "other"] as const
export type IdentityKind = typeof identityKinds[number]

export const identityTones = ["blue", "sky", "petrol", "violet", "plum", "clay", "slate"] as const
export type IdentityTone = typeof identityTones[number]

export type IdentityChoice = { icon?: string | undefined; tone?: string | undefined }
export type TypeIdentity = { icon: string; tone: IdentityTone; kind: IdentityKind; clash: string }
export type IdentityMark = { shape: "circle" | "square"; picture: string; initials: string; icon: string; tone: IdentityTone | "neutral" }

type Meaning = readonly [icon: string, label: string, kind: IdentityKind, words: string]

const meanings: readonly Meaning[] = [
  ["person", "Person", "person", "person,employee,worker,member,user,contact,cashier,driver,technician,applicant,candidate,patient,student,agent,principal,staff,manager,owner,شخص,موظف,عضو,مستخدم,سائق,مريض,طالب"],
  ["people", "People", "person", "team,group,crew,department,household,فريق,مجموعة,قسم"],
  ["customer", "Customer", "organization", "customer,client,buyer,debtor,account_holder,subscriber,عميل,زبون,مشتري"],
  ["supplier", "Supplier", "organization", "supplier,vendor,seller,factory,manufacturer,مورد,بائع,مصنع"],
  ["company", "Company", "organization", "company,organization,organisation,organisationunit,business,firm,legal_entity,party,partner,tenant,شركة,منظمة,مؤسسة,شريك"],
  ["bank", "Bank", "organization", "bank,lender,insurer,بنك,مصرف"],
  ["carrier", "Carrier", "organization", "carrier,courier,freight_forwarder,شركة_شحن"],
  ["store", "Shop", "place", "store,shop,outlet,pharmacy,متجر,محل,صيدلية"],
  ["warehouse", "Warehouse", "place", "warehouse,depot,stockroom,hub,مستودع,مخزن"],
  ["location", "Place", "place", "location,place,site,address,branch,zone,area,region,موقع,مكان,عنوان,فرع,منطقة"],
  ["bin", "Bin", "place", "bin,shelf,rack,slot,aisle,رف"],
  ["room", "Room", "place", "room,ward,bed,office,apartment,property,unit,غرفة,مكتب,شقة,عقار"],
  ["globe", "Country", "place", "country,market,website,territory,دولة,بلد,سوق"],
  ["till", "Till", "money", "till,register,cash_account,drawer,cash_desk,صندوق,خزينة,درج"],
  ["invoice", "Invoice", "money", "invoice,bill,credit_note,creditnote,debit_note,فاتورة"],
  ["receivable", "Receivable", "money", "receivable,debt,collection,promise,allocation,ذمة,تحصيل,دين"],
  ["payment", "Payment", "money", "payment,remittance,refund,payout,disbursement,transfer,دفعة,سداد,حوالة"],
  ["expense", "Expense", "money", "expense,reimbursement,claim,advance,مصروف,نفقة,مطالبة,سلفة"],
  ["ledger", "Ledger entry", "money", "ledger,journal,posting,entry,gl,statement,قيد,دفتر,كشف"],
  ["account", "Account", "money", "account,wallet,fund,treasury,cost_center,costcenter,حساب,محفظة"],
  ["budget", "Budget", "money", "budget,forecast,target,limit,ميزانية"],
  ["price", "Price", "money", "price,pricelist,tariff,rate,discount,promotion,coupon,سعر,خصم,تعرفة"],
  ["tax", "Tax", "money", "tax,vat,duty_rate,withholding,ضريبة"],
  ["currency", "Currency", "money", "currency,exchange,fx,عملة,صرف"],
  ["payroll", "Payroll", "money", "payroll,salary,payslip,wage,compensation,راتب,أجر"],
  ["purchasing", "Order", "document", "order,purchase_order,basket,cart,requisition,طلب,شراء"],
  ["sale", "Sale", "document", "sale,sale_order,pos_order,مبيعات,بيع,أمر_بيع"],
  ["quote", "Quote", "document", "quote,quotation,offer,proposal,bid,tender,عرض_سعر,عطاء"],
  ["contract", "Contract", "document", "contract,agreement,lease,mandate,عقد,اتفاقية,إيجار"],
  ["document", "Document", "document", "document,file,attachment,page,report,letter,form,مستند,ملف,وثيقة,تقرير"],
  ["requests", "Request", "document", "request,application,enquiry,inquiry,التماس,استمارة"],
  ["receipt", "Receipt", "document", "receipt,goods_receipt,goodsreceipt,proof,voucher,إيصال,سند"],
  ["certificate", "Certificate", "document", "certificate,licence,license,permit,warranty,شهادة,رخصة,ضمان"],
  ["policy", "Policy", "document", "policy,rule,control,consent,سياسة,قاعدة"],
  ["book", "Guide", "document", "guide,article,knowledge,manual,course,training,دليل,مقال,تدريب"],
  ["note", "Note", "document", "note,comment,remark,memo,ملاحظة,تعليق"],
  ["mail", "Message", "document", "message,email,mail,conversation,thread,رسالة,بريد"],
  ["photo", "Picture", "document", "picture,photo,image,صورة"],
  ["package", "Product", "product", "product,item,sku,article_number,good,goods,catalogue_item,منتج,صنف,سلعة"],
  ["variant", "Variant", "product", "variant,option,colour,size,batch,lot,serial,نوع,دفعة_إنتاج"],
  ["stock", "Stock", "product", "stock,inventory,holding,balance_on_hand,مخزون,رصيد"],
  ["material", "Material", "product", "material,ingredient,component,part,bom,مادة,مكون"],
  ["equipment", "Equipment", "product", "equipment,tool,machine,device,asset,fixture,معدة,آلة,جهاز,أصل"],
  ["vehicle", "Vehicle", "product", "vehicle,car,van,fleet,مركبة,سيارة"],
  ["computer", "Computer", "product", "computer,laptop,software,server,subscription_plan,حاسوب,برنامج"],
  ["food", "Food", "product", "food,meal,recipe,menu,dish,طعام,وجبة,وصفة"],
  ["medicine", "Medicine", "product", "medicine,drug,prescription,dose,دواء,وصفة_طبية"],
  ["clothing", "Clothing", "product", "clothing,garment,apparel,ملابس"],
  ["delivery", "Delivery", "work", "delivery,shipment,dispatch,transport,consignment,trip,route,توصيل,شحنة,رحلة"],
  ["parcel", "Parcel", "work", "parcel,box,pallet,container,طرد,صندوق_شحن"],
  ["return", "Return", "work", "return,exchange_request,rma,إرجاع,مرتجع"],
  ["move", "Movement", "work", "movement,stock_move,stockmove,move,transfer_order,relocation,حركة,نقل"],
  ["count", "Count", "work", "count,cash_count,stocktake,cycle_count,tally,جرد,عد"],
  ["production", "Production order", "work", "production,work_order,workorder,job,manufacturing,operation,إنتاج,أمر_عمل"],
  ["project", "Project", "work", "project,program,initiative,milestone,مشروع,مبادرة"],
  ["review", "Task", "work", "task,checklist,todo,step,activity,assignment,مهمة"],
  ["ticket", "Ticket", "work", "ticket,case,support_request,complaint,بلاغ,شكوى,تذكرة"],
  ["issue", "Issue", "work", "issue,variance,discrepancy,incident,defect,fault,breach,exception,خلل,حادث,مخالفة"],
  ["inspection", "Inspection", "work", "inspection,audit,test,quality_check,examination,فحص,تدقيق"],
  ["approval", "Approval", "work", "approval,review,decision,authorization,signoff,موافقة,قرار,اعتماد"],
  ["repair", "Repair", "work", "repair,maintenance,service,fix,صيانة,إصلاح"],
  ["idea", "Idea", "work", "idea,opportunity,lead,suggestion,فكرة,فرصة"],
  ["campaign", "Campaign", "work", "campaign,announcement,advert,event_promo,حملة,إعلان"],
  ["calendar", "Date", "time", "calendar,event,meeting,appointment,booking,reservation,holiday,visit,موعد,اجتماع,حجز,عطلة"],
  ["leave", "Leave", "time", "leave,leave_request,time_off,timeoff,absence,vacation,إجازة,غياب"],
  ["timer", "Time entry", "time", "time,timeentry,time_entry,timesheet,timer,attendance,shift,duration,وقت,دوام,حضور"],
  ["history", "Record of change", "time", "history,log,version,revision,change,سجل,نسخة,تغيير"],
  ["period", "Period", "time", "period,month,quarter,fiscal_year,year,season,فترة,شهر,سنة"],
  ["plan", "Plan", "time", "plan,schedule,roster,rota,programme,خطة,جدول"],
  ["lake", "Dataset", "other", "dataset,table,source,import,feed,بيانات,مصدر"],
  ["connections", "Connection", "other", "connection,integration,connector,webhook,اتصال,ربط"],
  ["tag", "Label", "other", "tag,label,category,type,class,classification,brand,وسم,فئة,تصنيف,علامة"],
  ["target", "Goal", "other", "goal,objective,kpi,metric,measure,هدف,مؤشر"],
  ["flag", "Flag", "other", "flag,alert_rule,priority,علم,أولوية"],
  ["key", "Key", "other", "key,credential,token,access,grant,مفتاح,صلاحية"],
  ["shield", "Protection", "other", "protection,security,insurance,risk,حماية,تأمين,خطر"],
  ["scale", "Unit of measure", "other", "uom,unit_of_measure,weight,measurement,وحدة,وزن,قياس"],
  ["heart", "Care", "other", "care,benefit,donation,رعاية,تبرع"],
  ["star", "Rating", "other", "rating,score,feedback,survey,تقييم,استبيان"],
  ["plant", "Plant", "other", "plant,crop,farm,harvest,نبات,محصول,مزرعة"],
  ["energy", "Energy", "other", "energy,power,meter,reading,طاقة,عداد"],
  ["chart", "Figure", "other", "figure,statistic,kpi_value,total,إحصاء,رقم"],
  ["layers", "Record", "other", "record,thing,سجل_عام"],
  ["bookmark", "Bookmark", "other", "bookmark,reference,مرجع"],
  ["circle", "Circle", "other", ""],
  ["square", "Square", "other", ""],
  ["triangle", "Triangle", "other", ""],
  ["hexagon", "Hexagon", "other", ""],
  ["diamond", "Diamond", "other", ""],
  ["pentagon", "Pentagon", "other", ""],
  ["octagon", "Octagon", "other", ""],
]

export const identityIcons = meanings.map(([id, label, kind, words]) => ({ id, label, kind, words: words.replaceAll(/[_,]/g, " ") }))
const icons = new Map(meanings.map(meaning => [meaning[0], meaning]))
const spare = ["hexagon", "diamond", "triangle", "pentagon", "octagon", "square", "circle", "layers", "bookmark"]

const kindTones: Record<IdentityKind, IdentityTone> = {
  person: "violet", organization: "blue", place: "petrol", document: "sky", money: "plum", product: "clay", time: "slate", work: "blue", other: "slate",
}

const phrases = new Map<string, Meaning>()
for (const meaning of meanings) for (const word of meaning[3].split(",")) if (word && !phrases.has(word)) phrases.set(word, meaning)

function hash(value: string) {
  let sum = 2166136261
  for (let at = 0; at < value.length; at++) sum = Math.imul(sum ^ value.charCodeAt(at), 16777619)
  return sum >>> 0
}

const singular = (word: string) => phrases.has(word) ? word
  : word.replace(/ies$/, "y").replace(/(ch|sh|x|ss)es$/, "$1").replace(/([^s])s$/, "$1")

function wordsOf(value: string) {
  return value.replace(/([\p{Ll}\d])(\p{Lu})/gu, "$1 $2").replace(/(\p{Lu})(\p{Lu}\p{Ll})/gu, "$1 $2").toLowerCase()
    .split(/[^\p{L}\p{N}]+/u).filter(Boolean).map(word => singular(word.replace(/^ال(?=\p{L}{2})/u, "")))
}

function meaningOf(value: string): Meaning | undefined {
  const words = wordsOf(value)
  for (let end = words.length; end > 0; end--) {
    const pair = end > 1 ? phrases.get(words[end - 2] + "_" + words[end - 1]) : undefined
    const found = pair ?? phrases.get(words[end - 1]!)
    if (found) return found
  }
  return undefined
}

export type IdentityType = { type: string; label?: string; group?: string; identity?: IdentityChoice | undefined }

export const packLooks: Readonly<Record<string, Readonly<{ icon: string; tone: IdentityTone }>>> = {
  "purchasing.Order": { icon: "purchasing", tone: "sky" },
  "treasury.CashAccount": { icon: "till", tone: "plum" },
  "treasury.CashCount": { icon: "count", tone: "blue" },
  "treasury.CountReview": { icon: "approval", tone: "violet" },
  "treasury.CountVariance": { icon: "issue", tone: "slate" },
  "company_leave.Record": { icon: "leave", tone: "petrol" },
  "company_leave.StepEvent": { icon: "history", tone: "slate" },
  "receivables.Receivable": { icon: "receivable", tone: "plum" },
  "receivables.BuyerReport": { icon: "document", tone: "sky" },
  "receivables.BankCredit": { icon: "payment", tone: "blue" },
  "receivables.CreditSource": { icon: "layers", tone: "slate" },
  "receivables.EvidenceRequest": { icon: "mail", tone: "petrol" },
  "receivables.AllocationProposal": { icon: "review", tone: "violet" },
  "report_reconciliation.ReconciliationCase": { icon: "ticket", tone: "blue" },
  "report_reconciliation.RevisionLink": { icon: "history", tone: "slate" },
}

const known = (tone: string | undefined): tone is IdentityTone => identityTones.some(item => item === tone)

export function identityChoice(choice: IdentityChoice | undefined) {
  if (choice?.icon !== undefined && !icons.has(choice.icon)) throw Error("Choose an icon from the list.")
  if (choice?.tone !== undefined && !known(choice.tone)) throw Error("Choose a colour from the list.")
}

const domainOf = (type: string) => type.includes(".") ? type.slice(0, type.lastIndexOf(".")) : ""

export function typeIdentities(types: readonly IdentityType[]): ReadonlyMap<string, TypeIdentity> {
  const groups = Map.groupBy(types, item => item.group ?? domainOf(item.type))
  return new Map([...groups.values()].flatMap(group => [...groupIdentities(group)]))
}

function typeMeaning(type: string, label: string) {
  const domain = domainOf(type), local = type.slice(type.lastIndexOf(".") + 1)
  if (domain && local === "StepEvent") return icons.get("history")
  const name = domain && local === "Record" ? domain : local
  return meaningOf(name.replace(/^(?:company|app)_/, "")) ?? meaningOf(label)
}

function groupIdentities(types: readonly IdentityType[]): ReadonlyMap<string, TypeIdentity> {
  const result = new Map<string, TypeIdentity>()
  const owners = new Map<string, string>()
  const ordered = [...types].sort((a, b) => a.type < b.type ? -1 : a.type > b.type ? 1 : 0)
  const read = ordered.map(item => {
    const meaning = typeMeaning(item.type, item.label ?? "")
    const given = Object.hasOwn(packLooks, item.type) ? packLooks[item.type] : undefined
    const icon = item.identity?.icon !== undefined && icons.has(item.identity.icon) ? item.identity.icon : given?.icon
    const tone = known(item.identity?.tone) ? item.identity.tone : given?.tone
    return { type: item.type, meaning, icon, tone, kind: meaning?.[2] ?? (icon ? icons.get(icon)![2] : "other") }
  })
  const tones = new Set(read.flatMap(item => item.tone ? [item.tone] : []))
  const freeTone = (kind: IdentityKind) => {
    const start = identityTones.indexOf(kindTones[kind])
    const free = identityTones.map((_, at) => identityTones[(start + at) % identityTones.length]!).find(tone => !tones.has(tone))
    return free ?? kindTones[kind]
  }
  const place = (type: string, icon: string, tone: IdentityTone, kind: IdentityKind, clash = "") => {
    result.set(type, { icon, tone, kind, clash })
    if (!owners.has(icon)) owners.set(icon, type)
    tones.add(tone)
  }
  for (const item of read) if (item.icon) place(item.type, item.icon, item.tone ?? freeTone(item.kind), item.kind)
  for (const item of read) {
    if (item.icon) continue
    const wanted = item.meaning?.[0]
    const start = hash(item.type) % spare.length
    const options = [...wanted ? [wanted] : [], ...spare.map((_, at) => spare[(start + at) % spare.length]!)]
    const free = options.find(icon => !owners.has(icon))
    if (free) {
      place(item.type, free, item.tone ?? freeTone(item.kind), item.kind, wanted && free !== wanted ? owners.get(wanted) ?? "" : "")
      continue
    }
    const taken = new Set([...result.values()].map(mark => mark.icon + "/" + mark.tone))
    const pairs = options.flatMap(icon => identityTones.map(tone => ({ icon, tone })))
    const pair = pairs.find(({ icon, tone }) => (!item.tone || item.tone === tone) && !taken.has(icon + "/" + tone)) ?? pairs[0]!
    place(item.type, pair.icon, pair.tone, item.kind, owners.get(wanted ?? pair.icon) ?? "")
  }
  return result
}

export function typeIdentity(type: IdentityType): TypeIdentity {
  return typeIdentities([type]).get(type.type)!
}

export type IdentityFact = { label: string; value: string }
export type IdentityCard = { id: string; name: string; kind: string; mark: IdentityMark; status: string; statusTone: string; facts: IdentityFact[] }

export function identityCard(card: { id: string; name: string; kind: string; mark: IdentityMark; status?: string; statusTone?: string; facts?: readonly (IdentityFact & { readable?: boolean })[] }): IdentityCard {
  return { id: card.id, name: card.name, kind: card.kind, mark: card.mark, status: card.status ?? "", statusTone: card.statusTone ?? "neutral",
    facts: (card.facts ?? []).filter(fact => fact.readable !== false && fact.value).slice(0, 3).map(({ label, value }) => ({ label, value })) }
}

export type IdentityApp = { id: string; type: string; label?: string; identity?: IdentityChoice | undefined }

export function appIdentities(apps: readonly IdentityApp[], types: ReadonlyMap<string, TypeIdentity>): ReadonlyMap<string, TypeIdentity> {
  const claims = apps.map(app => {
    const own = types.get(app.type)
    return { type: app.id, label: app.label ?? "", source: app.type, identity: { ...own ? { icon: own.icon, tone: own.tone } : {}, ...app.identity }, chosen: !!app.identity?.icon }
  }).sort((a, b) => a.chosen !== b.chosen ? (a.chosen ? -1 : 1) : a.source < b.source ? -1 : a.source > b.source ? 1 : a.type < b.type ? -1 : 1)
  const result = new Map<string, TypeIdentity>(), owners = new Map<string, string>()
  for (const app of claims) {
    const mark = typeIdentity({ type: app.source || app.type, label: app.label, identity: app.identity })
    const start = hash(app.type) % spare.length
    const icon = !owners.has(mark.icon) || app.chosen ? mark.icon
      : spare.map((_, at) => spare[(start + at) % spare.length]!).find(item => !owners.has(item)) ?? mark.icon
    result.set(app.type, { ...mark, icon, clash: owners.get(mark.icon) ?? "" })
    if (!owners.has(icon)) owners.set(icon, app.type)
  }
  return result
}

export const seededTone = (id: string): IdentityTone => identityTones[hash(id) % identityTones.length]!

export const hiddenMark: IdentityMark = Object.freeze({ shape: "square", picture: "", initials: "", icon: "hidden", tone: "neutral" })

export const hiddenPerson: IdentityMark = Object.freeze({ ...hiddenMark, shape: "circle" })

const ownPicture = (value: string) => /^\/(?!\/)[^\\\s]*$/.test(value) || /^data:image\/(png|jpeg|webp|gif);base64,[A-Za-z0-9+/=]+$/.test(value) ? value : ""

export function typeMark(identity: TypeIdentity): IdentityMark {
  return { shape: "square", picture: "", initials: "", icon: identity.icon, tone: identity.tone }
}

export function personMark(person: { id: string; name: string; picture?: string }): IdentityMark {
  const picture = ownPicture(person.picture ?? "")
  const initials = recordInitials(person.name)
  return { shape: "circle", picture, initials: picture ? "" : initials, icon: "person", tone: seededTone(person.id) }
}

export function recordMark(identity: TypeIdentity, record: { id: string; name: string; picture?: string; readable?: boolean }): IdentityMark {
  if (record.readable === false) return hiddenMark
  if (identity.kind === "person" && identity.icon !== "people") return personMark(record)
  const picture = identity.kind === "organization" || identity.kind === "product" ? ownPicture(record.picture ?? "") : ""
  if (identity.kind !== "organization") return { ...typeMark(identity), picture }
  return { shape: "square", picture, initials: picture ? "" : recordInitials(record.name), icon: identity.icon, tone: seededTone(record.id) }
}
