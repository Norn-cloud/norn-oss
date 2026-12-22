import ts from "typescript"
import type { FlowEdge, FlowGraph, FlowNode } from "../exact/flow-graph.ts"
import type { WorkDestination } from "../exact/work-pages.ts"
import { directions, entry, names, type Active, type Form } from "./studio-form.ts"
import { pageActions, typedSource } from "./studio-compile.ts"
import { declaredPage } from "./work-admission.ts"
import { workModule } from "./work-sources.ts"
import { pack } from "./studio-project.ts"
import { templateCondition } from "./studio-template-limits.ts"

type ActionInfo = { id:string; pins:Map<string,string>; produces:Map<string,string>; outputs:Set<string>; inputs:string[]; roles:string[]; checks:string[]; guardCount:number; effects:string[] }
const unwrap=(value:ts.Expression):ts.Expression=>ts.isParenthesizedExpression(value) ? unwrap(value.expression) : value
const propertyName=(name:ts.PropertyName|ts.BindingName):string=>ts.isIdentifier(name)||ts.isStringLiteral(name)||ts.isNumericLiteral(name) ? name.text : ""
function properties(value:ts.Expression|undefined):Map<string,ts.Expression> {
  if (!value) return new Map()
  const expression=unwrap(value)
  return ts.isObjectLiteralExpression(expression) ? new Map(expression.properties.flatMap(item=>ts.isPropertyAssignment(item) ? [[propertyName(item.name),item.initializer] as const] : [])) : new Map()
}
function member(value:ts.Expression):string {
  const expression=unwrap(value)
  return ts.isIdentifier(expression) ? expression.text : ts.isPropertyAccessExpression(expression) ? expression.name.text : expression.getText()
}
function literal(value:ts.Expression|undefined):string {
  if (value && (ts.isStringLiteral(value)||ts.isNoSubstitutionTemplateLiteral(value))) return value.text
  return ""
}
function objectKeys(value:ts.Expression|undefined):string[] { return [...properties(value).keys()].slice(0,12) }
function nestedObject(value:ts.Node,property:string):ts.Expression|undefined {
  let result:ts.Expression|undefined
  const visit=(node:ts.Node)=>{
    if (ts.isPropertyAssignment(node)&&propertyName(node.name)===property) result=node.initializer
    else if (!result) ts.forEachChild(node,visit)
  }
  visit(value)
  return result
}
function actionInfos(dir:string,app:Active["app"]):Map<string,ActionInfo> {
  if (app.kind==="records") return new Map()
  const module=workModule(dir,app.kind)
  const source=ts.createSourceFile(module.file+".norn.ts",typedSource(dir,app),ts.ScriptTarget.Latest,true,ts.ScriptKind.TS)
  const actions:Array<{symbol:string;id:string;body:ts.ObjectLiteralExpression}>=[]
  let namespace=""
  for (const statement of source.statements) if (ts.isVariableStatement(statement)) for (const declaration of statement.declarationList.declarations) {
    if (!ts.isIdentifier(declaration.name)||!declaration.initializer) continue
    const init=unwrap(declaration.initializer)
    if (ts.isCallExpression(init)&&ts.isPropertyAccessExpression(init.expression)&&init.expression.expression.getText(source)==="Norn"&&init.expression.name.text==="domain") namespace=literal(properties(init.arguments[0]).get("namespace"))
    if (ts.isCallExpression(init)&&ts.isPropertyAccessExpression(init.expression)&&init.expression.expression.getText(source)==="Norn"&&init.expression.name.text==="action") {
      const body=init.arguments[1]
      if (body&&ts.isObjectLiteralExpression(unwrap(body))) actions.push({symbol:declaration.name.text,id:literal(properties(body).get("id")),body:unwrap(body) as ts.ObjectLiteralExpression})
    }
  }
  const bySymbol=new Map(actions.map(action=>[action.symbol,namespace+"."+action.id]))
  const accessRoles=new Map<string,string[]>()
  for (const statement of source.statements) if (ts.isVariableStatement(statement)) for (const declaration of statement.declarationList.declarations) {
    const init=declaration.initializer&&unwrap(declaration.initializer)
    if (!init||!ts.isCallExpression(init)||!ts.isPropertyAccessExpression(init.expression)||init.expression.expression.getText(source)!=="Norn"||init.expression.name.text!=="access") continue
    const grants=properties(properties(init.arguments[1]).get("grants"))
    for (const [role,granted] of grants) if (ts.isArrayLiteralExpression(unwrap(granted))) for (const item of (unwrap(granted) as ts.ArrayLiteralExpression).elements) {
      const id=bySymbol.get(member(item))
      if (id) accessRoles.set(id,[...(accessRoles.get(id)??[]),role])
    }
  }
  return new Map(actions.filter(action=>action.id).map(action=>{
    const props=properties(action.body),pins=properties(props.get("pins")),produces=properties(props.get("produces")),inputProps=properties(props.get("input"))
    const decide=props.get("decide")
    const refusalArray=props.get("refusal")
    const checks=refusalArray&&ts.isArrayLiteralExpression(unwrap(refusalArray)) ? (unwrap(refusalArray) as ts.ArrayLiteralExpression).elements.map(member) : []
    const writes=decide ? nestedObject(decide,"write") : undefined
    const effects:string[]=[],outputs=new Set([...produces.values()].map(member))
    for (const expression of produces.values()) effects.push("Creates "+prettyKey(member(expression))+".")
    for (const [target,expression] of properties(writes)) {
      const type=pins.get(target)
      if (!type&&produces.has(target)) continue
      const fields=objectKeys(expression).map(prettyKey)
      if (type) outputs.add(member(type))
      effects.push((type?"Updates "+prettyKey(member(type)):"Writes "+prettyKey(target))+(fields.length?" · "+fields.join(", "):"")+".")
    }
    let guardCount=0
    if (decide) {
      const visit=(node:ts.Node)=>{
        if (ts.isCallExpression(node)&&ts.isPropertyAccessExpression(node.expression)&&node.expression.name.text==="refuseIf") guardCount++
        ts.forEachChild(node,visit)
      }
      visit(decide)
    }
    const id=namespace+"."+action.id
    const info:ActionInfo={id,pins:new Map([...pins].map(([key,value])=>[key,member(value)])),
      produces:new Map([...produces].map(([key,value])=>[key,member(value)])),outputs,inputs:[...inputProps.keys()].slice(0,16),roles:accessRoles.get(id)??[],checks,guardCount,effects:effects.slice(0,6)}
    return [id,info]
  }))
}

