import type { MemberModel } from "./generated-model.ts"
import { sameLanguage } from "./generated-labels.ts"
import type { Fact, Offer, WorkAdapter, WorkItem, WorkList } from "./work-items.ts"

import { FieldError } from "./work-form.ts"

export type Say = (text: string) => string

export const pageWords: Readonly<Record<string, Readonly<Record<string, string>>>> = {
  ar: {
    "A different person must take this step.": "يجب أن ينفّذ هذه الخطوة شخص آخر.",
    "Cash count": "جرد النقدية",
    "Receivables": "المستحقات",
    "Finance": "المالية",
    "Collector": "المحصّل",
    "Reviewer": "المراجع",
    "Supervisor": "المشرف",
    "Unassigned": "غير معيّن",
    "Assigned cashier": "أمين الصندوق المسؤول",
    "Shift": "الوردية",
    "Opening": "الافتتاح",
    "Count": "الجرد",
    "Review": "المراجعة",
    "Close": "الإغلاق",
    "Closed": "مغلقة",
    "Ready for a first shift": "جاهز لأول وردية",
    "Waiting for count": "بانتظار الجرد",
    "Count ready for review": "الجرد جاهز للمراجعة",
    "Variance": "فرق",
    "Balanced": "مطابق",
    "Reviewed": "تمت المراجعة",
    "Status unavailable": "الحالة غير متاحة",
    "Opening float": "رصيد الافتتاح",
    "Count submitted": "الجرد المقدَّم",
    "Recorded variance": "الفرق المسجّل",
    "Calculated difference": "الفرق المحسوب",
    "Reconciler": "المراجِع",
    "Outcome": "النتيجة",
    "Expected": "المتوقع",
    "Counted": "المعدود",
    "Count differs from opening float": "الجرد يختلف عن رصيد الافتتاح",
    "Count matches opening float": "الجرد يطابق رصيد الافتتاح",
    "Opening float recorded": "سُجّل رصيد الافتتاح",
    "Shift closed": "أُغلقت الوردية",
    "Shift opened": "فُتحت الوردية",
    "Count reviewed": "رُوجع الجرد",
    "Open tills": "الأدراج المفتوحة",
    "Needs review": "بحاجة إلى مراجعة",
    "A different supervisor must compare the submitted count with the protected opening float.": "يجب أن يقارن مشرف آخر الجرد المقدَّم برصيد الافتتاح المحمي.",
    "The assigned cashier can submit one observed count.": "يمكن لأمين الصندوق المسؤول تقديم جرد واحد.",
    "A supervisor can open the next shift.": "يمكن للمشرف فتح الوردية التالية.",
    "The count differs from the opening float. A supervisor can close the shift; the variance stays in history.": "الجرد يختلف عن رصيد الافتتاح. يمكن للمشرف إغلاق الوردية، ويبقى الفرق في السجل.",
    "A supervisor can close the reviewed shift.": "يمكن للمشرف إغلاق الوردية التي تمت مراجعتها.",
    "No cash till needs attention.": "لا يوجد درج نقدي يحتاج إلى انتباه.",
    "Created": "أُنشئ",
    "Create": "إنشاء",
    "Edit": "تعديل",
    "Created by": "أنشأه",
    "Last updated": "آخر تحديث",
    "Last updated by": "آخر من حدّثه",
    "Revision": "المراجعة رقم",
    "Stage": "المرحلة",
    "Reference": "المرجع",
    "Unknown": "غير معروف",
    "Edit record": "تعديل السجل",
    "Update the record fields and record who made this change.": "حدّث حقول السجل وسجّل من أجرى هذا التغيير.",
    "Workflow complete.": "اكتمل سير العمل.",
    "Waiting for the next person.": "بانتظار الشخص التالي.",
    "Optional actions are available.": "تتوفر إجراءات اختيارية.",
    "Optional actions may be available to another person.": "قد تتوفر إجراءات اختيارية لشخص آخر.",
    "This action no longer matches the record. Refresh to see the available steps.": "لم يعد هذا الإجراء مناسبًا للسجل. حدّث الصفحة لعرض الخطوات المتاحة.",
  },
}

