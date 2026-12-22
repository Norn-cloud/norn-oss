import type { AccessCell, AccessMatrix } from "../exact/access-matrix.ts"
import type { Blueprint, DraftDeclaration } from "../exact/studio-schema.ts"
import {
  accessPolicyId, checkSecurity, dutyName, nativeMarkings, conditionSummary, maskSummary, markingGap, pruneSecurityDomain, relationText,
  readSecurity, securityCatalogs, securityDomain, separationSummary, type MarkingSpec, type PolicySpec, type SecurityCatalog, type SeparationSpec,
} from "../exact/security-model.ts"
import { checkBlueprint } from "./studio-project.ts"
import { draftRelation } from "./studio-compile.ts"
import { claimLabels, declaredClaims, sealedBy, settled, type AccessRelation, type Grant } from "../exact/access-relation.ts"
import { disclosurePreview } from "./security-disclosure.ts"
import { choice, entry, fieldValue, keyFor, names, quantity, type Active, type Form, type Values } from "./studio-form.ts"
import { createHash } from "node:crypto"
import type { AppDesign } from "../exact/blueprint.ts"

type Scope = Omit<Active, "app"> & { app?: AppDesign; namespace?: string }

const yesNo = [choice("no", "No"), choice("yes", "Yes")]

function catalogFor(ctx: Scope): SecurityCatalog | undefined {
  const namespace = ctx.namespace ?? (ctx.app?.kind === "records" ? ctx.app.source : undefined)
  return namespace === undefined ? undefined : securityCatalogs(ctx.project).find(item => item.namespace === namespace)
}

function guard(f: Form, ctx: Scope) {
  const catalog = catalogFor(ctx)
  if (!catalog) {
    f.heading("Governed by its pack", "This object’s access comes from its installed pack policy. Open Duties to bind it to company roles.")
    return undefined
  }
  return catalog
}

function change(ctx: Scope, namespace: string, mutate: (declarations: DraftDeclaration[]) => void) {
  if (!ctx.editor.assign) throw Error("Access management permission required.")
  const before = JSON.stringify(ctx.project.domains ?? [])
  const duties = ctx.project.duties.slice()
  try {
    mutate(securityDomain(ctx.project, namespace).declarations)
    pruneSecurityDomain(ctx.project, namespace)
    checkSecurity(ctx.project)
    checkBlueprint(ctx.project, ctx.people)
  } catch (error) {
    ctx.project.domains = JSON.parse(before)
    ctx.project.duties = duties
    throw error
  }
}

const spec = <T>(value: T) => value as unknown as DraftDeclaration["spec"]
const key = (values: Values, label: string) => {
  const chosen = (values.key ?? "").trim() || keyFor(fieldValue(values, label))
  if (!/^[a-z][a-z0-9_]{0,47}$/.test(chosen)) throw Error("Use a key that starts with a letter and has lowercase letters, digits and underscores.")
  return chosen
}
const named = (values: Values, field = "label") => {
  const value = fieldValue(values, field).trim()
  if (!value || value.length > 120) throw Error("Enter a name of up to 120 characters.")
  return value
}