function actionLabel(id:string):string { return names(id.split(".").at(-1)??id) }
function prettyKey(value:string):string { return names(value.replace(/([a-z0-9])([A-Z])/g,"$1 $2").toLowerCase()) }

const paths={
  "cash-count":[["register_account","open_shift","submit_count","reconcile_count","close_shift"]],
  receivables:[["open_receivable","record_report","request_evidence","resolve_evidence_request","apply_allocation"],
    ["record_credit","correct_credit","choose_credit","propose_allocation","decide_allocation"]]
}
type Handoff=[string,string,string]
const handoffs:Record<keyof typeof paths,Handoff[]>={
  "cash-count":[["register_account","open_shift","CashAccount"],["open_shift","submit_count","CashAccount"],
    ["submit_count","reconcile_count","CashCount"],["reconcile_count","close_shift","CountReview"]],
  receivables:[["open_receivable","record_report","Receivable"],["record_report","request_evidence","Receivable"],
    ["request_evidence","resolve_evidence_request","EvidenceRequest"],["record_credit","correct_credit","BankCredit"],
    ["record_report","correct_credit","Receivable"],["correct_credit","resolve_evidence_request","BankCredit"],
    ["record_credit","choose_credit","BankCredit"],["correct_credit","choose_credit","BankCredit"],
    ["choose_credit","propose_allocation","Receivable"],["propose_allocation","decide_allocation","AllocationProposal"],
    ["decide_allocation","apply_allocation","AllocationProposal"]]
}
function connector(from:FlowNode,to:FlowNode,type:string,selected:string):FlowEdge {
  const x=from.x+from.width/2,y=from.y+from.height,mid=from.y+from.height/2
  const gap=(to.y-y)/2
  let d=`M${x} ${y} L${x} ${to.y-9}`,arrow=`M${x} ${to.y-1} l-6 -11 h12 Z`
  let labelX=x+10,labelY=y+gap-13
  let ports={startX:x,startY:y,endX:x,endY:to.y}
  if (from.y===to.y) {
    const sign=from.x<to.x?1:-1,start=sign===1?from.x+from.width:from.x,end=sign===1?to.x:to.x+to.width
    d=`M${start} ${mid} L${end-sign*9} ${mid}`
    arrow=`M${end-sign} ${mid} l${-11*sign} -6 v12 Z`
    ports={startX:start,startY:mid,endX:end,endY:mid}
    labelX=Math.min(start,end)+14
    labelY=mid-34
  } else if (from.x!==to.x||to.y-y>from.height) {
    const bypass=from.x===to.x
    const start=bypass?from.x+from.width:from.x,end=to.x+to.width,rail=bypass?start+62:(start+end)/2
    const entry=to.y+to.height/2,exit=mid+(bypass?0:26)
    d=`M${start} ${exit} C${rail} ${exit} ${rail} ${exit} ${rail} ${exit+36} L${rail} ${entry-36} C${rail} ${entry} ${rail} ${entry} ${end+9} ${entry}`
    arrow=`M${end+1} ${entry} l11 -6 v12 Z`
    ports={startX:start,startY:exit,endX:end,endY:entry}
    labelX=rail-44
    labelY=(mid+entry)/2-13
  }
  return {...ports,id:from.id+"/handoff/"+to.id,d,arrow,tone:from.tone,active:from.id===selected||to.id===selected,label:prettyKey(type),labelX,labelY,labelSpan:0}
}

