import * as Schema from "effect/Schema"
import { decodeStrict } from "../exact/studio-schema.ts"
import { RoomDirectory } from "./studio-rooms-host.ts"
import { studioMembers } from "./studio-project.ts"

const people = Schema.Array(Schema.String)
const Directory = Schema.Struct({
  users:Schema.Array(Schema.Struct({
    id:Schema.String, name:Schema.String,
    workspaceRoles:Schema.optional(Schema.Record(Schema.String,Schema.Never)),
  })).check(Schema.isMinLength(1)),
  workspaces:Schema.Array(Schema.Struct({
    id:Schema.String, name:Schema.String, environmentId:Schema.String, practice:Schema.Boolean,
    rooms:Schema.optionalKey(RoomDirectory),
    apps:Schema.optional(Schema.Array(Schema.Never)),
    studio:Schema.Struct({members:people,authors:people,publishers:people,managers:people}),
  })).check(Schema.isMinLength(1),Schema.isMaxLength(12)),
})

export function hostedDirectory(input:unknown) {
  let directory
  try { directory=decodeStrict(Directory,input) }
  catch { throw Error("Provide an account directory with Studio access. Configure apps and company duties in Studio.") }
  const users=directory.users.map(({id,name})=>({id,name,workspaceRoles:{}}))
  const workspaces=directory.workspaces.map(({id,name,environmentId,practice,studio,rooms})=>{
    studioMembers(studio,users)
    return {id,name,environmentId,practice,studio,...(rooms ? {rooms} : {}),sourcePaths:{},apps:[] as string[]}
  })
  return {users,workspaces}
}