export function securityMatrix(project: Blueprint, relation: AccessRelation, catalog: SecurityCatalog, selected = ""): AccessMatrix {
  const words = relationText(project, relation)
  const own = (id: string) => id.slice(0, Math.max(0, id.lastIndexOf("."))) === catalog.namespace
  const all = settled(relation).filter(grant => own(grant.target))
  const security = readSecurity(project)
  const declared = security.markings.filter(item => item.namespace === catalog.namespace)
  const markings = [...new Set([...declared.map(marking => marking.marking), ...nativeMarkings(project, catalog.namespace).map(entry => catalog.namespace + "." + entry.id),
    ...relation.markings.map(marking => marking.id).filter(own), ...all.filter(grant => grant.capability === "reveal" || grant.capability === "declassify").map(grant => grant.target)])]
    .map(id => ({ id, label: words.marking(id), mask: maskSummary(declared.find(item => item.marking === id)?.spec.mask ?? { kind: "redacted" }) }))
  const objects = [...new Set([...relation.objects.map(object => object.id).filter(own), ...all.filter(grant => grant.capability === "read").map(grant => grant.target)])]
  const actions = [...new Set([...relation.actions.map(action => action.id).filter(own), ...all.filter(grant => grant.capability === "run").map(grant => grant.target)])]
  const columns = [
    ...objects.map(id => ({ id: "read:" + id, label: "Read " + words.object(id), detail: id, capability: "read" as const, target: id })),
    ...actions.map(id => ({ id, label: words.action(id), detail: words.blocked(id) || id, capability: "run" as const, target: id })),
    ...markings.map(marking => ({ id: "reveal:" + marking.id, label: "See " + marking.label, detail: marking.mask + " for everyone else", capability: "reveal" as const, target: marking.id })),
    ...markings.map(marking => ({ id: "share:" + marking.id, label: "Share " + marking.label, detail: "Declassify " + marking.label + " into outcomes others can read", capability: "declassify" as const, target: marking.id })),
  ]
  const ids = [...new Set(all.map(grant => grant.role))]
  const rows = ids.map(role => {
    const mine = all.filter(grant => grant.role === role)
    const cells: AccessCell[] = columns.map(column => {
      const found = mine.filter(grant => grant.capability === column.capability && grant.target === column.target)
      if (!found.length) return { id: column.id, state: "none", label: "—", detail: column.detail }
      const free = found.find(grant => !grant.conditions.length)
      const detail = free ? words.role(role) + " " + words.phrase(free) + "." : [...new Set(found.map(grant => words.role(role) + " " + words.phrase(grant) + "."))].join(" Or: ")
      return { id: column.id, state: free ? "granted" : "constrained", label: free ? "Granted" : "Granted · checked", detail }
    })
    const sources = [...new Set(mine.map(grant => own(grant.policy) ? grant.policy.slice(catalog.namespace.length + 1) : grant.policy))]
    return { id: "role:" + role, label: words.role(role), detail: role + " · " + sources.join(", "), tag: quantity(cells.filter(cell => cell.state !== "none").length, "ability", "abilities"), cells }
  })
  return { title: "Who can do what", caption: "Every cell comes from the compiled policies the cell enforces. Members of the policy that admits an action run every action it admits. Checked cells hold only under a condition or a separation rule.",
    scope: catalog.label + " · " + catalog.namespace, count: quantity(rows.length, "role"), selected, empty: rows.length === 0, actions: columns.map(({ id, label, detail }) => ({ id, label, detail })), rows,
    claims: declaredClaims(relation, claim => own(claim.action), words.action) }
}

function relationOf(f: Form, ctx: Scope) {
  try { return draftRelation(ctx.dir, ctx.project) }
  catch (error) {
    f.note("Studio shows access only from the compiled draft, and the draft does not compile yet. " + (error instanceof Error ? error.message : String(error)).slice(0, 240))
    return undefined
  }
}

function grantLines(project: Blueprint, relation: AccessRelation, keep: (grant: Grant) => boolean) {
  const words = relationText(project, relation)
  return [...new Set(settled(relation).filter(keep).map(grant => words.role(grant.role) + " " + words.phrase(grant) + "."))]
}

const blockedLines = (project: Blueprint, relation: AccessRelation | undefined, keep: (action: string) => boolean) => {
  const words = relation && relationText(project, relation)
  return relation?.actions.flatMap(action => keep(action.id) ? words!.blocked(action.id) || [] : []) ?? []
}