function graphFor(app:Active["app"],actions:ReturnType<typeof pageActions>,info:Map<string,ActionInfo>,selected:string,facts:FlowGraph["facts"],dutyLabel:(id:string)=>string):FlowGraph {
  if (app.kind==="records") throw Error("Use the record workflow for this app.")
  const lanes=paths[app.kind],width=lanes.length===1?520:938,cardWidth=lanes.length===1?378:312,top=20,row=146,cardHeight=96
  const byKey=new Map<string,FlowNode>()
  const nodes=actions.map((action):FlowNode=>{
    const data=info.get(action.action),key=action.action.split(".").at(-1)!
    const lane=lanes.findIndex(path=>path.includes(key))
    if (lane<0||!data) throw Error("Missing workflow action · "+action.action)
    const detail=[data.roles.map(dutyLabel).join(" / "),action.scope==="record"?"Record":action.scope==="import"?"Import":"Setup"].filter(Boolean).join(" · ")
    const context=[...data.pins.values()].map(prettyKey).join(", ")||[...data.produces.values()].map(prettyKey).join(", ")
    const node:FlowNode={id:action.action,key:action.action,kind:"action",title:actionLabel(action.action),detail,context:(data.pins.size?"Needs · ":"Creates · ")+context,
      tone:action.scope==="record"?"violet":"indigo",x:lanes.length===1?70:24+lane*466,y:top+lanes[lane]!.indexOf(key)*row,width:cardWidth,height:cardHeight}
    byKey.set(key,node)
    return node
  })
  const edges=handoffs[app.kind].map(([source,target,type])=>{
    const from=byKey.get(source),to=byKey.get(target)
    if (!from||!to||!info.get(from.id)!.outputs.has(type)||![...info.get(to.id)!.pins.values()].includes(type))
      throw Error("Missing typed handoff · "+source+" to "+target+" · "+type)
    return connector(from,to,type,selected)
  })
  return {title:app.title+" workflow",facts,caption:"Template-defined actions and checks · Arrows show possible handoffs. The engine determines what can run.",width,
    height:Math.max(...nodes.map(node=>node.y+node.height))+top,selected,empty:actions.length===0,canConnect:false,nodes,edges}
}

export function templateWorkflow(f:Form,ctx:Active) {
  const {app,dir}=ctx
  if (app.kind==="records") throw Error("Use the editable record workflow for this app.")
  const adapter=pack(app.kind),declared=declaredPage(dir,adapter),actions=pageActions(dir,app)
  const metadata=actionInfos(dir,app)
  const duties=new Map(ctx.project.duties.map(duty=>[duty.id,duty.label]))
  const dutyLabel=(id:string)=>duties.get(id) ?? id
  const entries=actions.map(action=>{
    const data=metadata.get(action.action)
    return entry(action.action,actionLabel(action.action),action.scope+" · "+action.after,data?.roles.map(dutyLabel).join(" / ")||"Unassigned")
  })
  const selected=f.list("Workflow","Inspect the pack’s actions, company duties, object handoffs and page destinations.","Actions",entries,actions[0]?.action)
  const action=actions.find(candidate=>candidate.action===selected)
  const declaredAction=declared.actions.find(candidate=>candidate.action===selected)
  const data=metadata.get(selected)
  const facts:FlowGraph["facts"]=[]
  if (action&&declaredAction&&data) {
    f.heading(actionLabel(selected),selected)
    facts.push(
      {label:"Available from",value:action.scope==="record"?"Selected record":action.scope==="import"?"Import list":"Account setup"},
      {label:"Who can act",value:data.roles.map(dutyLabel).join(", ")||"Unassigned"},
      {label:"Company duty IDs",value:data.roles.join(", ")||"None"},
      {label:"Required records",value:[...data.pins].map(([name,type])=>`${prettyKey(name)} · ${prettyKey(type)}`).join("\n")||"None"},
      {label:"Information requested",value:data.inputs.map(prettyKey).join(", ")||"None"}
    )
    const actionKey=selected.slice(selected.indexOf(".")+1)
    const limitRules=app.model.rules.filter(rule=>rule.on===actionKey)
    const limits=limitRules.map(rule=>{ try { return templateCondition(app,rule) } catch { return "Amount limit · "+prettyKey(rule.key) } })
    const refusals=data.checks.filter(check=>!/^Limit_/.test(check)).map(prettyKey)
    const checks=[...limits,...refusals]
    facts.push(
      {label:"Checks before saving",value:[...checks,`${data.guardCount} ${data.guardCount===1?"check":"checks"}`].join("\n")},
      {label:"Effect",value:data.effects.join("\n")||"No writes declared."}
    )
    if (action.scope==="record") {
      f.select("after","After completion",directions,action.after)
      f.action("save","Save destination",values=>{
        app.destinations[action.action]=values.after as WorkDestination
        return {item:action.action,message:"Action destination saved in the draft."}
      })
    } else facts.push({label:"After completion",value:"Return to the queue"})
    if (declaredAction.after!==action.after) f.note("The saved destination overrides the template page declaration.")
  }
  f.panel.graphs.push(graphFor(app,actions,metadata,selected,facts,dutyLabel))
}
