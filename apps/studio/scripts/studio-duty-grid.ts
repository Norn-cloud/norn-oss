import type { AccessMatrix } from "../exact/access-matrix.ts"
import type { Assignment } from "../exact/blueprint.ts"
import { checkBlueprint, effectiveAssignments, rolesOf } from "./studio-project.ts"
import { choice, type Active, type Form } from "./studio-form.ts"

const directKey = (user:string,role:string) => JSON.stringify([user,role])

function proposed(ctx:Active) {
  const {app,project,people} = ctx
  const roles=rolesOf(app)
  const groups=project.groups ?? []
  const owners=new Map<string,string[]>()
  for (const group of groups) for (const user of group.members) for (const duty of group.duties) {
    if (duty.app!==app.id) continue
    const key=directKey(user,duty.role)
    owners.set(key,[...(owners.get(key) ?? []),group.label])
  }
  const base=new Set(project.assignments.filter(item=>item.app===app.id).map(item=>directKey(item.user,item.role)))
  const fields=new Set(people.flatMap(person=>roles.map(role=>directKey(person.id,role.key))))
  function build(values:Record<string,string>) {
    const chosen=new Set<string>()
    if (Object.keys(values).length!==fields.size || Object.keys(values).some(key=>!fields.has(key)))
      throw Error("The people or duties changed. Reload this matrix.")
    for (const key of fields) {
      const value=values[key]
      if (value!=="yes" && value!=="no") throw Error("Choose Yes or No for every person and duty.")
      if (owners.has(key) && (base.has(key) ? "yes" : "no")!==value)
        throw Error("This duty comes from a workspace group. Change its source in Groups.")
      if (value==="yes") chosen.add(key)
    }
    const assignments=project.assignments.filter(item=>item.app!==app.id || chosen.has(directKey(item.user,item.role)))
    for (const person of people) for (const role of roles) {
      const key=directKey(person.id,role.key)
      if (chosen.has(key) && !base.has(key)) assignments.push({app:app.id,user:person.id,role:role.key})
    }
    const next={...project,assignments}
    checkBlueprint(next,people)
    const before=effectiveAssignments(project).filter(item=>item.app===app.id)
    const after=effectiveAssignments(next).filter(item=>item.app===app.id)
    const id=(item:Assignment)=>directKey(item.user,item.role)
    const old=new Map(before.map(item=>[id(item),item]))
    const current=new Map(after.map(item=>[id(item),item]))
    const name=(key:string) => {
      const [person,role]=JSON.parse(key) as [string,string]
      const display=people.find(item=>item.id===person)?.name ?? person
      return display+" ("+person+") · "+(roles.find(item=>item.key===role)?.label ?? role)
    }
    const added=[...current.keys()].filter(key=>!old.has(key))
    const removed=[...old.keys()].filter(key=>!current.has(key))
    const lines=[...added.map(key=>"Grant · "+name(key)),...removed.map(key=>"Revoke · "+name(key))]
    for (const role of roles) if (before.some(item=>item.role===role.key) && !after.some(item=>item.role===role.key))
      lines.push("No one will hold "+role.label+" after this change.")
    return {next,added,removed,lines}
  }
  return {owners,base,roles,build}
}

export function dutyGrid(f:Form,ctx:Active) {
  const {app,people,editor}=ctx
  f.panel.item="@"
  f.panel.title="Assign duties"
  f.panel.caption="Review direct app duties across the workspace. Changes stay in your draft until publication."
  f.heading("Review and save","Preview who gains or loses access, including changes on other pages of this list.")
  if (!editor.assign) {
    f.note("Access management permission required.")
    return
  }
  if (!people.length || !rolesOf(app).length) {
    f.note("Add a workspace person and at least one app duty first.")
    return
  }
  const {roles,owners,base,build}=proposed(ctx)
  const matrix:AccessMatrix={
    title:"Direct app duties",caption:"Select cells to grant or revoke direct duties. Change inherited access in Groups.",
    scope:app.title+" · "+app.space+" · other apps are unchanged.",
    count:people.length+(people.length===1?" person · ":" people · ")+roles.length+(roles.length===1?" duty":" duties"),selected:"",empty:people.length===0,
    actions:roles.map(role=>({id:role.key,label:role.label,detail:"Direct duty for "+app.title})),
    rows:people.map(person=>({id:person.id,label:person.name,detail:person.id,
      tag:roles.flatMap(role=>owners.get(directKey(person.id,role.key)) ?? []).filter((name,index,names)=>names.indexOf(name)===index).join(" · ") || "Member",cells:[]})),
  }
  f.panel.matrices.push(matrix)
  for (const person of people) for (const role of roles) {
    const key=directKey(person.id,role.key)
    const locked=owners.get(key) ?? []
    const direct=base.has(key)
    const current=direct?"yes":"no"
    const options=locked.length?[choice(current,locked.join(" · "))]:[choice("no","No"),choice("yes","Yes")]
    f.field(key,role.label,current,options,person.id)
  }
  f.action("run","Review changes",values=>{
    const result=build(values)
    const lines=result.lines.length?result.lines:["No effective access changes."]
    return {readOnly:true,lines,message:"Preview · "+result.added.length+" to grant · "+result.removed.length+" to revoke. The draft is unchanged."}
  },"quiet")
  f.action("save","Save duties",values=>{
    const result=build(values)
    const count=result.added.length+result.removed.length
    if (!count) return {readOnly:true,message:"No access changes."}
    ctx.project.assignments=result.next.assignments
    return {message:"Saved "+count+" access change"+(count===1?"":"s")+" to the draft.",lines:result.lines}
  })
}
