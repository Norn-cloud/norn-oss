import type { admitInterface } from "../scripts/interface-admission.ts"
import type { Capability, StudioBots } from "./studio-bots.ts"

export const nativeToolLimit = 100

type Tool = ReturnType<typeof admitInterface>["remote"]["tools"][number]
type BoardName = Extract<Tool["name"],`norn_board_${string}`>
const operations = {
  norn_board_read:"read",norn_board_claim:"claim",norn_board_proposal:"proposal",norn_board_wait:"wait",
} as const satisfies Record<BoardName,Capability>

export function boardTool(name:unknown):name is BoardName {
  return typeof name === "string" && Object.hasOwn(operations,name)
}

export type ResolveBoard = (request:Request)=>{bots:StudioBots; installation:string}|undefined

export function boardSession(resolve:ResolveBoard|undefined,request:Request,org:string,env:string,digest:string) {
  const binding = resolve?.(request)
  if (!binding) return
  const {bots,installation} = binding
  const scope = bots.board.scope
  if (scope.orgId !== org || scope.environmentId !== env) throw Error("Wrong board workspace")
  const access = bots.discover(installation)
  if (access.catalogDigest !== digest) throw Error("Stale bot catalog")
  return {
    identity:access.identity,
    allows:(name:BoardName) => access.permissions.includes(operations[name]),
    async call(name:BoardName,args:Record<string,unknown>,confirm:()=>Promise<void>) {
      const {room,thread,after,operation,text} = args
      if (room !== scope.room || typeof thread !== "string") throw Error("Wrong board room")
      const run = bots.dispatch(installation,operations[name])
      if (run.identity !== access.identity) throw Error("Changed board installation")
      if (name === "norn_board_wait" && typeof after === "string") {
        const message = await run.wait(thread,after,request.signal)
        await confirm()
        return {message}
      }
      await confirm()
      request.signal.throwIfAborted()
      if (name === "norn_board_read") return {messages:run.read(thread)}
      if (name === "norn_board_claim") return run.claim(thread)
      if (name === "norn_board_proposal" && typeof operation === "string" && typeof text === "string")
        return run.propose(thread,operation,text)
      throw Error("Invalid board operation")
    },
  }
}

type Page = {catalogDigest:string; tools:({name:string}|Tool)[]; nextCursor?:string; boardTools?:string[]}
type Transport = {
  list(cursor:string|undefined,signal:AbortSignal):Promise<Page>
  call(name:string,args:unknown,catalogDigest:string,signal:AbortSignal):Promise<unknown>
}
type Context = {
  registerTool(tool:Tool & {execute:(args:unknown)=>Promise<unknown>},options:{signal:AbortSignal}):Promise<void>|void
}

export async function registerBoardTools(context:Context,transport:Transport,browserTools:boolean,signal:AbortSignal) {
  if (browserTools !== true || signal.aborted) return
  const registration = new AbortController()
  signal.addEventListener("abort",() => registration.abort(),{once:true})
  const tools:Page["tools"] = []
  try {
    let page = await transport.list(undefined,signal)
    const {catalogDigest,boardTools} = page
    if (!boardTools?.length || !catalogDigest) return
    if (boardTools.length > Object.keys(operations).length || new Set(boardTools).size !== boardTools.length)
      throw Error("Invalid board discovery")
    for (;;) {
      signal.throwIfAborted()
      if (catalogDigest !== page.catalogDigest || !page.tools.length || tools.length + page.tools.length > nativeToolLimit * 2)
        throw Error("Invalid Studio discovery")
      tools.push(...page.tools)
      if (!page.nextCursor) break
      page = await transport.list(page.nextCursor,signal)
    }
    for (const name of boardTools) {
      const matches = tools.filter(tool => tool.name === name)
      const tool = matches[0]
      if (!boardTool(name) || !tool || !("inputSchema" in tool) || matches.length !== 1) throw Error("Ambiguous board tool")
      await context.registerTool({...tool,async execute(args) {
        registration.signal.throwIfAborted()
        const result = await transport.call(name,args,catalogDigest,registration.signal)
        registration.signal.throwIfAborted()
        return result
      }},{signal:registration.signal})
    }
  } catch (error) {
    registration.abort()
    throw error
  }
}
