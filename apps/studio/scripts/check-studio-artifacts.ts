import assert from "node:assert/strict"
import { rm } from "node:fs/promises"
import { join } from "node:path"
import { Database } from "bun:sqlite"
import { ArtifactListSchema, readArtifact, titleIn, type ArtifactContent, type ArtifactTitle } from "../exact/artifact-model.ts"
import { decodeStrict } from "../exact/studio-schema.ts"
import { login, studioFixture } from "./check-studio-authoring.ts"

type Client=Awaited<ReturnType<typeof login>>
const path="/api/work/artifacts"
const list=(page:string,filter:string,term=""):ArtifactContent=>({kind:"view",page,filter,term,layout:"table",sort:"",down:false})
const headers=async (client:Client)=>({...client.pin,"x-norn-revision":(await client.me()).revision,"content-type":"application/json"})
const post=async (client:Client,title:ArtifactTitle,content:ArtifactContent)=>
  client.send(path,{method:"POST",headers:await headers(client),body:JSON.stringify({op:"save",space:"operations",title,content})})
async function items(client:Client) {
  const response=await client.send(path,{headers:await headers(client)})
  assert.equal(response.status,200)
  return decodeStrict(ArtifactListSchema,await response.json()).items.map(readArtifact).map(item=>[titleIn(item.title,"ar"),item.maker,item.mine,item.partial,item.reach]).sort()
}

export async function checkStudioArtifacts() {
  const {start,home}=await studioFixture(true)
  let host:Awaited<ReturnType<typeof start>>|undefined
  try {
    host=await start()
    const alex=await login(host,"alex")
    await alex.run("apps","+records","create",{title:"Expenses"})
    for (const [person,duty] of [["alex","editor"],["sam","editor"],["kim","reviewer"]] as const)
      await alex.run("access","person:"+person,"change",{duty:"company_expenses_"+duty})
    await alex.release()
    const sam=await login(host,"sam"),kim=await login(host,"kim")
    const saved=[
      [alex,"Tester list",list("expenses","all")],
      [alex,"Tester search",list("expenses","all","tester words")],
      [sam,{en:"Shared in English",ar:"Shared list"},list("expenses","all")],
      [sam,"Private search",list("expenses","all","private words")],
      [sam,"Board",{kind:"dashboard",tiles:[
        {title:"Private tile",figure:"count",page:"expenses",filter:"all",term:"private words"},
        {title:"Open tile",figure:"count",page:"expenses",filter:"all",term:""}]}],
    ] as const
    for (const [client,title,content] of saved) assert.equal((await post(client,title,content)).status,200,titleIn(title,"en"))
    const own=[["Board","SAM",true,false,"part"],["Private search","SAM",true,false,"none"],["Shared list","SAM",true,false,"all"],["Tester list","ALEX",false,false,""]]
    const tester=[["Board","SAM",false,false,""],["Shared list","SAM",false,false,""],["Tester list","ALEX",true,false,"all"],["Tester search","ALEX",true,false,"none"]]
    const reader=[["Board","SAM",false,false,""],["Shared list","SAM",false,false,""],["Tester list","ALEX",false,false,""]]
    assert.deepEqual(await items(sam),own)
    assert.deepEqual(await items(alex),tester)
    assert.deepEqual(await items(kim),reader)
    assert(!(await (await kim.send(path,{headers:await headers(kim)})).text()).match(/private|tester words/i))
    await alex.run("test","sam","test")
    assert.equal((await alex.profile()).testing,"SAM")
    assert.deepEqual(await items(alex),[])
    assert.equal((await post(alex,"From a test",list("expenses","all"))).status,403)
    assert.deepEqual(await items(sam),own)
    await alex.run("test","kim","switch")
    assert.deepEqual(await items(alex),[])
    await alex.run("test","kim","stop")
    assert.deepEqual(await items(alex),tester)
    const change=async (client:Client,command:object)=>(await client.send(path,{method:"POST",headers:await headers(client),body:JSON.stringify(command)})).status
    const titleOf=async (id:string)=>decodeStrict(ArtifactListSchema,await (await sam.send(path,{headers:await headers(sam)})).json()).items.map(readArtifact).find(item=>item.id===id)
    const shared=decodeStrict(ArtifactListSchema,await (await sam.send(path,{headers:await headers(sam)})).json()).items.map(readArtifact).find(item=>titleIn(item.title,"en")==="Shared in English")!
    for (const [at,[locale,title]] of ([["en"," Renamed "],["ar","Shared list"],["en","Shared in English"]] as const).entries()) {
      assert.equal(await change(sam,{op:"rename",id:shared.id,version:shared.version+at,locale,title}),200)
      assert.deepEqual((await titleOf(shared.id))?.title,{en:title.trim()==="Shared list" ? "Renamed" : title.trim(),ar:"Shared list"})
    }
    assert.equal((await post(sam,"Too long",list("expenses","all","x".repeat(201)))).status,400)
    const db=new Database(join(home,"artifacts.sqlite"),{strict:true})
    const [broken]=db.query<{id:string},[]>("SELECT id FROM artifact WHERE title='\"Private search\"'").all()
    db.query("UPDATE artifact SET content='{' WHERE id=?").run(broken!.id)
    db.close()
    assert.deepEqual(await items(sam),own.filter(([title])=>title!=="Private search"))
    assert.deepEqual(await items(kim),reader)
    const remove=async (client:Client)=>(await client.send(path,{method:"POST",headers:await headers(client),body:JSON.stringify({op:"delete",id:broken!.id,version:1})})).status
    assert.equal(await remove(kim),409)
    assert.equal(await remove(sam),200)
    process.stdout.write("Saved items stay out of a test as another person, and only their maker learns that a part is private. An unreadable item hides only itself, and its maker can delete it.\n")
  } finally {
    await host?.close()
    await rm(home,{recursive:true,force:true})
  }
}

if (import.meta.main) await checkStudioArtifacts()