const pageForms: Readonly<Record<string, readonly (readonly [RegExp, string])[]>> = {
  ar: [
    [/^Create (.+)$/s, "إنشاء $1"],
    [/^The new record starts in (.+)\.$/s, "يبدأ السجل الجديد في $1."],
    [/^Move this record from (.+) to (.+) using the (.+) role\.$/s, "ينقل هذا السجل من $1 إلى $2 باستخدام دور $3."],
    [/^(.+) · currency$/s, "$1 · العملة"],
  ],
}

export function speaker(locale: string, own: MemberModel, shown: MemberModel): Say {
  if (sameLanguage(locale, "en")) return text => text
  const words = new Map<string, string>()
  const add = (from: string | undefined, to: string | undefined) => {
    if (from && to && from !== to && !words.has(from)) words.set(from, to)
  }
  own.domains.forEach((domain, index) => add(domain.label, shown.domains[index]?.label))
  own.objects.forEach((object, index) => {
    const named = shown.objects[index]
    add(object.label, named?.label)
    add(object.plural, named?.plural)
    add(object.group, named?.group)
    object.fields.forEach((field, at) => add(field.label, named?.fields[at]?.label))
  })
  const page = Object.entries(pageWords).find(([tag]) => sameLanguage(tag, locale))?.[1] ?? {}
  const forms = Object.entries(pageForms).find(([tag]) => sameLanguage(tag, locale))?.[1] ?? []
  return text => {
    if (Object.hasOwn(page, text)) return page[text]!
    const form = words.has(text) ? undefined : forms.find(([pattern]) => pattern.test(text))
    return form ? text.replace(form[0], form[1]) : words.get(text) ?? text
  }
}

export function spoken(adapter: WorkAdapter, say: Say): WorkAdapter {
  const fact = <T extends Fact>(item: T): T => ({ ...item, label: say(item.label), value: sentence(item.value) })
  const sentence = (text: string) => text.split(" ").length > 2 ? say(text) : text
  const named = <T>(enter: () => T): T => {
    try { return enter() }
    catch (error) { throw error instanceof FieldError ? new FieldError({ ...error.problem, field: say(error.problem.field) }) : error }
  }
  const offer = (item: Offer): Offer => ({ ...item, label: say(item.label), consequence: say(item.consequence), ...item.field ? { field: say(item.field) } : {},
    ...item.fields ? { fields: item.fields.map(field => ({ ...field, label: say(field.label) })) } : {},
    ...item.commandFields ? { commandFields: values => named(() => item.commandFields!(values)) } : {} })
  const row = (item: WorkItem): WorkItem => ({ ...item, status: say(item.status), owner: say(item.owner), reason: say(item.reason),
    facts: item.facts.map(fact), history: item.history.map(event => ({ ...event, label: say(event.label), value: sentence(event.value) })),
    offers: item.offers.map(offer),
    ...item.highlights ? { highlights: item.highlights.map(fact) } : {},
    ...item.progress ? { progress: item.progress.map(step => ({ ...step, label: say(step.label) })) } : {},
    ...item.intake ? { intake: { ...item.intake, label: say(item.intake.label) } } : {},
    ...item.reveals ? { reveals: item.reveals.map(reveal => ({ ...reveal, label: say(reveal.label) })) } : {} })
  return { ...adapter,
    refusalMessage: code => {
      const message = adapter.refusalMessage?.(code)
      return message && say(message)
    },
    async load(context): Promise<WorkList> {
      const list = await adapter.load(context)
      return { ...list, rows: list.rows.map(row), offers: list.offers.map(offer), metrics: list.metrics.map(fact), empty: say(list.empty),
        ...list.importHint ? { importHint: say(list.importHint) } : {} }
    } }
}
