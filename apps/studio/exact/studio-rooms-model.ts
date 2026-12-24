import * as Schema from "effect/Schema"
import { decodeStrict } from "./studio-schema.ts"

const grant = Schema.optionalKey(Schema.Array(Schema.String).check(Schema.isMaxLength(64)))
const session = Schema.Struct({
  live: Schema.optionalKey(Schema.String),
  topics: Schema.optionalKey(Schema.Struct({
    plan:Schema.String,coverage:Schema.String,roster:Schema.String,evidence:Schema.String,
  })),
  prefix: Schema.String.check(Schema.isPattern(/^[A-Za-z0-9_-]+_$/)),
  grants: Schema.Struct({
    room_spaces:grant, room_memberships:grant, room_writers:grant, room_requests:grant,
    room_desks:grant, room_audience:grant, room_publishers:grant, room_voters:grant,
  }),
})

export function roomSession(value:unknown) {
  return value === undefined ? undefined : decodeStrict(session,value)
}

export const queues = ["inbox","working","snoozed","settled"] as const
export const roomKinds = {
  room:{icon:"people",tone:"sky",short:"Room"},
  helpdesk:{icon:"help",tone:"emerald",short:"Helpdesk"},
  broadcast:{icon:"globe",tone:"violet",short:"News"},
} as const
export type Room = {id:string; title:string; space:string; mode:keyof typeof roomKinds; post:boolean; reply:boolean; desk:boolean; vote:boolean}
export type RoomIndex = {spaces:{id:string;title:string}[]; rooms:Room[]}
export const roomPage = (id:string) => "room--"+id
export const queuePage = (id:string) => "queue--"+id
