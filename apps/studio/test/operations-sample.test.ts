import { expect, test } from "bun:test"
import { sampleSessions } from "../scripts/operations-sample.ts"

test("two sample servers on one machine keep separate sign-ins in one browser", async () => {
  const users = new Map([["sam",{id:"sam",name:"Sam",workspaceRoles:{}}]]) as unknown as Parameters<typeof sampleSessions>[0]
  const start = () => {
    const sessions = sampleSessions(users,new Map())
    return Bun.serve({port:0,hostname:"127.0.0.1",fetch(request) {
      const path = new URL(request.url).pathname
      if (path === "/who") return Response.json({pin:sessions.read(request)?.pin ?? ""})
      return sessions.handle(request,path) ?? new Response(null,{status:401})
    }})
  }
  const first = start(), second = start()
  const jar = new Map<string,string>()
  const browse = async (server:typeof first,path:string,init:RequestInit = {}) => {
    const response = await fetch(new URL(path,server.url),{...init,headers:{...init.headers,"content-type":"application/json",
      cookie:[...jar].map(([name,value]) => name+"="+value).join("; ")}})
    for (const set of response.headers.getSetCookie()) {
      const [name,value] = set.split(";")[0]!.split("=")
      if (value) jar.set(name!,value)
      else jar.delete(name!)
    }
    return response
  }
  const pin = async (server:typeof first) => (await (await browse(server,"/who")).json() as {pin:string}).pin
  const enter = (server:typeof first) => browse(server,"/api/demo/actors/sam",{method:"POST",body:"{}"})
  try {
    await enter(first)
    const kept = await pin(first)
    await enter(second)
    const other = await pin(second)
    expect(kept).not.toBe("")
    expect(other).not.toBe("")
    expect(await pin(first)).toBe(kept)
    expect((await browse(second,"/api/auth/sign-out",{method:"POST",headers:{"x-norn-session":other},body:"{}"})).status).toBe(200)
    expect([await pin(first),await pin(second)]).toEqual([kept,""])
  } finally { await Promise.all([first.stop(true),second.stop(true)]) }
})
