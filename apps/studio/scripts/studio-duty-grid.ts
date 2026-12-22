import type { AccessMatrix } from "../exact/access-matrix.ts"
import { checkBlueprint } from "./studio-project.ts"
import { companyGrants } from "./studio-ontology.ts"
import { choice, type Active, type Form } from "./studio-form.ts"

const directKey=(user:string,duty:string)=>JSON.stringify([user,duty])

function proposed(ctx:Active) {
  const {project,people}=ctx
  const duties=project.duties
  const grouped=new Set<string>()
  for(const group of project.groups??[]) for(const user of group.members) for(const duty of group.duties) grouped.add(directKey(user,duty))
  const direct=new Set(project.assignments.map(grant=>directKey(grant.user,grant.duty)))
  const fields=new Set(people.flatMap(person=>duties.map(duty=>directKey(person.id,duty.id))))
  const build=(values:Record<string,string>)=>{
    if(Object.keys(values).length!==fields.size||Object.keys(values).some(key=>!fields.has(key))) throw Error("The people or duties changed. Reload this matrix.")
    const chosen=new Set<string>()
    for(const key of fields){
      const value=values[key]
      if(value!=="yes"&&value!=="no") throw Error("Choose Yes or No for every person and company duty.")
      if(grouped.has(key)&&(direct.has(key)?"yes":"no")!==value) throw Error("This duty also comes from a group. Change its source in Groups.")
      if(value==="yes") chosen.add(key)
    }
    const assignments=project.assignments.filter(grant=>chosen.has(directKey(grant.user,grant.duty)))
    for(const person of people) for(const duty of duties){
      const key=directKey(person.id,duty.id)
      if(chosen.has(key)&&!direct.has(key)) assignments.push({user:person.id,duty:duty.id})
    }
    const next={...project,assignments}; checkBlueprint(next,people)
    const before=companyGrants(project),after=companyGrants(next)
    const beforeKeys=new Set(before.map(g=>directKey(g.user,g.duty))),afterKeys=new Set(after.map(g=>directKey(g.user,g.duty)))
    const added=after.filter(g=>!beforeKeys.has(directKey(g.user,g.duty))),removed=before.filter(g=>!afterKeys.has(directKey(g.user,g.duty)))
    const label=(item:{user:string;duty:string})=>`${people.find(p=>p.id===item.user)?.name??item.user} (${item.user}) · ${duties.find(d=>d.id===item.duty)?.label??item.duty}`
    const objects=(duty:string)=>project.objects.filter(object=>Object.values(object.bindings).includes(duty)).map(object=>object.name)
    const lines=[...added.map(item=>"Grant · "+label(item)+" · "+(objects(item.duty).join(", ")||"no current object bindings")),
      ...removed.map(item=>"Revoke · "+label(item)+" · "+(objects(item.duty).join(", ")||"no current object bindings"))]
    return {next,added,removed,lines}
  }
  return {duties,grouped,direct,build}
}

export function dutyGrid(f:Form,ctx:Active){
  const {project,people,editor}=ctx
  f.panel.item="@"; f.panel.title="Assign duties"; f.panel.caption="Company-wide access takes effect when you publish."
  f.heading("Review and save","A person’s company duty applies wherever an object uses it.")
  if(!editor.assign){f.note("Access management permission required.");return}
  if(!people.length||!project.duties.length){f.note("Add a workspace person and at least one company duty first.");return}
  const {duties,grouped,direct,build}=proposed(ctx)
  const affected=new Set(project.objects.flatMap(object=>Object.values(object.bindings)))
  const dutyLabel=(id:string)=>{
    const label=project.duties.find(duty=>duty.id===id)?.label??id
    const objects=project.objects.filter(object=>Object.values(object.bindings).includes(id)).map(object=>object.name)
    return `${label} · ${id}${objects.length?` · ${objects.join(", ")}`:" · not bound to an object"}`
  }
  const matrix:AccessMatrix={title:"Company duties",caption:"Assign each person once. Access covers every object bound to that duty.",
    scope:`${duties.length} duties · ${affected.size} in use across ${project.objects.length} objects`,
    count:`${people.length} ${people.length===1?"person":"people"} · ${duties.length} ${duties.length===1?"duty":"duties"}`,
    selected:"",empty:people.length===0,actions:duties.map(duty=>({id:duty.id,label:dutyLabel(duty.id),
      detail:`${project.objects.filter(object=>Object.values(object.bindings).includes(duty.id)).map(object=>object.name).join(", ")||"Not currently used by an object"}`})),
    rows:people.map(person=>({id:person.id,label:person.name,detail:person.id,tag:project.groups?.filter(group=>group.members.includes(person.id)).map(group=>group.label).join(" · ")||"Member",cells:[]})),claims:[]}
  f.panel.matrices.push(matrix)
  for(const person of people) for(const duty of duties){
    const key=directKey(person.id,duty.id),inherited=grouped.has(key),value=direct.has(key)?"yes":"no"
    const options=inherited?[choice(value,"Provided by group")]:[choice("no","No"),choice("yes","Yes")]
    const affected=project.objects.filter(object=>Object.values(object.bindings).includes(duty.id)).map(object=>object.name)
    f.field(key,dutyLabel(duty.id),value,options,`${person.id}${affected.length?` · ${affected.join(", ")}`:" · not bound to an object"}`)
  }
  f.action("run","Review changes",values=>{
    const result=build(values),lines=result.lines.length?result.lines:["No effective company access changes."]
    return {readOnly:true,lines,message:`Preview · ${result.added.length} to grant · ${result.removed.length} to revoke across company duties. The draft is unchanged.`}
  },"quiet")
  f.action("save","Save duties",values=>{
    const result=build(values),count=result.added.length+result.removed.length
    if(!count)return {readOnly:true,message:"No company access changes."}
    ctx.project.assignments=result.next.assignments
    return {message:`Saved ${count} company access change${count===1?"":"s"} to the draft.`,lines:result.lines}
  })
}