export function securityPolicies(f: Form, ctx: Scope) {
  const catalog = guard(f, ctx)
  if (!catalog) return
  const { project, editor } = ctx
  const security = readSecurity(project)
  const policies = security.policies.filter(item => item.namespace === catalog.namespace)
  const roles = project.duties
  const relation = relationOf(f, ctx)
  const policyId = (id: string) => catalog.namespace + (catalog.generated ? ".policy_" : ".") + id
  const inNamespace = (grant: Grant) => grant.target.slice(0, Math.max(0, grant.target.lastIndexOf("."))) === catalog.namespace
  const item = f.list("Roles and policies", "Roles are company duties. Policies grant them reads, actions and reveals on " + catalog.label + ".", "Policies and roles", [
    entry("@", "Who can do what", "Matrix of every role on " + catalog.label),
    ...policies.map(policy => {
      const compiled = relation?.policies.find(entry => entry.id === policyId(policy.id))
      const readers = new Set(relation?.grants.filter(grant => grant.capability === "read" && grant.policy === policyId(policy.id)).map(grant => grant.role))
      return entry("policy:" + policy.id, policy.spec.label, quantity(policy.spec.grants.length, "action grant") + " · " + (compiled?.admits.length
        ? quantity(compiled.members.length, "member") : quantity(relation ? readers.size : policy.spec.readers.length, "reader")), "Policy")
    }),
    ...roles.map(duty => entry("role:" + duty.id, dutyName(project, duty.id), duty.id, "Role")),
    ...(editor.assign ? [entry("+policy", "+ Add policy"), entry("+role", "+ Add role")] : []),
  ], "@")
  if (relation) f.panel.matrices.push(securityMatrix(project, relation, catalog, item.startsWith("role:") ? item : ""))
  if (item === "@") {
    f.heading("Who can do what", "Plain-language summary of every authored rule on " + catalog.label + ".")
    const lines = relation ? [...blockedLines(project, relation, action => action.startsWith(catalog.namespace + ".")), ...grantLines(project, relation, inNamespace)] : []
    f.note(...(lines.length ? lines : ["No role can read or act on " + catalog.label + " yet. Add a policy to grant access."]))
    const domain = catalog.generated ? undefined : (project.domains ?? []).find(entry => entry.namespace === catalog.namespace)
    const access = domain?.access.startsWith(catalog.namespace + ".") ? domain.access.slice(catalog.namespace.length + 1) : ""
    if (access && !policies.some(policy => policy.id === access)) {
      const members = domain!.readerRoles ?? []
      f.note("Actions on " + catalog.label + " run under the policy " + domain!.access + (members.length
        ? ". Its members come from the model: " + members.map(id => dutyName(project, id)).join(", ") + ". Add it here to grant single actions, reveals or conditions."
        : ", which is not declared yet. Publishing is refused until it exists."))
      if (editor.assign) f.action("add-access-policy", "Add policy " + access, () => {
        change(ctx, catalog.namespace, declarations => {
          declarations.push({ kind: "policy", id: access, spec: spec<PolicySpec>({ label: names(access), readers: [], grants: [], reveal: [], declassify: [] }) })
        })
        return { item: "policy:" + access, message: "Policy added. Grant actions and reveals, then review the release." }
      })
    }
    return
  }
  if (item === "+role") {
    f.heading("New role", "A role is a company duty. Assign it to people in People, then grant it actions in a policy.")
    f.field("label", "Role name")
    f.field("key", "Stable key", "", [], "Optional. Lowercase letters, digits and underscores.")
    f.action("create-role", "Add role", values => {
      const id = key(values, "label")
      if (project.duties.some(duty => duty.id === id)) throw Error("Choose a unique role key.")
      change(ctx, catalog.namespace, () => { project.duties.push({ id, label: named(values) }) })
      return { item: "role:" + id, message: "Role added. Grant it actions in a policy and assign it to people." }
    })
    return
  }
  if (item.startsWith("role:")) {
    const id = item.slice(5)
    const duty = project.duties.find(entry => entry.id === id)
    if (!duty) return
    const mine = relation ? grantLines(project, relation, grant => grant.role === id && inNamespace(grant)) : []
    f.heading(duty.label, "Role · " + id)
    f.note(...(mine.length ? mine : ["This role has no access to " + catalog.label + "."]))
    if (!editor.assign) return f.note("Access management permission required.")
    f.field("label", "Role name", duty.label)
    f.action("save-role", "Save role", values => {
      change(ctx, catalog.namespace, () => { duty.label = named(values) })
      return { message: "Role renamed." }
    })
    const assigned = project.assignments.some(grant => grant.duty === id) || (project.groups ?? []).some(group => group.duties.includes(id))
    const bound = project.objects.some(object => Object.values(object.bindings).includes(id))
    if (assigned || bound) f.note("Remove this role’s assignments and object bindings before deleting it.")
    else f.action("delete-role", "Delete role", () => {
      change(ctx, catalog.namespace, () => {
        for (const domain of project.domains ?? []) for (const declaration of domain.declarations) if (declaration.kind === "policy") {
          const value = declaration.spec as unknown as PolicySpec
          declaration.spec = spec({ ...value, readers: value.readers.filter(role => role !== id), grants: value.grants.filter(grant => grant.role !== id),
            reveal: value.reveal.filter(grant => grant.role !== id), declassify: value.declassify.filter(grant => grant.role !== id) })
        }
        for (const domain of project.domains ?? []) domain.declarations = domain.declarations.filter(declaration => {
          if (declaration.kind !== "policy") return true
          const value = declaration.spec as unknown as PolicySpec
          return value.readers.length + value.grants.length + value.reveal.length + value.declassify.length > 0
        })
        for (const domain of project.domains ?? []) if (domain.readerRoles?.includes(id)) domain.readerRoles = domain.readerRoles.filter(role => role !== id)
        project.duties = project.duties.filter(entry => entry.id !== id)
      })
      return { item: "@", message: "Role deleted and removed from every policy." }
    }, "danger")
    return
  }
  if (item === "+policy") {
    f.heading("New policy", "Name the policy, then choose who can read, act and see marked fields.")
    f.field("label", "Policy name")
    f.field("key", "Stable key", "", [], "Optional. Lowercase letters, digits and underscores.")
    f.select("reader", "First reader", [choice("", "None"), ...roles.map(duty => choice(duty.id, dutyName(project, duty.id)))], "",
      catalog.generated ? "Readers read every record." : "In " + catalog.access + " a reader is a member who also runs every action. In any other policy a reader only reads.")
    f.action("create-policy", "Add policy", values => {
      const id = key(values, "label")
      const policy: PolicySpec = { label: named(values), readers: fieldValue(values, "reader") ? [fieldValue(values, "reader")] : [], grants: [], reveal: [], declassify: [] }
      change(ctx, catalog.namespace, declarations => {
        if (declarations.some(entry => entry.kind === "policy" && entry.id === id)) throw Error("Choose a unique policy key.")
        declarations.push({ kind: "policy", id, spec: spec(policy) })
      })
      return { item: "policy:" + id, message: "Policy added. Grant actions and reveals, then review the release." }
    })
    return
  }
  const policy = policies.find(entry => "policy:" + entry.id === item)
  if (!policy) return
  const current = policy.spec
  const declared = security.markings.filter(entry => entry.namespace === catalog.namespace)
  const markings = [...declared.map(entry => ({ id: entry.id, label: entry.spec.label })),
    ...nativeMarkings(project, catalog.namespace).filter(entry => !declared.some(item => item.id === entry.id))]
  const admits = catalog.generated || policy.id === accessPolicyId(catalog)
  const membership = !catalog.generated && admits
  const domain = (project.domains ?? []).find(entry => entry.namespace === catalog.namespace)
  const inherited = membership ? domain?.readerRoles ?? [] : []
  const carried = (grant: Grant) => grant.policy === policyId(policy.id) || catalog.generated && grant.capability === "run" && grant.policy === catalog.access &&
    current.grants.some(entry => entry.role === grant.role && entry.action === grant.target)
  f.heading(current.label, "Policy · " + policyId(policy.id))
  f.note(...(relation ? grantLines(project, relation, carried) : []),
    ...(membership ? ["Members of " + catalog.access + " read every record and run every action of " + catalog.label + ". Grant one action to a role that should not run the rest."]
      : catalog.generated ? [] : ["Actions of " + catalog.label + " are admitted through " + catalog.access + ". Readers here only read; grant actions in that policy."]))
  if (!editor.assign) return f.note("Access management permission required.")
  f.field("label", "Policy name", current.label)
  for (const duty of roles) {
    if (membership) f.field("read:" + duty.id, "Member · " + dutyName(project, duty.id), current.readers.includes(duty.id) || inherited.includes(duty.id) ? "yes" : "no", yesNo,
      "Reads every record and runs every action of " + catalog.label + (inherited.includes(duty.id) ? ". Set on the domain as a reader role." : "."))
    else f.field("read:" + duty.id, "Read · " + dutyName(project, duty.id), current.readers.includes(duty.id) ? "yes" : "no", yesNo, "Read every record of " + catalog.label + ". Runs no action.")
    if (admits) for (const action of catalog.actions)
      f.field("act:" + duty.id + ":" + action.id, action.label + " · " + dutyName(project, duty.id),
        current.grants.some(grant => grant.role === duty.id && grant.action === action.id && !grant.when?.length) ? "yes" : "no", yesNo, action.id)
    for (const marking of markings) {
      f.field("reveal:" + duty.id + ":" + marking.id, "See " + marking.label + " · " + dutyName(project, duty.id),
        current.reveal.some(grant => grant.role === duty.id && grant.marking === marking.id) ? "yes" : "no", yesNo, "Reveal the masked value on request")
      f.field("share:" + duty.id + ":" + marking.id, "Share " + marking.label + " · " + dutyName(project, duty.id),
        current.declassify.some(grant => grant.role === duty.id && grant.marking === marking.id) ? "yes" : "no", yesNo, "Declassify it into outcomes others can read")
    }
  }
  const conditional = current.grants.filter(grant => grant.when?.length)
  for (const grant of conditional) {
    const action = catalog.actions.find(entry => entry.id === grant.action)
    f.note(dutyName(project, grant.role) + " can " + (action?.label ?? grant.action).toLowerCase() + " only when " + conditionSummary(grant.when ?? [], catalog, action?.object ?? "") + ".")
  }
  const members = new Set(relation?.policies.find(entry => entry.id === catalog.access)?.members ?? [])
  const candidates = roles.filter(duty => !members.has(duty.id)).map(duty => choice(duty.id, dutyName(project, duty.id)))
  const fields = catalog.objects.flatMap(object => object.fields.filter(field => field.kind === "text" || field.kind === "enum").map(field => choice(field.name, object.label + " · " + field.label)))
  const conditions = admits && candidates.length && catalog.actions.length && fields.length
  if (conditions) {
    f.select("when_role", "Conditional grant · role", candidates, undefined, membership ? "Members already run every action, so they are not listed." : "")
    f.select("when_action", "Conditional grant · action", catalog.actions.map(action => choice(action.id, action.label)))
    f.select("when_field", "Only when field", [...new Map(fields.map(field => [field.id, field])).values()])
    f.field("when_value", "Equals", "", [], "The grant applies only to records whose field has exactly this value.")
  }
  f.action("save", "Save policy", values => {
    const chosen = roles.filter(duty => fieldValue(values, "read:" + duty.id) === "yes").map(duty => duty.id)
    const next: PolicySpec = {
      label: named(values),
      readers: chosen.filter(role => !inherited.includes(role)),
      grants: [...(admits ? roles.flatMap(duty => catalog.actions.filter(action => fieldValue(values, "act:" + duty.id + ":" + action.id) === "yes")
        .map(action => ({ role: duty.id, action: action.id }))) : []), ...conditional],
      reveal: roles.flatMap(duty => markings.filter(marking => fieldValue(values, "reveal:" + duty.id + ":" + marking.id) === "yes").map(marking => ({ role: duty.id, marking: marking.id }))),
      declassify: roles.flatMap(duty => markings.filter(marking => fieldValue(values, "share:" + duty.id + ":" + marking.id) === "yes").map(marking => ({ role: duty.id, marking: marking.id }))),
    }
    change(ctx, catalog.namespace, declarations => {
      const target = declarations.find(entry => entry.kind === "policy" && entry.id === policy.id)!
      target.spec = spec(next)
      if (membership && domain?.readerRoles) domain.readerRoles = domain.readerRoles.filter(role => chosen.includes(role))
    })
    return { message: "Policy saved to your draft. Review the release to see who gains or loses access." }
  })
  if (conditions) f.action("add-condition", "Add conditional grant", values => {
    const value = fieldValue(values, "when_value").trim()
    if (!value || value.length > 120) throw Error("Enter the value the field must equal.")
    change(ctx, catalog.namespace, declarations => {
      const target = declarations.find(entry => entry.kind === "policy" && entry.id === policy.id)!
      const old = target.spec as unknown as PolicySpec
      target.spec = spec({ ...old, grants: [...old.grants, { role: fieldValue(values, "when_role"), action: fieldValue(values, "when_action"),
        when: [{ field: fieldValue(values, "when_field"), equals: value }] }] })
    })
    return { message: "Conditional grant added." }
  }, "quiet")
  conditional.forEach((grant, index) => f.action("remove-condition-" + index, "Remove condition " + (index + 1), () => {
    change(ctx, catalog.namespace, declarations => {
      const target = declarations.find(entry => entry.kind === "policy" && entry.id === policy.id)!
      const old = target.spec as unknown as PolicySpec
      target.spec = spec({ ...old, grants: old.grants.filter(entry => entry !== old.grants.find(candidate => JSON.stringify(candidate) === JSON.stringify(grant))) })
    })
    return { message: "Conditional grant removed." }
  }, "quiet"))
  f.action("delete", "Delete policy", () => {
    change(ctx, catalog.namespace, declarations => {
      declarations.splice(declarations.findIndex(entry => entry.kind === "policy" && entry.id === policy.id), 1)
    })
    return { item: "@", message: "Policy deleted." }
  }, "danger")
}

