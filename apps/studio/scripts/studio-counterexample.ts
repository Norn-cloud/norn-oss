import type { AppDesign, AppRule, ScenarioAction } from "../exact/blueprint.ts"
import { modelNamespace } from "../exact/blueprint.ts"
import { pathTo, sampleValues } from "./studio-examples.ts"
import { runScenario } from "./studio-scenario.ts"

const people = ["author","colleague","reviewer"]
const describe = (app: AppDesign, values: Record<string,string>) => {
  const shown = app.model.fields.slice(0,6).map(f => f.label + " = " + (values[f.key] || "empty").slice(0,48))
  if (app.model.fields.length > shown.length) shown.push("+ " + (app.model.fields.length-shown.length) + " more fields")
  return shown.join(" · ")
}

export function checkExamples(app: AppDesign, rule: AppRule) {
  const simulated = people.map(id => ({id,roles:app.model.roles.map(role => role.key)}))
  const separate = !!rule.kind && rule.kind !== "condition"
  const action = rule.on === "all" ? "create" : rule.on
  const target = app.model.steps.find(step => step.key === action)
  const path = target ? pathTo(app,target) : []
  const refusal = modelNamespace(app.id) + "." + rule.key
  if (separate && target?.independent)
    throw Error(target.label + " already has built-in independent review. It rejects the same person before this rule can run.")
  const example = (refuse: boolean, selectedWhen: "match" | "miss" = "match", sameActor = false) => {
    const input = sampleValues(app,["create",action,...path.map(item => item.key)],rule,refuse && !separate,{selectedWhen})
    const values = {reference:"rule-example",...input}
    const prefix: ScenarioAction[] = []
    const author = "author"
    let last = author
    if (action !== "create") {
      prefix.push({action:"create",user:author,expect:"ok",values})
      for (const step of path.slice(0,-1)) {
        const user = last === "colleague" ? "reviewer" : "colleague"
        prefix.push({action:step.key,user,expect:"ok",values:{previous:String(prefix.length)}})
        last = user
      }
    }
    const blocked = rule.kind === "different_updater" ? last : author
    const independent = people.find(id => id !== last && id !== author)!
    const user = action === "create" ? author : sameActor ? blocked : separate && refuse ? blocked : independent
    const revision = {previous:String(prefix.length)}
    const attempt: ScenarioAction = {action,user,expect:refuse ? refusal : "ok",
      values:action === "create" ? values : action === "edit" ? {...revision,...input} : revision}
    try {
      runScenario(app,[...prefix,attempt],simulated)
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error)
      throw Error("The generated " + (refuse ? "refusal" : "success") + " case did not match. Check earlier rules and steps in Scenarios. " + detail.slice(0,320))
    }
    return describe(app,input)
  }
  const rejected = example(true)
  const allowed = example(false)
  if (separate) {
    const lines = [
      (rule.kind === "different_updater" ? "Last editor" : "Creator") + " was refused by " + refusal + ".",
      "A different person completed " + (target?.label ?? "Edit") + " with the same sample values.",
      rejected,
    ]
    if (rule.when?.length) {
      const inactive = example(false,"miss",true)
      lines.push("The same person succeeded when this rule’s prerequisites did not apply.",inactive)
    }
    return lines
  }
  const lines = ["Refused by " + refusal + " · " + rejected,"Allowed · " + allowed]
  if (rule.when?.length) {
    const inactive = example(false,"miss")
    lines.push("Allowed when this rule’s prerequisites did not apply · " + inactive)
  }
  return lines
}
