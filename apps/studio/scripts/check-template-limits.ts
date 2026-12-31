import { domainPath } from "./work-sources.ts"
import { projectOf } from "./studio-ontology.ts"
import assert from "node:assert/strict"
import { join } from "node:path"
import { readFileSync } from "node:fs"
import type { AppRule } from "../exact/blueprint.ts"
import { templateRefusal } from "../exact/blueprint.ts"
import { amountActions, amountOperators, applyTemplateRules, checkTemplateRules, templateCondition } from "./studio-template-limits.ts"
import { impact, typedSource } from "./studio-compile.ts"
import { checkAccessChange, makeDesign } from "./studio-project.ts"

const dir = join(import.meta.dir,"../exact")
const amountRule = (on: string, value: string, operator: AppRule["operator"] = "le"): AppRule => ({
  on, value, operator, field:"amount", key:"limit", label:"Ask for a higher limit",
})
export async function checkTemplateLimits(examples = false) {
  let checked = 0, rebound = 0
  for (const kind of ["receivables","cash-count"] as const) {
    const app = makeDesign(kind,kind,"Finance",kind)
    const base = readFileSync(domainPath(dir,kind === "receivables" ? "receivables" : "cash-desk"),"utf8")
    const original = projectOf([structuredClone(app)])
    const draft = projectOf([app])
    assert.equal(typedSource(dir,app),base)
    for (const {id,input} of amountActions(app)) {
      const rule = amountRule(id,"1234.56")
      app.model.rules = [rule]
      assert.throws(() => checkAccessChange(original,draft,{id:"sam",publish:false,assign:false}),/permission/)
      assert.equal(templateRefusal(app,(kind === "receivables" ? "receivables" : "treasury") + ".limit_limit"),rule.label)
      assert.equal(templateRefusal(app,"unrelated.limit_limit"),undefined)
      assert(impact(original,draft).some(line => line.includes(templateCondition(app,rule))))
      assert(impact(draft,original).some(line => line.includes("Remove rule")))
      const source = typedSource(dir,app)
      const operand = kind === "cash-count" ? 'E.dec("1234.56")' : "123456"
      assert(source.includes("E.gt(ctx.input." + input + ", " + operand + ")"))
      assert.equal(source.match(/Norn.refuseIf\(/g)?.length,(base.match(/Norn.refuseIf\(/g)?.length ?? 0)+1)
      assert.throws(() => applyTemplateRules(app,base.replace('id: "' + id + '"','id: "other"')),/missing/)
      for (const op of amountOperators) {
        app.model.rules = [{...rule,operator:op.id as AppRule["operator"]}]
        assert(typedSource(dir,app).includes("Limit_limit"))
      }
      app.model.rules = [rule]
      if (examples) {
        const { checkTemplateExamples } = await import("./studio-template-examples.ts")
        const lines = checkTemplateExamples(app,rule,source)
        assert.match(lines[0] ?? "", /Allowed .*1234\.56/)
        assert.match(lines[1] ?? "", /Refused .*1234\.57/)
        checked++
        const bound=structuredClone(app)
        bound.bindings=Object.fromEntries(Object.keys(app.bindings).map(key=>[key,"company_"+key]))
        assert.deepEqual(checkTemplateExamples(bound,rule,typedSource(dir,bound)),lines)
        rebound++
      }
      app.model.rules = [{...rule,label:'Never emit "Norn.action" here'}]
      assert.equal(typedSource(dir,app),source)
      for (const invalid of [{operator:"present"},{key:'limit()'},{on:"apply_allocation"},{field:"other"},{when:[]},{label:""}]) {
        app.model.rules = [{...rule,...invalid} as AppRule]
        assert.throws(() => typedSource(dir,app))
      }
      for (const value of ["","-2","1.004","4e5","+12","07","0.1 ","1,200","100000000.01","12); run()"]) {
        app.model.rules = [{...rule,value}]
        assert.throws(() => checkTemplateRules(app))
      }
      app.model.rules = [rule,rule]
      assert.throws(() => typedSource(dir,app),/unique/)
      app.model.rules = [rule,{...rule,key:"minimum",operator:"gt"}]
      assert.throws(() => typedSource(dir,app),/no possible amount/)
      app.model.rules[1]!.operator = "ge"
      checkTemplateRules(app)
      assert(typedSource(dir,app).includes("Limit_minimum"))
      app.model.rules.push({...rule,key:"exclude",operator:"ne"})
      assert.throws(() => typedSource(dir,app),/no possible amount/)
    }
  }
  if (examples) {
    assert.equal(checked,6)
    assert.equal(rebound,6)
  }
  console.log("Template amount rules · protected checks retained · bounded amounts, contradictions, grants and impact checked · native example pairs",checked,"custom duty pairs",rebound)
}

if (import.meta.main) await checkTemplateLimits(process.argv.includes("--examples"))