const enforcedRules = { makerChecker: "Maker-checker", independentActor: "Independent actor" } as const
const ruleLabels = { ...enforcedRules, ...claimLabels }

export function separationId(rule: SeparationSpec["rule"], action: string, binding = "") {
  const readable = [rule.replace(/[A-Z]/g, letter => "_" + letter.toLowerCase()), action.split(".").at(-1)!, ...(binding ? [binding] : [])].join("_").slice(0, 39)
  return readable + "_" + createHash("sha256").update(JSON.stringify([rule, action, binding])).digest("hex").slice(0, 8)
}

export function securitySeparation(f: Form, ctx: Scope) {
  const catalog = guard(f, ctx)
  if (!catalog) return
  const { project, editor } = ctx
  const rules = readSecurity(project).separations.filter(rule => rule.namespace === catalog.namespace)
  const item = f.list("Separation of duties", "Who may act after whom on " + catalog.label + ". Maker-checker and independent actor rules apply to everyone who may run the action.", "Rules", [
    ...rules.map(rule => entry("rule:" + rule.id, ruleLabels[rule.spec.rule] + " · " + (catalog.actions.find(action => action.id === rule.action)?.label ?? rule.action), separationSummary(rule, catalog))),
    ...(editor.assign ? [entry("+", "+ Add rule"), ...catalog.actions.filter(action => f.panel.item === "new:" + action.id).map(action => entry("new:" + action.id, "+ Rule on " + action.label))] : []),
  ], editor.assign ? "+" : "")
  if (item === "+") {
    f.heading("New separation rule", "Choose the action first. Every rule applies to everyone who may run that action.")
    if (!catalog.actions.length) return f.note("Add an action to " + catalog.label + " before you separate duties.")
    f.select("action", "Action", catalog.actions.map(action => choice(action.id, action.label)))
    if (!editor.assign) return f.note("Access management permission required.")
    f.action("choose", "Continue", values => {
      const action = catalog.actions.find(entry => entry.id === fieldValue(values, "action"))
      if (!action) throw Error("Choose an action of " + catalog.label + ".")
      return { item: "new:" + action.id, readOnly: true, message: "" }
    })
    return
  }
  if (item.startsWith("new:")) {
    const action = catalog.actions.find(entry => entry.id === item.slice(4))
    if (!action) return
    const bound = action.bindings.filter(binding => binding.mode !== "produce")
    const objects = [...new Set(action.bindings.map(binding => binding.object))]
    const fields = [...new Map(objects.flatMap(name => catalog.objects.find(object => object.name === name)?.fields ?? [])
      .filter(field => field.kind === "text").map(field => [field.name, choice(field.name, field.label + (field.actor ? " · actor" : ""))])).values()]
    f.heading("New rule · " + action.label, "It applies to everyone who may run " + action.label + ".")
    if (!fields.length) return f.note("Add a text field that records a person to " + action.label + "’s object before you separate duties.")
    f.select("rule", "Rule", Object.entries(enforcedRules).map(([id, label]) => choice(id, label)))
    if (bound.length > 1) f.select("binding", "Object the people are recorded on", [choice("", "Main object · " + bound[0]!.name), ...bound.map(binding =>
      choice(binding.name, binding.name + " · " + (catalog.objects.find(object => object.name === binding.object)?.label ?? binding.object)))], "",
      "Independent actor only. " + action.label + " works on more than one object; pick the one whose record holds the person fields.")
    f.select("field", "Person field", fields, fields.some(field => field.id === "created_by") ? "created_by" : fields[0]!.id, "Maker-checker and independent actor compare the acting person with this field.")
    if (fields.length > 1) f.select("second", "Second person field", [choice("", "None"), ...fields], "", "Independent actor only.")
    for (let position = 3; position <= Math.min(8, fields.length); position++)
      f.select("actor" + position, "Person field " + position, [choice("", "None"), ...fields], "", "Independent actor only. Leave None to stop the list.")
    if (!editor.assign) return f.note("Access management permission required.")
    f.action("save", "Add rule", values => {
      const rule = fieldValue(values, "rule")
      if (rule !== "makerChecker" && rule !== "independentActor") throw Error("Choose a separation rule.")
      const slots = [fieldValue(values, "field"), ...["second", "actor3", "actor4", "actor5", "actor6", "actor7", "actor8"].slice(0, fields.length - 1).map(key => fieldValue(values, key))]
      const stop = slots.indexOf("")
      const actors = stop < 0 ? slots : slots.slice(0, stop)
      if (slots.slice(actors.length).some(Boolean)) throw Error("Fill the person fields in order without gaps.")
      if (new Set(actors).size !== actors.length) throw Error("Choose each person field once.")
      const binding = bound.length > 1 ? fieldValue(values, "binding") : ""
      const value: SeparationSpec = rule === "makerChecker" ? { rule, requesterField: fieldValue(values, "field") }
        : { rule, ...(binding ? { binding } : {}), actorFields: actors }
      const id = separationId(rule, action.id, rule === "independentActor" ? binding : "")
      change(ctx, catalog.namespace, declarations => {
        const same = (entry: DraftDeclaration) => {
          const old = entry.spec as unknown as SeparationSpec
          return entry.owner === action.id && old.rule === rule && (old.rule === "independentActor" ? old.binding ?? "" : "") === (rule === "independentActor" ? binding : "")
        }
        const existing = declarations.filter(entry => entry.kind === "separation")
        if (existing.some(same)) throw Error("This action already has that rule.")
        if (existing.some(entry => entry.id === id)) throw Error("Another separation rule already uses the key " + id + ". Delete or rename it before adding this rule.")
        declarations.push({ kind: "separation", id, owner: action.id, spec: spec(value) })
      })
      return { item: "rule:" + id, message: "Rule added. It applies to everyone who may run this action." }
    })
    return
  }
  const rule = rules.find(entry => "rule:" + entry.id === item)
  if (!rule) return
  f.heading(ruleLabels[rule.spec.rule], separationSummary(rule, catalog))
  f.note(...blockedLines(project, relationOf(f, ctx), action => action === rule.action))
  if (!editor.assign) return f.note("Access management permission required.")
  f.action("delete", "Delete rule", () => {
    change(ctx, catalog.namespace, declarations => {
      declarations.splice(declarations.findIndex(entry => entry.kind === "separation" && entry.id === rule.id), 1)
    })
    return { item: "+", message: "Separation rule deleted." }
  }, "danger")
}

