import type { StudioPanel, Outcome } from "./studio-view.ts"

export const behaviorMessages: Record<string, string> = {
  Workflow: "سير العمل",
  Scenarios: "السيناريوهات",
  "Search in scope": "بحث في النطاق",
  "Field or function": "حقل أو دالة",
  Case: "حالة",
  Matched: "متطابق",
  Changed: "تغيّر",
  "Could not run": "تعذّر التشغيل",
  "Draft admitted.": "قُبلت المسودة.",
  "Expression admitted. Save to keep the change.": "قُبل التعبير. احفظ للاحتفاظ بالتغيير.",
  "Updated the test name.": "حُدّث اسم الاختبار.",
  "Test removed from this draft. Historical releases are unchanged.":
    "أُزيل الاختبار من المسودة وبقيت الإصدارات السابقة دون تغيير.",
  Actions: "الإجراءات",
  Path: "المسار",
  Diagram: "المخطط",
  "Flow view": "عرض سير العمل",
  "Connect stages": "ربط المراحل",
  "Connect workflow stages": "ربط مراحل سير العمل",
  "Cancel connection": "إلغاء الربط",
  "Connect from": "ابدأ الربط من",
  "Connect to": "اربط مع",
  "Selected starting stage": "مرحلة البدء المحددة",
  Selected: "محدّد",
  "Choose a starting stage.": "اختر مرحلة البدء.",
  "Choose a record stage.": "اختر مرحلة للسجل.",
  "Choose the destination stage.": "اختر المرحلة التالية.",
  "Choose a different destination stage.": "اختر مرحلة تالية مختلفة.",
  "Choose a step": "اختر خطوة",
  "Close expanded diagram": "إغلاق المخطط الموسّع",
  "Canvas controls": "أدوات المخطط",
  "Fit graph to view": "ملاءمة المخطط للشاشة",
  Fit: "ملاءمة",
  "Zoom out": "تصغير",
  "Zoom in": "تكبير",
  "Reset zoom to 100%": "إعادة التكبير إلى ١٠٠٪",
  "Exit expanded graph": "الخروج من المخطط الموسّع",
  "Expand graph": "توسيع المخطط",
  "Start by adding a transition or field mapping.": "ابدأ بإضافة انتقال أو ربط حقل.",
  "No matches": "لا توجد نتائج",
  Insert: "إدراج",
  "New record": "سجل جديد",
  "Record stage": "مرحلة السجل",
  "Add transition": "إضافة انتقال",
  "Create a new state change": "أنشئ انتقالًا بين حالتين",
  "Unsaved connection": "ربط غير محفوظ",
  "On record only": "في السجل فقط",
  "Independent review": "مراجعة مستقلة",
  "Return to record": "العودة إلى السجل",
  "Queue next work": "العودة إلى قائمة المهام",
  Editor: "محرّر",
  Reviewer: "مراجع",
  Approver: "معتمِد",
  Viewer: "مشاهد",
  Administrator: "مسؤول",
  Yes: "نعم",
  No: "لا",
  "Action key": "مفتاح الإجراء",
  "Action label": "اسم الإجراء",
  "From stage": "من المرحلة",
  "Next stage": "المرحلة التالية",
  "Who can run this step": "من يمكنه تنفيذ هذه الخطوة",
  "Require a different person": "اشتراط شخص آخر",
  "Show this step as a task": "إظهار الخطوة كمهمة",
  "After completion": "بعد الإكمال",
  "Stay on record": "البقاء في السجل",
  "Return to queue": "العودة إلى قائمة الانتظار",
  "Use a lowercase key such as approved or needs_changes.":
    "استخدم مفتاحًا بحروف إنجليزية صغيرة مثل approved أو needs_changes.",
  "The creator and the last person to change this record cannot run an independent step.":
    "لا يمكن لمن أنشأ السجل أو لآخر من عدّله تنفيذ خطوة مستقلة.",
  "Choose No to keep the action on the record without adding it to My work or Needs attention. The same duties and rules apply.":
    "اختر «لا» للإبقاء على الإجراء في السجل دون إضافته إلى «عملي» أو «بحاجة إلى انتباه». تبقى المسؤوليات والقواعد نفسها سارية.",
  "Applies to this app only.": "ينطبق على هذا التطبيق فقط.",
  "Each step moves a record to a new stage. Multiple steps can start at the same stage.":
    "تنقل كل خطوة السجل إلى مرحلة جديدة. يمكن أن تبدأ عدة خطوات من المرحلة نفسها.",
  "Follow each labeled route from its starting stage to the next stage":
    "تتبّع كل مسار من مرحلة البدء إلى المرحلة التالية",
  "Outgoing steps": "الخطوات التالية",
  "Starts in": "يبدأ في",
  Connect: "ربط",
  "Add branch from": "إضافة فرع من",
  "Company object": "كائن الشركة",
  "Changes apply to": "تنطبق التغييرات على",
  "No apps yet": "لا توجد تطبيقات بعد",
  Rule: "قاعدة",
  "New step": "خطوة جديدة",
  "Stage key": "مفتاح المرحلة",
  "Stable key": "مفتاح ثابت",
  "Optional. Starts with a letter. Use lowercase letters, digits and underscores.":
    "اختياري. ابدأ بحرف واستخدم حروفًا إنجليزية صغيرة وأرقامًا وشرطات سفلية.",
  "Starting stage": "مرحلة البدء",
  "New records begin here. Renaming this stage updates the matching steps in the draft.":
    "تبدأ السجلات الجديدة هنا. تغيير اسم المرحلة يحدّث الخطوات المرتبطة بها في المسودة.",
  Next: "التالي",
  "No steps yet.": "لا توجد خطوات بعد.",
  "Add branch": "إضافة فرع",
  "Each completed change is recorded with its revision, time and actor in the record history.":
    "يحفظ سجل التغييرات رقم المراجعة والوقت والمنفّذ لكل تغيير مكتمل.",
  "Record step history": "تسجيل سجل الخطوات",
  "Adds a timeline for new changes. Earlier steps cannot be reconstructed.":
    "يضيف تسلسلًا زمنيًا للتغييرات الجديدة. لا يمكن استعادة الخطوات السابقة.",
  "Save starting stage": "حفظ مرحلة البدء",
  "Arrives via": "الوصول عبر",
  "Final stage": "المرحلة النهائية",
  "This stage is part of the current draft.": "هذه المرحلة جزء من المسودة الحالية.",
  "Name the step and choose who can run it. The connection is only a preview until you add the step.":
    "سمِّ الخطوة واختر من يمكنه تنفيذها. يظل الربط معاينة حتى تضيف الخطوة.",
  "Choose the current stage and name the next one.": "اختر المرحلة الحالية وسمِّ المرحلة التالية.",
  "Changing duties requires access management permission.": "يتطلب تغيير المسؤوليات صلاحية إدارة الوصول.",
  "Save step": "حفظ الخطوة",
  "Add step": "إضافة خطوة",
  "+ Add step": "+ إضافة خطوة",
  "Remove step": "حذف الخطوة",
  Step: "خطوة",
  "Step moved.": "نُقلت الخطوة.",
  "Test step moved.": "نُقلت خطوة الاختبار.",
  "Move up": "نقل لأعلى",
  "Move down": "نقل لأسفل",
  "Saved to your draft.": "حُفظ في المسودة.",
  "Removed from draft.": "حُذف من المسودة.",
  "Only when": "فقط عندما",
  operator: "عامل المقارنة",
  value: "القيمة",
  "Has a value": "له قيمة",
  Equals: "يساوي",
  "Differs from": "يختلف عن",
  Above: "أكبر من",
  Below: "أقل من",
  "At least": "على الأقل",
  "At most": "على الأكثر",
  Remove: "إزالة",
  "No outgoing transitions are defined. This stage is currently a stopping point.":
    "لم تُحدّد انتقالات صادرة. ينتهي المسار حاليًا عند هذه المرحلة.",
  "Additional branch pairs were not analyzed in this preview.": "لم تحلّل المعاينة أزواج الفروع الإضافية.",
  "Branch coverage is unclear: the candidate space exceeds this preview's analysis bound.":
    "تغطية الفروع غير واضحة لأن الاحتمالات تتجاوز حدود تحليل المعاينة.",
  "No uncovered example appeared in the bounded branch sample. This is static guidance, not an authorization or exhaustive proof.":
    "لم تظهر حالة غير مغطاة في العيّنة المحدودة. هذه إرشادات فقط ولا تثبت وجود الصلاحية أو شمول الاختبار.",
  "Exercise real actions in order on one sample record. Each step must match the outcome you choose.":
    "نفّذ إجراءات حقيقية بالتتابع على سجل تجريبي. يجب أن تطابق كل خطوة النتيجة التي تختارها.",
  "Workflow test": "اختبار سير العمل",
  "Test sequence": "تسلسل الاختبار",
  "Uses the current model, rules and assignments. Test values are stored with this draft and its releases. Use invented data.":
    "يستخدم النموذج والقواعد والتعيينات الحالية. تُحفظ قيم الاختبار مع المسودة وإصداراتها. استخدم بيانات وهمية.",
  "Generate a starting sequence from the workflow, or add steps individually. Assign people before generating a sequence.":
    "أنشئ تسلسلًا أوليًا من سير العمل أو أضف الخطوات منفردة. عيّن الأشخاص قبل إنشاء التسلسل.",
  "Generate scenario": "إنشاء سيناريو",
  "Default path": "المسار الافتراضي",
  "Test through": "اختبار حتى",
  "Saved tests": "الاختبارات المحفوظة",
  "Run scenario": "تشغيل السيناريو",
  "Clear scenario": "مسح السيناريو",
  "Saved decision tests": "اختبارات القرار المحفوظة",
  "Compare the current draft with the exact outcomes you saved. Each case starts with a fresh record in a separate test workspace.":
    "قارن المسودة الحالية بالنتائج المحفوظة. تبدأ كل حالة بسجل جديد في مساحة اختبار منفصلة.",
  "Run saved tests": "تشغيل الاختبارات المحفوظة",
  "Run saved test": "تشغيل الاختبار المحفوظ",
  "Choose who runs the action and what should happen.": "اختر من ينفّذ الإجراء والنتيجة المتوقعة.",
  "Case name": "اسم الحالة",
  "Open in decision table": "فتح في جدول القرارات",
  Rename: "تغيير الاسم",
  "Remove test": "حذف الاختبار",
  "Test steps added. Review the inputs or run the scenario.": "أُضيفت خطوات الاختبار. راجع المدخلات أو شغّل السيناريو.",
  "Act as": "التنفيذ بصفة",
  "Expected result": "النتيجة المتوقعة",
  Reference: "المرجع",
  "Expected record version": "إصدار السجل المتوقع",
  "Save test step": "حفظ خطوة الاختبار",
  "Add test step": "إضافة خطوة اختبار",
  Test: "اختبار",
  "Test this path": "اختبار هذا المسار",
  "Choose a model field to reuse its full type and bounds.": "اختر حقلًا من النموذج لإعادة استخدام نوعه وحدوده.",
  Value: "القيمة",
  Name: "الاسم",
  Type: "النوع",
  "Display name": "الاسم المعروض",
  "Advance clock": "تقديم الوقت",
  ID: "المعرّف",
  "The runtime did not confirm every step.": "لم يؤكّد محرك التشغيل جميع الخطوات.",
  "Add a step before running this scenario.": "أضف خطوة قبل تشغيل هذا السيناريو.",
  "Choose a stage name that is not already in use.": "اختر اسمًا غير مستخدم للمرحلة.",
  Add: "إضافة",
  Create: "إنشاء",
  Edit: "تعديل",
  Allowed: "مسموح",
  Refused: "مرفوض",
  "Missing duty": "مسؤولية مفقودة",
  "Permission denied": "رُفض الإذن",
  "Route condition": "شرط المسار",
  "Independent step": "خطوة مستقلة",
  "Stale revision": "مراجعة قديمة",
  "Wrong stage": "مرحلة غير صحيحة",
  "Edit locked": "التعديل مقفل",
  "Missing field": "حقل مفقود",
  Scenario: "سيناريو",
  "Scenario settings": "إعدادات السيناريو",
  "Export scenario": "تصدير السيناريو",
  "Copy scenario": "نسخ السيناريو",
  "Scenario file": "ملف السيناريو",
  "Sample organization": "المؤسسة التجريبية",
  "Sample environment": "البيئة التجريبية",
  "Organization override": "مؤسسة بديلة",
  "Environment override": "بيئة بديلة",
  "Leave blank to use this workspace.": "اتركه فارغًا لاستخدام مساحة العمل الحالية.",
  "Leave blank to use the scenario scope.": "اتركه فارغًا لاستخدام نطاق السيناريو.",
  "Any receipt": "أي إيصال",
  New: "جديد",
  Replay: "إعادة التشغيل",
  "Leave blank to skip.": "اتركه فارغًا للتخطي.",
  "Separate identifiers with commas.": "افصل المعرّفات بفواصل.",
  "For example, 200 or 403.": "مثل 200 أو 403.",
  Expected: "المتوقع",
  "Every step matched.": "تطابقت جميع الخطوات.",
  Passed: "نجح",
  Run: "تشغيل",
  Read: "قراءة",
  Reveal: "كشف",
  get_object: "قراءة السجل",
  advance_clock: "تقديم الوقت",
  reveal: "كشف",
  action: "إجراء",
  "Add payload field": "إضافة حقل للبيانات المرفقة",
  "Edit type": "تعديل النوع",
  Lifecycle: "دورة الحياة",
  "Initial state": "الحالة الأولية",
  State: "الحالة",
  pin: "تثبيت",
  produce: "إنشاء",
  consume: "استهلاك",
  create: "إنشاء",
  update: "تحديث",
  cancel: "إلغاء",
  submit: "إرسال",
  precondition: "شرط مسبق",
  permission: "صلاحية",
  conflict: "تعارض",
  invalid: "غير صالح",
  limit: "حدّ",
  visibility: "رؤية",
  internal: "داخلي",
  "Record ID expression": "تعبير معرّف السجل",
  bool: "قيمة منطقية",
  text: "نص",
  date: "تاريخ",
  int: "عدد صحيح",
  decimal: "عدد عشري",
  instant: "لحظة زمنية",
  duration: "مدة",
  currency: "عملة",
  record: "سجل",
  list: "قائمة",
  enum: "خيارات",
  option: "اختياري",
  named: "نوع مسمّى",
  current: "الحالي",
  "Inspect the pack’s actions, company duties, object handoffs and page destinations.":
    "راجع إجراءات الحزمة ومسؤوليات الشركة وتسليم الكائنات ووجهات الصفحات.",
  "Template-defined actions and checks · Arrows show possible handoffs. The engine determines what can run.":
    "إجراءات وفحوص القالب · تشير الأسهم إلى عمليات التسليم الممكنة. يحدد المحرك ما يمكن تشغيله.",
  "Available from": "متاح من",
  "Selected record": "السجل المحدّد",
  "Import list": "قائمة الاستيراد",
  "Account setup": "إعداد الحساب",
  "Who can act": "من يمكنه التنفيذ",
  "Company duty IDs": "معرّفات مسؤوليات الشركة",
  "Required records": "السجلات المطلوبة",
  "Information requested": "المعلومات المطلوبة",
  "Checks before saving": "فحوص ما قبل الحفظ",
  Effect: "الأثر",
  Unassigned: "غير معيّن",
  None: "لا يوجد",
  "No writes declared.": "لا توجد عمليات إسناد.",
  "Return to the queue": "العودة إلى القائمة",
  "Save destination": "حفظ الوجهة",
  "Action destination saved in the draft.": "حُفظت وجهة الإجراء في المسودة.",
  "The saved destination overrides the template page declaration.": "الوجهة المحفوظة تحل محل وجهة صفحة القالب.",
  Record: "سجل",
  Import: "استيراد",
  Setup: "إعداد",
  Needs: "يتطلب",
  Creates: "ينشئ",
}

