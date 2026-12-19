import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { join } from "node:path"
function messageId(source: string) {
  if (source.includes("\0")) throw Error("Invalid source message")
  let hash = 0xcbf29ce484222325n
  for (const byte of new TextEncoder().encode("\0" + source))
    hash = BigInt.asUintN(64, (hash ^ BigInt(byte)) * 0x100000001b3n)
  return "m" + hash.toString(16).padStart(16, "0")
}

const messages = {
  "This sample doesn’t say which source supplied this value.": "لا يحتوي هذا المثال على مصدر موثّق لهذه القيمة.",
  "Where did these values come from?": "من أين جاءت هذه القيم؟",
  "Select a field to see its source and mapping rules.": "اختر حقلاً لعرض مصدره وقواعد تعيينه.",
  "Where did this value come from?": "من أين جاءت هذه القيمة؟",
  "Other fields": "حقول أخرى",
  "Source unknown": "المصدر غير معروف",
  "No source was recorded for this value.": "لم يُسجَّل مصدر لهذه القيمة.",
  "Mapping rules": "قواعد التعيين",
  "These rules show how the field can be filled. They don’t identify which rule ran.": "توضح هذه القواعد كيفية تعبئة الحقل، ولا تُحدّد أيّها نُفِّذ.",
  "Record value unavailable": "قيمة السجل غير متاحة",
  "View record history": "عرض سجل التغييرات",
  "Open source mappings": "عرض تعيينات المصدر",
  "Back to record": "العودة إلى السجل",
  "Show all": "عرض الكل",
  "Source mappings": "تعيينات المصدر",
  "Mapping definition": "تعريف التعيين",
  "Open type fields": "عرض حقول النوع",
  "Sidebar color": "لون الشريط الجانبي",
  "Sky": "سماوي",
  "Auto": "تلقائي",
  "Iris": "بنفسجي",
  "Mint": "نعناعي",
  "Honey": "عسلي",
  "New draft": "مسودة جديدة",
  "Proposed update": "تحديث مقترح",
  "Apply update": "تطبيق التحديث",
  "Save page": "حفظ الصفحة",
  "Practice mode": "وضع التدريب",
  "Cash drawer": "درج النقدية",
  "Drawer number": "رقم الدرج",
  "Open drawer": "فتح الدرج",
  "Opening…": "جارٍ الفتح…",
  "Drawer opened": "تم فتح الدرج",
  "Open another": "فتح درج آخر",
  "We couldn’t confirm whether the drawer opened. Try again with the same number and currency.": "تعذّر تأكيد فتح الدرج. حاول مرة أخرى بنفس الرقم والعملة.",
  "Use up to 36 letters, numbers, dashes or underscores.": "استخدم حتى ٣٦ حرفًا لاتينيًا أو رقمًا أو شرطة أو شرطة سفلية.",
  "This drawer was opened in another currency. Check the drawer number or change the currency.": "فُتح هذا الدرج بعملة أخرى. راجع رقم الدرج أو غيّر العملة.",
  "You don’t have permission to open this drawer.": "ليست لديك صلاحية فتح هذا الدرج.",
  "Couldn’t open this drawer. Check the drawer number and try again.": "تعذّر فتح الدرج. راجع رقم الدرج وحاول مرة أخرى.",
  "Ready for review": "جاهزة للمراجعة",
  "Needs changes before you can use it": "تحتاج إلى تعديلات قبل استخدامها",
  "Sample data": "بيانات تجريبية",
  "First page": "الصفحة الأولى",
  "Previous page": "الصفحة السابقة",
  "Next page": "الصفحة التالية",
  "Last page": "الصفحة الأخيرة",
  "Settings": "الإعدادات",
  "Close settings": "إغلاق الإعدادات",
  "Account unavailable": "الحساب غير متاح",
  "Local preview": "معاينة محلية",
  "Check your connection or sign in again.": "تحقّق من الاتصال أو سجّل الدخول مجددًا.",
  "Local sample · No signed-in account": "بيانات محلية تجريبية · لا يوجد حساب مسجّل الدخول",
  "Workspaces": "مساحات العمل",
  "Loading…": "جارٍ التحميل…",
  "Workspaces unavailable": "مساحات العمل غير متاحة",
  "Appearance": "المظهر",
  "Light": "فاتح",
  "Dark": "داكن",
  "System": "النظام",
  "Language": "اللغة",
  "Switch account": "تبديل الحساب",
  "Sign out to use another account?": "هل تريد تسجيل الخروج لاستخدام حساب آخر؟",
  "Cancel": "إلغاء",
  "Sign out": "تسجيل الخروج",
  "Reload": "إعادة تحميل",
  "Couldn’t confirm the account change.": "تعذّر تأكيد تغيير الحساب.",
  "Read only": "للقراءة فقط",
  "Account": "الحساب",
  "Clear": "مسح",
  "Clear recent views": "مسح العروض الأخيرة",
  "All spaces": "كل المساحات",
  "Find a space": "ابحث عن مساحة",
  "Back to views": "العودة إلى العروض",
  "Done": "تم",
  "Clear search": "مسح البحث",
  "Suggested": "مقترح",
  "Find an option": "ابحث عن خيار",
  "No matching options": "لا توجد خيارات مطابقة",
  "Previous options": "الخيارات السابقة",
  "Next options": "الخيارات التالية",
  "Open original ↗": "فتح الأصل ↗",
  "Preview unavailable": "المعاينة غير متاحة",
  "Retry preview": "إعادة محاولة المعاينة",
  "No exact location": "الموضع الدقيق غير متاح",
  "Select a field to locate it in the source.": "اختر حقلاً لمعرفة موضعه في المصدر.",
  "Select again to show all matches.": "اختر الحقل مرة أخرى لإظهار كل التطابقات.",
  "Spaces": "المساحات",
  "Views and spaces": "العروض والمساحات",
  "Find a view or space": "ابحث عن عرض أو مساحة",
  "Results": "النتائج",
  "No matching views or spaces": "لا توجد عروض أو مساحات مطابقة",
  "Match payment": "مطابقة دفعة",
  "Payment proposal": "مقترح دفعة",
  "Highlights": "تمييز الحقول",
  "Details": "التفاصيل",
  "Hide details": "إخفاء التفاصيل",
  "Open": "فتح",
  "Open original": "فتح الأصل",
  "Extracted fields": "الحقول المستخرجة",
  "Suggested match": "مطابقة مقترحة",
  "Match proposed": "تم اقتراح المطابقة",
  "Submitting…": "جارٍ الإرسال…",
  "No funds will move.": "لن تُحوَّل أي أموال.",
  "Not specified": "غير محدد",
  "Edit as new message": "تعديل كرسالة جديدة",
  "Propose match": "اقتراح مطابقة",
  "Which transfer was this?": "أي حوالة تقصد؟",
  "Site": "الموقع",
  "Recipient": "المستلم",
  "Documents": "المستندات",
  "Couldn’t refresh the drawer details.": "تعذّر تحديث بيانات الدرج.",
  "No matches": "لا توجد نتائج",
  "Search": "بحث",
  "Search workspace": "ابحث في مساحة العمل",
  "Search unavailable": "البحث غير متاح",
  "Pages and spaces": "الصفحات والمساحات",
  "Not in source": "غير موجود في المصدر",
  "Source summary": "ملخص المصدر",
}

