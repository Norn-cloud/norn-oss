import { dutyOf, projectOf, projectionOf } from "./studio-ontology.ts"
import assert from "node:assert/strict"
import type { AppDesign, Blueprint, RecordFeed } from "../exact/blueprint.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import { feedColumns } from "../exact/pipeline.ts"
import { makeDesign } from "./studio-project.ts"
import { feeds, checkFeeds } from "./studio-feeds.ts"
import { form } from "./studio-form.ts"

const people=[{id:"alex",name:"Alex"},{id:"sam",name:"Sam"},{id:"kim",name:"Kim"}]
const editor={id:"alex",publish:true,assign:true}
const panelFor=(app:AppDesign):StudioPanel=>({
  app:app.id,section:"feeds",item:"",stamp:"test",release:"Unpublished",state:"Private draft",stale:false,saved:true,
  apps:[],tools:[],title:"",caption:"",group:"",rows:[],heading:"",description:"",fields:[],controls:[],notes:[],
  review:"",testing:"",matrices:[],graphs:[],layouts:[],terms:[],vocabulary:[],
})
function makeProject() {
  const source=makeDesign("records","Accounts","Finance","accounts")
  source.model.fields.push({key:"region",label:"Region",kind:"text",required:false})
  source.views=[{key:"open_only",label:"Open only",stage:"",combine:"all",conditions:[]}]
  const target=makeDesign("records","Cases","Support","cases")
  target.model.fields.push({key:"age",label:"Age",kind:"int",required:true})
  target.pipeline!.name="Case import"
  target.pipeline!.keyColumn="case id"
  target.pipeline!.fields=[
    {column:"Client name",field:"name",transform:"trim"},
    {column:"Client region",field:"age",transform:"copy"},
    {column:"case id",field:"reference",transform:"copy"},
  ]
  const project:Blueprint=projectOf([source,target],[
    {user:"sam",duty:dutyOf(source,"editor")},
    {user:"sam",duty:dutyOf(target,"editor")},
    {user:"kim",duty:dutyOf(source,"editor")},
  ])
  return {source,target,project}
}
function validFeed(source:AppDesign):RecordFeed {
  return {app:source.id,view:"open_only",columns:[{column:"Client name",field:"name"},{column:"Client region",field:"region"}]}
}

const {source,target,project}=makeProject()
const sync=()=>{ project.apps[1]=projectionOf(target) }
target.feed=validFeed(source)
assert.deepEqual(feedColumns(target),["Client name","Client region"],"source columns follow non-constant target mapping order and omit its key")
sync()
checkFeeds(project)

const rejects=(feed:unknown,pattern:RegExp)=>assert.throws(()=>checkFeeds({...project,apps:[source,{...target,feed:feed as RecordFeed}]}),pattern)
assert.doesNotThrow(()=>checkFeeds({...project,apps:[source,{...target,feed:{...validFeed(source),inbox:false}}]}),"old feeds retain manual imports without inbox tasks")
assert.doesNotThrow(()=>checkFeeds({...project,apps:[source,{...target,feed:{...validFeed(source),inbox:true}}]}),"inbox tasks accept an existing saved view")
rejects({...validFeed(source),inbox:"yes"},/inbox must be a boolean/)
rejects({...validFeed(source),view:"",inbox:true},/inbox requires a saved source view/)
rejects({...validFeed(source),extra:true},/unsupported or missing property/)
rejects({...validFeed(source),app:"missing"},/existing record app/)
rejects({...validFeed(source),app:"cases"},/another record app/)
rejects({...validFeed(source),view:"missing"},/saved source view/)
rejects({...validFeed(source),columns:[{column:"Client name",field:"name"}]},/map every non-key source column/)
rejects({...validFeed(source),columns:[{column:"Client name",field:"name"},{column:"Client name",field:"region"}]},/distinct target source column/)
rejects({...validFeed(source),columns:[{column:"Client name",field:"reference"},{column:"Client region",field:"made_up"}]},/existing source field/)
rejects({...validFeed(source),columns:[{column:"Client name",field:"name"},{column:"Unknown",field:"region"}]},/distinct target source column/)
assert.throws(()=>checkFeeds({...project,objects:[project.objects[0]!,{...project.objects[1]!,kind:"cash-count"}],apps:[source,{...target,feed:validFeed(source)}]}),/record app with a data pipeline/)
const noPipeline={...target,pipeline:null,feed:validFeed(source)} as unknown as AppDesign
assert.throws(()=>checkFeeds({...project,apps:[source,noPipeline]}),/record app with a data pipeline/)
const other=makeDesign("receivables","Receivables","Finance","")
assert.throws(()=>checkFeeds(projectOf([other,target])),/existing record app/)
const noFeed={...target}
delete noFeed.feed
assert.doesNotThrow(()=>checkFeeds({...project,apps:[source,noFeed]}))

