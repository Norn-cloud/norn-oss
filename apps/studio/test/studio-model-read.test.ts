import { expect, test } from "bun:test"
import { rmSync } from "node:fs"
import { studioFixture, login } from "../scripts/check-studio-authoring.ts"
import { accountProfile } from "../exact/dashboard.ts"
import { studioView, studioEdit } from "../exact/studio-client.ts"
import type { Send } from "../exact/work-session.ts"

test("Model reads reuse only the time zone catalog and retain both account checks around reads and edits", async () => {
  const {start,home}=await studioFixture(false)
  const host=await start()
  try {
    const editor=await login(host,"alex")
    const other=await login(host,"jo")
    const {pin}=await accountProfile(editor.send)
    const calls:string[]=[]
    const responses:string[]=[]
    let post=""
    let changedAt=0
    const send:Send=async (path,init)=>{
      const method=init.method ?? "GET"
      calls.push(method+" "+path.split("?")[0])
      if (path==="/api/me" && calls.length===changedAt) return other.send(path,init)
      if (method==="POST") {
        expect(path).toBe("/api/studio?app=&section=ontology&item=%2B")
        post=String(init.body)
      }
      const result=await editor.send(path,init)
      if (method==="GET" && path.startsWith("/api/studio?")) responses.push(await result.clone().text())
      return result
    }
    const route=[pin,"","ontology","+"] as const
    const full=await editor.get("ontology","+","")
    const refreshed=await editor.send("/api/studio?app=&section=ontology&item=%2B&zones=stale",{headers:editor.pin})
    const catalog=await refreshed.json() as {zoneNames:string[];zoneVersion:string}
    expect(catalog.zoneNames).toContain("Europe/Lisbon")
    expect(catalog.zoneVersion).not.toBe("stale")
    const read=()=>studioView(send,...route)
    const first=await read()
    expect(calls.splice(0)).toEqual(["GET /api/me","GET /api/studio","GET /api/me"])
    expect(first.fields).toEqual(full.fields)
    const again=await read()
    expect(again.fields).toEqual(full.fields)
    expect(calls.splice(0)).toEqual(["GET /api/me","GET /api/studio","GET /api/me"])
    expect(responses[1]).not.toContain("Europe/Lisbon")
    expect(responses[1]!.length).toBeLessThan(JSON.stringify(full).length/2)
    const command={command:"save",values:again.fields.map(f=>f.key==="name" ? "Stock" : f.key==="timezone" ? "Europe/Lisbon" : f.value),digest:again.review}
    const edit=()=>studioEdit(send,...route,again.stamp,command)
    changedAt=1
    await expect(read()).rejects.toThrow("Account changed")
    expect(calls.splice(0)).toEqual(["GET /api/me"])
    expect((await edit()).ok).toBe(false)
    expect(calls.splice(0)).toEqual(["GET /api/me"])
    changedAt=3
    await expect(read()).rejects.toThrow("Account changed")
    expect(calls.splice(0)).toEqual(["GET /api/me","GET /api/studio","GET /api/me"])
    expect((await edit()).ok).toBe(false)
    expect(calls.splice(0)).toEqual(["GET /api/me","POST /api/studio","GET /api/me"])
    expect(JSON.parse(post)).toEqual({stamp:again.stamp,input:command})
    changedAt=0
    const saved=await studioView(send,pin,"","ontology","stock")
    expect(saved.fields.find(field=>field.key==="timezone")?.value).toBe("Europe/Lisbon")
    expect(saved.fields).toEqual((await editor.get("ontology","stock","")).fields)
    await studioView(send,pin,"","ontology","stock/object/+")
    expect(responses.at(-1)).not.toContain("zoneVersion")
    expect(responses.at(-1)).not.toContain("zoneNames")
  } finally {
    await host.close()
    rmSync(home,{recursive:true})
  }
},30_000)
