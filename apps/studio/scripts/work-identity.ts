import { sign } from "node:crypto"
import * as Schema from "effect/Schema"
import { workspaceProjection, type StudioService, type StudioSession } from "./studio-session.ts"
import { businessDay } from "../exact/work-items.ts"
import { sessionBinding, type WorkClock } from "../exact/studio-schema.ts"

export function userSubject(id: string) {
  if (!/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(id) || id.includes("..")) throw Error("Invalid Work member")
  const kind = "user"
  return { kind, sub:id, principal:kind + ":" + id }
}

export function businessClock(timezone:string, wallTime = Date.now()):WorkClock {
  const now = new Date(Math.max(wallTime, Date.UTC(2026,0,1)))
  const date = businessDay(timezone, now)
  return { date, timezone, asOf:now.toISOString() }
}

type Person = {id:string; name:string}

export type WorkClaims = {
  iss:string; aud:string; sub:string; iat:number; exp:number
  norn:{ kind:string; org:string; env:string; role:"member" | "admin"; amr:string; domainRoles:string[] }
}
export type MemberClaims = WorkClaims & { norn:{ role:"member" } }

type SessionTicket = {
  iss:string; aud:string; sub:string; iat:number; exp:number
  organizationId:string; environmentId:string; revision:string; subjects:string[]
}

export function workToken(privateKey:string, claims:WorkClaims | SessionTicket) {
  const part = (value:object) => Buffer.from(JSON.stringify(value)).toString("base64url")
  const value = part({alg:"RS256",typ:"JWT",kid:"local-studio"}) + "." + part(claims)
  return value + "." + sign("RSA-SHA256",Buffer.from(value),privateKey).toString("base64url")
}

const SelectedMembers = Schema.Struct({
  user:Schema.Struct({id:Schema.String}),
  organization:Schema.Struct({id:Schema.String,role:Schema.String}),
  environmentId:Schema.String,
  sessionBinding:Schema.Struct({revision:Schema.String}),
  activeCandidates:Schema.Array(Schema.Boolean).check(Schema.isMaxLength(99)),
})

export async function confirmedMembers(
  service:StudioService,
  request:Request,
  session:StudioSession,
  people:readonly Person[],
  privateKey:string,
):Promise<readonly Person[] | undefined> {
  if (!people.length) return []
  const {origin, dispatch = fetch} = service
  const {organization,environmentId,accountRevision} = session
  const cookie = request.headers.get("cookie")
  if (!cookie || !accountRevision || !organization || !environmentId || people.length > 99) return
  const projection = workspaceProjection(request)
  if (session.selection !== projection.selection) return
  const subjects = people.map(person => userSubject(person.id).sub)
  if (new Set(subjects).size !== people.length) return
  const now = Math.floor(Date.now()/1000)
  const ticket = workToken(privateKey,{
    iss:origin + "/work", aud:origin + "/api/me", sub:session.user.id, iat:now, exp:now+15,
    organizationId:organization.id, environmentId, revision:accountRevision, subjects,
  })
  const response = await dispatch(new Request(origin + "/api/me",{
    headers:{cookie,accept:"application/json",...projection.headers,"x-norn-session-candidates":ticket},
    redirect:"error",cache:"no-store",signal:AbortSignal.timeout(5000),
  }))
  if (response.status !== 200 || response.redirected) return
  const profile:unknown = await response.json()
  if (!projection.matches(profile)) return
  const selected = Schema.decodeUnknownSync(SelectedMembers)(profile)
  if (session.selection && sessionBinding(profile)?.authMethod !== session.amr) return
  if (selected.user.id !== session.user.id || selected.organization.id !== organization.id ||
      selected.organization.role !== organization.role || selected.environmentId !== environmentId ||
      selected.sessionBinding.revision !== accountRevision || selected.activeCandidates.length !== subjects.length) return
  return people.filter((_,index) => selected.activeCandidates[index])
}

const Assignment = Schema.Struct({input:Schema.Struct({assigned_cashier_id:Schema.String})})
export function selectedCashier(bytes:Uint8Array | undefined) {
  if (!bytes) return
  try {
    const body = JSON.parse(new TextDecoder("utf-8",{fatal:true}).decode(bytes))
    return Schema.decodeUnknownSync(Assignment)(body).input.assigned_cashier_id
  } catch { return }
}