export function securityMarkings(f: Form, ctx: Scope) {
  const catalog = guard(f, ctx)
  if (!catalog) return
  const { project, editor } = ctx
  const security = readSecurity(project)
  const markings = security.markings.filter(entry => entry.namespace === catalog.namespace)
  const item = f.list("Markings", "Mark sensitive fields. Roles without a reveal grant see them masked.", "Markings", [
    ...markings.map(marking => entry("marking:" + marking.id, marking.spec.label, marking.spec.fields.map(field => field.field).join(", "), maskSummary(marking.spec.mask))),
    ...(editor.assign ? [entry("+", "+ Add marking")] : []),
  ], editor.assign ? "+" : "")
  const marking = markings.find(entry => "marking:" + entry.id === item)
  const fields = catalog.objects.flatMap(object => object.fields.filter(field => !field.actor && !["reference", "stage"].includes(field.name)).map(field => ({ object: object.name, ...field })))
  f.heading(marking ? marking.spec.label : "New marking", marking ? marking.marking : "Choose the fields this marking protects.")
  if (marking) {
    const relation = relationOf(f, ctx)
    const holders = (capability: "reveal" | "declassify") => !relation ? "unknown until the draft compiles" : [...new Set(relation.grants
      .filter(grant => grant.capability === capability && grant.target === marking.marking).map(grant => dutyName(project, grant.role)))].join(", ") || "no one"
    f.note(maskSummary(marking.spec.mask) + " for every role without a reveal grant.",
      "Can see it unmasked on request · " + holders("reveal"),
      "Can share it · " + holders("declassify"),
      ...(marking.spec.confidentialOutcomes.length ? ["Outcomes of " + marking.spec.confidentialOutcomes.map(id => catalog.actions.find(action => action.id === id)?.label ?? id).join(", ") + " stay confidential."] : []),
      ...blockedLines(project, relation, action => relation!.grants.some(grant => grant.target === action && sealedBy(grant.conditions)?.marking === marking.marking)))
  }
  f.note(markingGap)
  if (!editor.assign) return f.note("Access management permission required.")
  f.field("label", "Marking name", marking?.spec.label ?? "")
  if (!marking) f.field("key", "Stable key", "", [], "Optional. Lowercase letters, digits and underscores.")
  f.select("severity", "Severity", [choice("high", "High")], "high")
  f.select("mask", "Mask", [choice("redacted", "Full mask")], "redacted")
  for (const field of fields) f.field("field:" + field.object + ":" + field.name, "Mark " + (catalog.objects.length > 1 ? (catalog.objects.find(object => object.name === field.object)?.label ?? field.object) + " · " : "") + field.label,
    marking?.spec.fields.some(entry => entry.object === field.object && entry.field === field.name) ? "yes" : "no", yesNo)
  for (const action of catalog.actions) f.field("outcome:" + action.id, "Confidential outcome · " + action.label,
    marking?.spec.confidentialOutcomes.includes(action.id) ? "yes" : "no", yesNo, "Refusals and results of this action carry the marking.")
  f.action("save", marking ? "Save marking" : "Add marking", values => {
    const id = marking?.id ?? key(values, "label")
    const next: MarkingSpec = {
      label: named(values), severity: "high", mask: { kind: "redacted" },
      fields: fields.filter(field => fieldValue(values, "field:" + field.object + ":" + field.name) === "yes").map(field => ({ object: field.object, field: field.name })),
      confidentialOutcomes: catalog.actions.filter(action => fieldValue(values, "outcome:" + action.id) === "yes").map(action => action.id),
    }
    if (fieldValue(values, "severity") !== "high" || fieldValue(values, "mask") !== "redacted") throw Error(markingGap)
    change(ctx, catalog.namespace, declarations => {
      const existing = declarations.find(entry => entry.kind === "marking" && entry.id === id)
      if (existing && !marking) throw Error("Choose a unique marking key.")
      if (existing) existing.spec = spec(next)
      else declarations.push({ kind: "marking", id, spec: spec(next) })
    })
    return { item: "marking:" + id, message: "Marking saved. Grant reveals in Roles and policies." }
  })
  if (marking) f.action("delete", "Delete marking", () => {
    change(ctx, catalog.namespace, declarations => {
      const used = declarations.some(entry => entry.kind === "policy" && [...(entry.spec as unknown as PolicySpec).reveal, ...(entry.spec as unknown as PolicySpec).declassify].some(grant => grant.marking === marking.id))
      if (used) throw Error("Remove this marking’s reveal and share grants first.")
      declarations.splice(declarations.findIndex(entry => entry.kind === "marking" && entry.id === marking.id), 1)
    })
    return { item: "+", message: "Marking deleted. The fields are no longer masked after publishing." }
  }, "danger")
}