export function behaviorText(value: string, locale: string) {
  return locale.startsWith("ar") && Object.hasOwn(behaviorMessages, value) ? behaviorMessages[value]! : value
}

const translate = (value: string) => behaviorText(value, "ar")
const parts = (value: string) => value.split(" · ").map(translate).join(" · ")
const prefixed = (value: string, keys: string[]) => {
  const key = keys.find((key) => value.startsWith(key + " "))
  return key ? translate(key) + value.slice(key.length) : translate(value)
}
function note(value: string) {
  if (value.startsWith("Company object · "))
    return value
      .replace(/^Company object/, translate("Company object"))
      .replace(" · Changes apply to ", " · " + translate("Changes apply to") + " ")
      .replace(/No apps yet$/, translate("No apps yet"))
  return prefixed(value, ["Action key", "Next", "Rule", "Arrives via", "Expected result"])
}
function graphText(graph: StudioPanel["graphs"][number]) {
  const lifecycle = graph.title === "Lifecycle"
  const workflow = graph.title === "Workflow"
  const title = graph.title.endsWith(" workflow")
    ? translate("Workflow") + " · " + graph.title.slice(0, -9)
    : translate(graph.title)
  return {
    ...graph,
    title,
    caption: lifecycle ? graph.caption : translate(graph.caption),
    facts: lifecycle
      ? graph.facts
      : graph.facts.map((f) => ({ ...f, label: translate(f.label), value: translate(f.value) })),
    nodes: graph.nodes.map((n) => {
      if (n.kind === "state") return { ...n, detail: translate(n.detail) }
      if (n.kind === "add" || n.id.startsWith("connect/"))
        return { ...n, title: translate(n.title), detail: translate(n.detail), context: translate(n.context) }
      if (lifecycle) return n
      return {
        ...n,
        detail: workflow ? n.detail : parts(n.detail),
        context: workflow ? parts(n.context) : prefixed(n.context, ["Needs", "Creates"]),
      }
    }),
    edges: workflow ? graph.edges.map((e) => ({ ...e, label: parts(e.label) })) : graph.edges,
  }
}
function numberLabel(value: string) {
  return value.replace(
    /^(\d+) (?:steps?|cases?)$/,
    (_, n) => n + " " + translate(value.includes("case") ? "Case" : "Step"),
  )
}
function optionLabel(section: string, key: string, id: string, value: string) {
  if (section === "workflow") {
    if (["independent", "task", "role", "after", "history"].includes(key) || key.endsWith("_operator") || !id)
      return translate(value)
  } else if (section === "scenarios") {
    if ((key === "target" && !id) || key === "expect") return translate(value)
  } else if (section === "declarations") {
    if (key === "type") return parts(value)
    if (["mode", "operation", "replay"].includes(key) || (key === "status" && id === value) || id === "@id")
      return translate(value)
  }
  return value
}
function fieldLabel(key: string, label: string) {
  if (key.startsWith("in_") && key !== "in_reference" && key !== "in_previous") return label
  if (key.startsWith("id_")) return label.replace(/ · ID$/, " · " + translate("ID"))
  if (key.startsWith("expect_")) return prefixed(label, ["Expected"])
  if (key.startsWith("when"))
    return label.replace(
      /^Only when (\d+)(?: (operator|value))?$/,
      (_, n, suffix) => translate("Only when") + " " + n + (suffix ? " · " + translate(suffix) : ""),
    )
  return translate(label)
}
function scenarioRow(r: StudioPanel["rows"][number]) {
  if (r.id === "saved" || r.id === "@") return { ...r, label: translate(r.label), detail: numberLabel(r.detail) }
  if (r.id.startsWith("+"))
    return {
      ...r,
      label: "+ " + (["+create", "+edit"].includes(r.id) ? translate(r.label.slice(2)) : r.label.slice(2)),
    }
  if (r.id.startsWith("case/")) return { ...r, detail: prefixed(r.detail, ["Refused"]) }
  return {
    ...r,
    tag: translate(r.tag),
    label: r.label.replace(/^(\d+\. )(Create|Edit)$/, (_, n, verb) => n + translate(verb)),
  }
}
function declarationRow(r: StudioPanel["rows"][number]) {
  if (r.tag === "section") return r
  if (r.tag === "Binding") return { ...r, detail: prefixed(r.detail, ["pin", "produce", "consume"]) }
  if (r.tag === "Input") return { ...r, detail: translate(r.detail) }
  if (r.tag === "Connector command")
    return { ...r, detail: r.detail.replace(/( · )(create|update|submit|cancel)$/, (_, sep, v) => sep + translate(v)) }
  if (r.id.includes("/scenario/"))
    return {
      ...r,
      label: r.id.includes("/+/")
        ? prefixed(r.label, ["Read", "Reveal", "Run"])
        : r.tag === "Scenario"
          ? translate(r.label)
          : r.label,
      detail: r.tag === "Scenario" ? r.detail : translate(r.detail),
      tag: translate(r.tag),
    }
  return r
}
export function localizeBehavior(view: StudioPanel, locale: string): StudioPanel {
  const { section, item } = view
  if (!locale.startsWith("ar") || !["workflow", "declarations", "scenarios"].includes(section)) return view
  const flow = section === "workflow",
    scenarios = section === "scenarios"
  let heading = view.heading
  if (flow && (["@", "+"].includes(item) || item.startsWith("path/") || item.startsWith("connect/")))
    heading = prefixed(heading, ["Connect", "Add branch from"])
  if (scenarios && !item.startsWith("case/")) {
    const verb = ["Test", "Add"].find((key) => heading.startsWith(key + " "))
    if (verb) {
      const label = heading.slice(verb.length + 1)
      heading = translate(verb) + " " + (["Create", "Edit"].includes(label) ? translate(label) : label)
    } else heading = translate(heading)
  }
  if (
    section === "declarations" &&
    item.includes("/scenario/") &&
    item.split("/").length > 3 &&
    ["Scenario settings", "Export scenario", "Advance clock"].includes(heading)
  )
    heading = translate(heading)
  return {
    ...view,
    title: translate(view.title),
    caption: translate(view.caption),
    group: translate(view.group),
    heading,
    description:
      section === "declarations"
        ? view.description.replace(/ · Step (\d+)$/, (_, n) => " · " + translate("Step") + " " + n)
        : note(view.description),
    fields: view.fields.map((f) => ({
      ...f,
      label: fieldLabel(f.key, f.label),
      hint: translate(f.hint),
      options: f.options.map((o) => ({ ...o, label: optionLabel(section, f.key, o.id, o.label) })),
    })),
    notes: view.notes.map(note),
    controls: view.controls.map((c) => ({ ...c, label: translate(c.label) })),
    graphs: view.graphs.map(graphText),
    rows: scenarios
      ? view.rows.map(scenarioRow)
      : flow
        ? view.rows.map((r) => ({
            ...r,
            label: r.id === "@" || r.id === "+" || r.id.startsWith("connect/") ? translate(r.label) : r.label,
            tag: translate(r.tag),
            detail: prefixed(r.detail, ["Starts in"]),
          }))
        : view.rows,
    starters: (view.starters ?? []).map(declarationRow),
  }
}
export function localizeOutcome(result: Outcome, locale: string, section: string): Outcome {
  if (!locale.startsWith("ar") || !["workflow", "scenarios", "declarations"].includes(section)) return result
  return {
    ...result,
    message: translate(result.message),
    lines: result.lines.map((line) =>
      line
        .replace(/^(\d+ · )(advance_clock|reveal|get_object)( · )/, (_, n, op, sep) => n + translate(op) + sep)
        .replace(/ · Passed$/, " · " + translate("Passed")),
    ),
    checks: result.checks.map((check) => ({ ...check, tag: translate(check.tag) })),
  }
}
