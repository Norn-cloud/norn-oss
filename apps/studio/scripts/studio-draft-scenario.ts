import * as Schema from "effect/Schema"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { decodeStrict, type DraftDomain, type DraftDeclaration, type DraftType } from "../exact/studio-schema.ts"
import type { Compilation } from "./studio-compile.ts"
import { nativeCli } from "./native-cli.ts"
import { choice, entry, fieldValue, type Form, type Values } from "./studio-form.ts"
import { declarationItem, objectScope, saveDeclaration } from "./studio-declarations.ts"
import { actionSpec, lookup } from "./studio-actions.ts"

const text = Schema.NonEmptyString
const actor = Schema.Struct({ userId: text, roles: Schema.Array(text) })
const failure = Schema.Struct({ refusalCode: text })
const scope = { org: Schema.optional(text), env: Schema.optional(text) }
const object = { type: text, id: text, actor, ...scope }
const step = Schema.Union([
  Schema.Struct({
    op: Schema.Literal("advance_clock"),
    ms: Schema.Number.check(Schema.isInt(), Schema.isGreaterThan(0)),
  }),
  Schema.Struct({
    op: Schema.Literal("action"),
    ...scope,
    actor,
    actionId: text,
    idempotencyKey: text,
    input: Schema.Struct({ ids: Schema.Record(text, text), input: Schema.JsonObject }),
    expect: Schema.Union([
      failure,
      Schema.Struct({ assertReceipt: Schema.Literal(true), replayed: Schema.optional(Schema.Boolean) }),
    ]),
  }),
  Schema.Struct({
    op: Schema.Literal("get_object"),
    ...object,
    expect: Schema.Union([
      failure,
      Schema.Struct({ ok: Schema.optional(Schema.Literal(true)), fields: Schema.JsonObject }),
    ]),
  }),
  Schema.Struct({
    op: Schema.Literal("reveal"),
    ...object,
    property: text,
    purpose: text,
    idempotencyKey: text,
    expect: Schema.optional(Schema.Union([failure, Schema.Struct({ ok: Schema.Literal(true) })])),
    expectValue: Schema.optional(Schema.Json),
    expectStatus: Schema.optional(
      Schema.Number.check(Schema.isInt(), Schema.isBetween({ minimum: 100, maximum: 599 })),
    ),
    expectMarkings: Schema.optional(Schema.Array(text)),
  }),
])
const spec = Schema.Struct({ label: Schema.optional(text), ...scope, steps: Schema.Array(step) })
export function scenarioFile(decl: DraftDeclaration) {
  const { label, ...data } = decodeStrict(spec, decl.spec)
  return { name: label ?? decl.id, ...data }
}
export const scenarioSteps = (decl: DraftDeclaration) => scenarioFile(decl).steps
export function scopedScenario<T extends { org?: string | undefined; env?: string | undefined; steps: readonly object[] }>(
  scenario: T,
  org: string,
  env: string,
) {
  return {
    ...scenario,
    org,
    env,
    steps: scenario.steps.map((step) => {
      const location = step as { org?: string; env?: string }
      return {
        ...step,
        ...(location.org && location.org === scenario.org ? { org } : {}),
        ...(location.env && location.env === scenario.env ? { env } : {}),
      }
    }),
  }
}
type Observed = { step: number; op: string; passed: boolean; error?: string }
function runScenario<T>(
  { artifacts }: Compilation,
  scenario: { org?: string | undefined; env?: string | undefined; steps: readonly object[] },
  use: (run: { steps: Observed[]; ok: boolean; clean: (text: string) => string }) => T,
) {
  const dir = mkdtempSync(join(tmpdir(), "studio-scenario-"))
  try {
    const { orgId: org, environmentId: env } = decodeStrict(
      Schema.Struct({ orgId: text, environmentId: text }),
      JSON.parse(artifacts)[0]?.scope,
    )
    const file = join(dir, "admitted.json")
    writeFileSync(file, artifacts, { mode: 0o600 })
    const path = join(dir, "trial.scenario.json")
    writeFileSync(path, JSON.stringify(scopedScenario(scenario, org, env)), { mode: 0o600 })
    const result = Bun.spawnSync(
      [
        nativeCli(),
        "test",
        "--artifacts",
        file,
        "--foundation",
        "--json",
        path,
        "--org",
        org,
        "--env",
        env,
        "--no-cache",
      ],
      { cwd: dir, timeout: 30000 },
    )
    const out = result.stdout.toString()
    const failure = () =>
      Error((result.stderr.toString() || out || "Scenario stopped.").replaceAll(dir, "draft").slice(0, 1600))
    let report
    try {
      report = JSON.parse(out)
    } catch {
      throw failure()
    }
    const observed = report.scenarios?.[0]
    if (!Array.isArray(observed?.steps)) throw failure()
    return use({
      steps: observed.steps,
      ok: result.exitCode === 0 && !!report.ok && !!observed.passed,
      clean: (text) => text.replaceAll(dir, "draft").slice(0, 1000),
    })
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}
export function observeScenario(compilation: Compilation, steps: readonly object[]) {
  return runScenario(compilation, { name: "Try", clockMs: Date.now(), steps } as { steps: readonly object[] }, (run) => {
    const at = run.steps.findIndex((step) => !step.passed)
    if (at < 0) {
      if (!run.ok || run.steps.length !== steps.length) throw Error("The runtime did not confirm every step.")
      return { step: steps.length, refusal: "", message: "" }
    }
    const message = run.clean(run.steps[at]!.error ?? "The runtime stopped without an answer.")
    return { step: at, refusal: /^expected ok, got refused \(\d+\) ([\w.]+):/.exec(message)?.[1] ?? "", message }
  })
}
export function runDraftScenario(compilation: Compilation, decl: DraftDeclaration) {
  const steps = scenarioSteps(decl)
  if (!steps.length) throw Error("Add a step before running this scenario.")
  return runScenario(compilation, scenarioFile(decl), (run) => {
    for (const [i, step] of steps.entries()) {
      const row = run.steps[i]
      const title = step.op === "action" ? step.actionId : step.op
      if (row?.step !== i || row.op !== step.op) throw Error("Missing result for step " + (i + 1) + " · " + title)
      if (row.passed !== true) {
        const detail = typeof row.error === "string" ? run.clean(row.error) : "Outcome did not match."
        throw Error("Step " + (i + 1) + " · " + title + " · " + detail)
      }
    }
    if (!run.ok || run.steps.length !== steps.length)
      throw Error("The runtime did not confirm every step.")
    return steps.map((s, i) =>
      [
        i + 1,
        s.op === "action" ? s.actionId : s.op,
        "expect" in s && s.expect && "refusalCode" in s.expect ? s.expect.refusalCode : "Passed",
      ].join(" · "),
    )
  })
}
export function sample(type: DraftType, value: string): Schema.Json {
  if (type.kind === "named" || type.kind === "option")
    return type.kind === "option" && value === "" ? null : sample(type.inner, value)
  if (type.kind === "int" || type.kind === "bool" || type.kind === "record" || type.kind === "list")
    return decodeStrict(Schema.Json, JSON.parse(value))
  return value
}
const show = (value: unknown) => (typeof value === "string" ? value : (JSON.stringify(value) ?? ""))
export function scenarioForm(f: Form, compile: () => Compilation, d: DraftDomain, current?: DraftDeclaration) {
  if (!current || f.panel.item.split("/")[3] === "settings") {
    f.heading(current ? "Scenario settings" : "New scenario", d.namespace)
    const previous = current && scenarioFile(current)
    f.field("label", "Display name", previous?.name)
    f.field("org", "Sample organization", previous?.org, [], "Leave blank to use this workspace.")
    f.field("env", "Sample environment", previous?.env)
    return saveDeclaration(f, d, current, (v) => ({
      kind: "scenario",
      id: current?.id ?? fieldValue(v, "id"),
      spec: decodeStrict(Schema.JsonObject, {
        steps: previous?.steps ?? [],
        ...(v.label ? { label: v.label } : {}),
        ...(v.org ? { org: v.org } : {}),
        ...(v.env ? { env: v.env } : {}),
      }),
    }))
  }
  const base = declarationItem(d, current)
  const scenario = scenarioFile(current)
  const steps = scenario.steps
  const [, , , index, kind, target] = f.panel.item.split("/")
  if (index === "export") {
    f.heading("Export scenario", scenario.name)
    f.field("exportText", "Scenario file", JSON.stringify(scenario, null, 2), [], "", true)
    return
  }
  f.panel.rows.push(
    entry(base + "/settings", "Scenario settings", scenario.name, "Scenario"),
    entry(base + "/export", "Export scenario", scenario.name, "Scenario"),
    ...steps.map((s, i) =>
      entry(
        base + "/" + i,
        i + 1 + ". " + (s.op === "action" ? s.actionId : s.op === "advance_clock" ? s.ms + " ms" : s.type),
        s.op,
      ),
    ),
    ...d.declarations.filter((x) => x.kind === "action").map((x) => entry(base + "/+/action/" + x.id, "Run " + x.id)),
    ...d.objects.flatMap((o) => [
      entry(base + "/+/get_object/" + o.name, "Read " + o.name),
      entry(base + "/+/reveal/" + o.name, "Reveal " + o.name),
    ]),
    entry(base + "/+/advance_clock", "Advance clock"),
  )
  if (!index) {
    f.heading(scenario.name, "Test the saved draft in a separate workspace. Use invented sample data.")
    f.action("run", "Run scenario", () => ({
      readOnly: true,
      lines: runDraftScenario(compile(), current),
      message: "Every step matched.",
    }))
    f.action(
      "remove",
      "Remove scenario",
      () => {
        d.declarations.splice(d.declarations.indexOf(current), 1)
        return { item: "" }
      },
      "danger",
    )
    return
  }
  const pos = index === "+" ? steps.length : Number(index)
  const old = steps[pos]
  if (!old && index !== "+") throw Error("Choose a scenario step.")
  const op = old?.op ?? kind
  const name =
    old && old.op !== "advance_clock"
      ? (old.op === "action" ? old.actionId : old.type).slice(d.namespace.length + 1)
      : target
  f.heading(name ?? "Advance clock", current.id + " · Step " + (pos + 1))
  let prepare: (v: Values) => unknown
  if (op === "advance_clock") {
    f.field("ms", "Milliseconds", old?.op === "advance_clock" ? String(old.ms) : "1000")
    prepare = (v) => ({ op, ms: Number(v.ms) })
  } else {
    const prior = old && old.op !== "advance_clock" ? old : undefined
    f.field("user", "Sample user", prior?.actor.userId)
    f.field("roles", "Roles", prior?.actor.roles.join(", ") ?? d.readerRoles?.join(", "))
    f.field(
      "refusal",
      "Expected refusal",
      prior?.expect && "refusalCode" in prior.expect ? prior.expect.refusalCode : "",
      [],
      "Leave blank to expect success.",
    )
    f.field("org", "Organization override", prior?.org)
    f.field("env", "Environment override", prior?.env, [], "Leave blank to use the scenario scope.")
    const common = (v: Values) => ({
      op,
      ...(v.org ? { org: v.org } : {}),
      ...(v.env ? { env: v.env } : {}),
      actor: {
        userId: v.user,
        roles: v
          .roles!.split(",")
          .map((x) => x.trim())
          .filter(Boolean),
      },
    })
    const expected = (v: Values, success: object) => (v.refusal ? { refusalCode: v.refusal } : success)
    if (op === "action") {
      const action = actionSpec(lookup(d, "action", name!))
      const previous = prior?.op === "action" ? prior : undefined
      f.field("key", "Request key", previous?.idempotencyKey ?? current.id + "-" + (pos + 1))
      f.select(
        "replay",
        "Receipt",
        [choice("new", "New"), choice("replay", "Replay"), choice("either", "Any receipt")],
        previous && "assertReceipt" in previous.expect
          ? previous.expect.replayed === undefined
            ? "either"
            : previous.expect.replayed
              ? "replay"
              : "new"
          : "new",
      )
      for (const b of action.bindings) f.field("id_" + b.name, b.name + " · ID", previous?.input.ids[b.name])
      for (const p of action.inputs) {
        let type = p.type
        while (type.kind === "named" || type.kind === "option") type = type.inner
        f.field(
          "in_" + p.name,
          p.name,
          show(previous?.input.input[p.name]),
          [],
          p.type.kind,
          ["text", "record", "list"].includes(type.kind),
        )
      }
      prepare = (v) => ({
        ...common(v),
        actionId: d.namespace + "." + name,
        idempotencyKey: v.key,
        input: {
          ids: Object.fromEntries(action.bindings.map((b) => [b.name, v["id_" + b.name]])),
          input: Object.fromEntries(action.inputs.map((p) => [p.name, sample(p.type, v["in_" + p.name]!)])),
        },
        expect: expected(v, {
          assertReceipt: true,
          ...(v.replay === "either" ? {} : { replayed: v.replay === "replay" }),
        }),
      })
    } else {
      const o = d.objects.find((x) => x.name === name)
      if (!o) throw Error("Unknown object " + name)
      f.field("record", "Record ID", prior && "id" in prior ? prior.id : "")
      const read = (v: Values) => ({ ...common(v), type: d.namespace + "." + name, id: v.record })
      if (op === "get_object") {
        const fields = prior?.op === "get_object" && "fields" in prior.expect ? prior.expect.fields : {}
        const properties = o.fields.map((p) => ({ name: p.name, type: p.type }))
        const status = objectScope(d, o.name, "item", "item")["item.status"]
        if (status && !properties.some((p) => p.name === "status"))
          properties.push({ name: "status", type: status.type })
        for (const p of properties)
          f.field("expect_" + p.name, "Expected " + p.name, show(fields[p.name]), [], "Leave blank to skip.")
        prepare = (v) => ({
          ...read(v),
          expect: expected(v, {
            ...(prior?.op === "get_object" && "ok" in prior.expect && prior.expect.ok ? { ok: true } : {}),
            fields: Object.fromEntries(
              properties
                .filter((p) => v["expect_" + p.name])
                .map((p) => [p.name, sample(p.type, v["expect_" + p.name]!)]),
            ),
          }),
        })
      } else {
        const reveal = prior?.op === "reveal" ? prior : undefined
        f.select(
          "property",
          "Property",
          o.fields.map((p) => choice(p.name)),
          reveal?.property,
        )
        f.field("purpose", "Purpose", reveal?.purpose)
        f.field("key", "Request key", reveal?.idempotencyKey ?? current.id + "-" + (pos + 1))
        f.field("status", "Expected HTTP status", show(reveal?.expectStatus), [], "For example, 200 or 403.")
        f.field(
          "markings",
          "Expected markings",
          reveal?.expectMarkings?.join(", "),
          [],
          "Separate identifiers with commas.",
        )
        f.field("value", "Expected value", show(reveal?.expectValue))
        prepare = (v) => ({
          ...read(v),
          property: v.property,
          purpose: v.purpose,
          idempotencyKey: v.key,
          ...(v.refusal || !v.status ? { expect: expected(v, { ok: true }) } : {}),
          ...(v.status ? { expectStatus: Number(v.status) } : {}),
          ...(v.markings ? { expectMarkings: v.markings.split(",").map((key) => key.trim()) } : {}),
          ...(v.value ? { expectValue: sample(o.fields.find((x) => x.name === v.property)!.type, v.value) } : {}),
        })
      }
    }
  }
  const save = () => {
    current.spec = decodeStrict(Schema.JsonObject, { ...current.spec, steps })
    return { item: base }
  }
  f.action("save", "Save step", (v) => {
    steps.splice(pos, 1, decodeStrict(step, prepare(v)))
    return save()
  })
  if (old) {
    for (const [command, offset] of [
      ["up", -1],
      ["down", 1],
    ] as const)
      if (steps[pos + offset])
        f.action(
          command,
          offset < 0 ? "Move up" : "Move down",
          () => {
            steps.splice(pos, 1)
            steps.splice(pos + offset, 0, old)
            return { ...save(), item: base + "/" + (pos + offset) }
          },
          "quiet",
        )
    f.action(
      "remove",
      "Remove step",
      () => {
        steps.splice(pos, 1)
        return save()
      },
      "danger",
    )
  }
}