export function securityDisclosure(f: Form, ctx: Scope) {
  const catalog = guard(f, ctx)
  if (!catalog) return
  const { project, app } = ctx
  if (!catalog.generated || app?.kind !== "records") {
    f.heading("Preview after the model has actions", "The disclosure preview creates a sample record, so it runs on record apps today.")
    return
  }
  f.list("Disclosure preview", "Run the draft in an isolated cell and read a sample record as one role. Every result comes from the engine.", "Preview", [entry("@", "Read as a role")], "@")
  f.heading("Read as a role", "Studio creates the sample record, reads it as the role and asks to reveal each marked field.")
  f.select("role", "Role", project.duties.map(duty => choice(duty.id, dutyName(project, duty.id))))
  for (const field of app.model.fields) f.field("value:" + field.key, field.label, field.kind === "int" ? "1" : field.kind === "bool" ? "false" : field.kind === "date" ? "2026-01-15" : "Sample " + field.label)
  f.action("run", "Run preview", values => {
    const sample = Object.fromEntries(app.model.fields.map(field => [field.key, fieldValue(values, "value:" + field.key)]))
    const preview = disclosurePreview(project, catalog.namespace, fieldValue(values, "role"), sample)
    return { readOnly: true, lines: preview.lines, message: preview.readable ? "Engine result for " + dutyName(project, fieldValue(values, "role")) + "." : "The engine refused the read." }
  })
}