const dir = process.argv[2]
if (!dir) throw Error("Expected an Exact project directory")
const work = mkdtempSync(join(dir, ".lexicon-"))
try {
  const file = join(work, "studio.ts")
  const uiStrings = Object.entries(messages).map(([en, ar]) => ({
    namespace: "studio.ui", contentHash: messageId(en), label: { en, ar },
  }))
  const lexicon = { id: "studio.messages", version: "1.0.0", layer: "base",
    requiredLocales: ["en", "ar"], reviewStatus: "needs_review", uiStrings }
  writeFileSync(file, 'import { Norn } from "@norn/authoring/v2"\nexport const messages = Norn.lexicon(' + JSON.stringify(lexicon) + ')\n')
  function norn(...args: string[]) {
    const run = Bun.spawnSync(["norn", ...args, "--org", "local", "--env", "dev"])
    if (run.exitCode !== 0) throw Error(run.stderr.toString() || run.stdout.toString())
    return JSON.parse(run.stdout.toString())
  }
  if (norn("check", "--source", file, "--format", "compact").admitted !== true) throw Error("Lexicon refused")
  const [artifact] = norn("compile", file)
  const tables = { en: new Map<string, string>(), ar: new Map<string, string>() }
  if (artifact?.kind !== "labels") throw Error("Missing Norn labels")
  for (const { target, label } of artifact.payload.entries) {
    if (target.kind !== "uiString" || target.namespace !== "studio.ui" || !Object.hasOwn(messages, label.en)
        || target.contentHash !== messageId(label.en) || tables.en.has(label.en) || !label.ar)
      throw Error("Unknown or duplicate Exact message")
    tables.en.set(label.en, label.en)
    tables.ar.set(label.en, label.ar)
  }
  if (tables.en.size !== uiStrings.length) throw Error("Incomplete Exact messages")
  mkdirSync(join(dir, "strings"), { recursive: true })
  for (const [locale, table] of Object.entries(tables))
    writeFileSync(join(dir, "strings", locale + ".json"), JSON.stringify(Object.fromEntries(table)))
} finally { rmSync(work, { recursive: true, force: true }) }