const panel=panelFor(target),editorForm=form(panel)
feeds(editorForm,{app:target,project,people,editor,dir:""})
assert.equal(panel.item,"accounts","the current source selection is restored")
assert.equal(panel.fields.find(field=>field.key==="view")?.options.some(option=>option.id==="open_only"),true)
assert.equal(panel.fields.find(field=>field.key==="column0")?.label,"Client name","headers, not generated keys, label source fields")
assert.equal(panel.fields.find(field=>field.key==="column0")?.value,"name","matching destination field suggests the equivalent source field")
assert.equal(panel.fields.some(field=>field.key==="column2"),false,"the record key is supplied by the source reference")
assert(panel.notes.some(note=>note.includes("2 can read from Accounts") && note.includes("1 can create in Cases")))
assert(panel.notes.some(note=>note.includes("People with both duties · Sam")))
assert.equal(panel.fields.find(field=>field.key==="inbox")?.label,"Add new source records to My work")
assert.equal(panel.fields.find(field=>field.key==="inbox")?.value,"no","manual import is the default")
const values=panel.fields.map(field=>({
  view:"open_only",inbox:"yes",column0:"name",column1:"region",
}[field.key] ?? field.value))
await editorForm.submit({command:"save",digest:"",values})
assert.deepEqual(target.feed,{...validFeed(source),inbox:true},"the author can enable review tasks for the selected saved view")
checkFeeds(project)

const disablePanel=panelFor(target),disableForm=form(disablePanel)
feeds(disableForm,{app:target,project,people,editor,dir:""})
assert.equal(disablePanel.fields.find(field=>field.key==="inbox")?.value,"yes","the saved choice is restored")
await disableForm.submit({command:"save",digest:"",values:disablePanel.fields.map(field=>({inbox:"no"}[field.key]??field.value))})
assert.deepEqual(target.feed,validFeed(source),"disabling inbox review restores the legacy manual feed shape")

const broadPanel=panelFor(target),broadForm=form(broadPanel)
feeds(broadForm,{app:target,project,people,editor,dir:""})
await assert.rejects(broadForm.submit({command:"save",digest:"",values:broadPanel.fields.map(field=>({view:"",inbox:"yes"}[field.key]??field.value))}),/Choose a saved source view/)
assert.deepEqual(target.feed,validFeed(source),"a failed broad-view edit does not change the feed")

const restrictedPanel=panelFor(target),restrictedForm=form(restrictedPanel)
feeds(restrictedForm,{app:target,project,people,editor:{...editor,assign:false},dir:""})
assert(!restrictedPanel.controls.some(control=>control.id==="save"||control.id==="remove"),"read-only authors cannot change a feed")
assert(restrictedPanel.notes.some(note=>note.includes("Assign permission is required")))

const noSource={...target,id:"standalone",feed:undefined}
const emptyPanel=panelFor(noSource),emptyForm=form(emptyPanel)
feeds(emptyForm,{app:noSource,project:{...project,apps:[noSource]},people,editor,dir:""})
assert(emptyPanel.heading.includes("No source app available"))
assert(!emptyPanel.controls.some(control=>control.id==="save"))

const brokenTarget={...target,feed:undefined}
brokenTarget.pipeline!.fields=brokenTarget.pipeline!.fields.filter(field=>field.field!=="age")
const brokenPanel=panelFor(brokenTarget),brokenForm=form(brokenPanel)
feeds(brokenForm,{app:brokenTarget,project:{...project,apps:[source,brokenTarget]},people,editor,dir:""})
assert(brokenPanel.notes.some(note=>note.includes("Map required target fields in Data before importing: Age")))
await assert.rejects(brokenForm.submit({command:"save",digest:"",values:brokenPanel.fields.map(field=>({view:"open_only",column0:"name",column1:"region"}[field.key]??field.value))}),/Map required target fields in Data first/)

const template=makeDesign("cash-count","Cash count","Finance","")
assert.throws(()=>checkFeeds(projectOf([template,{...target,feed:{...validFeed(source),app:template.id}}])),/existing record app/)
process.stdout.write("Studio record feed checks passed for typed source references, view and field validation, source-key handling, audience visibility and editor controls.\n")
