import type { Blueprint, Group } from "../exact/blueprint.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import { personAccess } from "./studio-access-map.ts"
import { createFinancePolicyReader } from "./studio-finance.ts"
import { form, type Active } from "./studio-form.ts"
import { groups } from "./studio-groups.ts"
import { blank, checkBlueprint, makeDesign } from "./studio-project.ts"
import { dutyOf, projectOf } from "./studio-ontology.ts"
import { objectGrants } from "./studio-permissions.ts"
function assert(value:unknown,message:string):asserts value { if(!value) throw Error(message) }
function panel(app:string,item=""):StudioPanel { return {app,section:"groups",item,stamp:"test",release:"",state:"Draft",stale:false,saved:false,apps:[],tools:[],title:"",caption:"",group:"",rows:[],heading:"",description:"",graphs:[],layouts:[],terms:[],vocabulary:[],fields:[],controls:[],notes:[],review:"",testing:""} }
const people=[{id:"u1",name:"Rae Kim"},{id:"u2",name:"Sam Lee"},{id:"u3",name:"Dana Park"}]
const app=makeDesign("records","Requests","Operations","requests"),other=makeDesign("records","Reviews","Compliance","reviews")
const blueprint:Blueprint=projectOf([app,other]);const ctx:Active={dir:"/tmp",project:blueprint,people,editor:{id:"u1",publish:true,assign:true},app}
const shared=dutyOf(other,"reviewer"), team:Group={key:"service_team",label:"Service team",members:["u1","u2"],duties:[shared]};blueprint.groups=[team]
checkBlueprint(blueprint,people)
assert(objectGrants(blueprint).some(grant=>grant.source===other.source&&grant.user==="u2"&&grant.role==="reviewer"),"one group duty grants its bound capability across an object")
const inherited=personAccess(blueprint,blueprint,people[1]!,createFinancePolicyReader("/tmp"));assert(inherited.objects.find(object=>object.id===other.source)?.actions.some(action=>action.sources.some(source=>source.group==="Service team")),"person access shows the inherited global duty source")
const create=form(panel(app.id,"+"));groups(create,ctx);await create.submit({command:"save",digest:"",values:["Operations partners",""]})
const created=blueprint.groups!.find(group=>group.label==="Operations partners")!;const add=form(panel(app.id,created.key));groups(add,ctx)
const vals=add.panel.fields.map(field=>field.key==="member"?"u3":field.value);await add.submit({command:"add-member",digest:"",values:vals})
assert(blueprint.groups!.find(group=>group.key===created.key)?.members.includes("u3"),"group member updates persist without replacing object models")
const addDuty=form(panel(app.id,created.key));groups(addDuty,ctx);const values=addDuty.panel.fields.map(field=>field.key==="duty"?shared:field.value)
const gained=await addDuty.submit({command:"add-duty",digest:"",values})
assert(gained.lines?.some(line=>line.includes("Dana Park")&&line.includes("Reviewer")),"group duty preview reports actual company-wide impact")
assert(objectGrants(blueprint).some(grant=>grant.source===other.source&&grant.user==="u3"&&grant.role==="reviewer"),"group duty assignment applies to all bound objects")
const remove=form(panel(app.id,created.key));groups(remove,ctx);const removeValues=remove.panel.fields.map(field=>field.key==="removeTarget"?JSON.stringify(["duty",shared]):field.value)
const revoked=await remove.submit({command:"remove",digest:"",values:removeValues});assert(revoked.lines?.some(line=>line.includes("Dana Park")&&line.includes("Reviewer")),"group removal reports effective company grants revoked")
assert(!objectGrants(blueprint).some(grant=>grant.source===other.source&&grant.user==="u3"&&grant.role==="reviewer"),"removing group duty revokes every object projection")
const duplicate=makeDesign("records","Another","Operations","another"),bad=projectOf([app,other,duplicate]);const d=dutyOf(app,"reviewer");bad.groups=[{key:"a",label:"A",members:["u1"],duties:[d]},{key:"b",label:"B",members:["u1"],duties:[d]}]
assert(objectGrants(bad).filter(grant=>grant.user==="u1"&&grant.role==="reviewer").length===1,"effective authority is deduplicated per person and company duty despite repeated group sources")
let missing=false;try{checkBlueprint({...blank(),objects:blueprint.objects,duties:blueprint.duties,apps:blueprint.apps,assignments:[],groups:[{key:"bad",label:"Bad",members:["u1"],duties:["unknown_duty"]}]},people)}catch(error){missing=error instanceof Error&&error.message.includes("missing from the company")}
assert(missing,"group duties are validated against company duty IDs")
console.log("Studio group checks passed for company duties, cross-object grants, source impact and limits.")
