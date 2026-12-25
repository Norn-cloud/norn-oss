import { Norn, T } from "@norn/authoring/v2"

export const rooms = Norn.domain({
  namespace: "rooms", version: "1.0.0", scope: ["org", "environment"], access: "rooms.access",
})

const key = T.text({ maxBytes: 128 })
const label = T.text({ maxBytes: 256 })
const mode = T.enum(["room", "helpdesk", "broadcast"])
const attention = T.enum(["inbox", "working", "snoozed", "settled"])
const until = T.option(T.instant())

export const Space = Norn.object(rooms, {
  name: "Space", implements: ["canon.Catalog"], unique: [["space_id"]],
  properties: { space_id: key, id: key, code: key, label },
})

export const Room = Norn.object(rooms, {
  name: "Room", implements: ["canon.Catalog"], unique: [["room_id"]],
  links: { space: T.link(Space, "one") },
  properties: { room_id: key, space_id: key, id: key, code: key, label, mode },
})

export const WorkThread = Norn.object(rooms, {
  name: "WorkThread", implements: ["core.Process"], unique: [["thread_id"]],
  links: { room: T.link(Room, "one") },
  properties: {
    thread_id: key, room_id: key, mode, requester_id: key, title: label, updated_at: T.instant(),
    attention, snooze_until: until, important_pin: T.bool(),
  },
})

export const ThreadEntry = Norn.object(rooms, {
  name: "ThreadEntry", implements: ["core.Process"],
  links: { thread: T.link(WorkThread, "one") },
  properties: {
    thread_id: key, room_id: key, mode, requester_id: key, author_id: key, posted_at: T.instant(),
    body: T.text({ maxBytes: 4096 }),
  },
})

export const TriageState = Norn.object(rooms, {
  name: "TriageState", implements: ["core.Process"], unique: [["thread_id", "reader_id"]],
  links: { thread: T.link(WorkThread, "one") },
  properties: {
    thread_id: key, room_id: key, mode, requester_id: key, reader_id: key,
    attention, snooze_until: until, important_pin: T.bool(),
  },
})

export const Vote = Norn.object(rooms, {
  name: "Vote", implements: ["core.Process"], unique: [["thread_id", "reader_id"]],
  links: { thread: T.link(WorkThread, "one") },
  properties: { thread_id: key, room_id: key, reader_id: key, support: T.bool() },
})

export const createSpace = Norn.action(rooms, {
  id: "create_space", produces: { space: Space }, input: { id: key, title: label },
  decide: ctx => ({ write: { space: { space_id: ctx.input.id, id: ctx.input.id, code: ctx.input.id, label: ctx.input.title } } }),
})

export const createRoom = Norn.action(rooms, {
  id: "create_room", pins: { space: Space }, produces: { room: Room }, input: { id: key, title: label, mode },
  decide: ctx => ({ write: { room: {
    room_id: ctx.input.id, space: ctx.space, space_id: ctx.space.space_id, mode: ctx.input.mode, id: ctx.input.id, code: ctx.input.id, label: ctx.input.title,
  } } }),
})

export const post = Norn.action(rooms, {
  id: "post", pins: { room: Room }, produces: { thread: WorkThread }, input: { id: key, title: label },
  decide: ctx => ({ write: { thread: {
    thread_id: ctx.input.id, room: ctx.room, room_id: ctx.room.room_id, mode: ctx.room.mode,
    requester_id: ctx.actor.id, title: ctx.input.title, updated_at: ctx.now,
    attention: "inbox", snooze_until: null, important_pin: false,
  } } }),
})

export const reply = Norn.action(rooms, {
  id: "reply", pins: { thread: WorkThread }, produces: { entry: ThreadEntry }, input: { body: ThreadEntry.properties.body },
  decide: ctx => ({ write: {
    thread: { updated_at: ctx.now },
    entry: {
      thread: ctx.thread, thread_id: ctx.thread.thread_id, room_id: ctx.thread.room_id, mode: ctx.thread.mode,
      requester_id: ctx.thread.requester_id, author_id: ctx.actor.id, body: ctx.input.body, posted_at: ctx.now,
    },
  } }),
})

export const vote = Norn.action(rooms, {
  id: "vote", pins: { thread: WorkThread }, produces: { vote: Vote }, input: { support: T.bool() },
  decide: ctx => ({ write: { vote: {
    thread: ctx.thread, thread_id: ctx.thread.thread_id, room_id: ctx.thread.room_id,
    reader_id: ctx.actor.id, support: ctx.input.support,
  } } }),
})

const triage = { attention, snooze_until: until, important_pin: T.bool() }

export const queue = Norn.action(rooms, {
  id: "queue", pins: { thread: WorkThread }, input: triage,
  decide: ctx => ({ write: { thread: {
    attention: ctx.input.attention, snooze_until: ctx.input.snooze_until, important_pin: ctx.input.important_pin, updated_at: ctx.now,
  } } }),
})

export const mark = Norn.action(rooms, {
  id: "mark", pins: { thread: WorkThread }, produces: { state: TriageState }, input: triage,
  decide: ctx => ({ write: { state: {
    thread: ctx.thread, thread_id: ctx.thread.thread_id, room_id: ctx.thread.room_id, mode: ctx.thread.mode,
    requester_id: ctx.thread.requester_id, reader_id: ctx.actor.id,
    attention: ctx.input.attention, snooze_until: ctx.input.snooze_until, important_pin: ctx.input.important_pin,
  } } }),
})

export const change = Norn.action(rooms, {
  id: "change", pins: { state: TriageState }, input: triage,
  decide: ctx => ({ write: { state: {
    attention: ctx.input.attention, snooze_until: ctx.input.snooze_until, important_pin: ctx.input.important_pin,
  } } }),
})

const member = { principal: "room_memberships", match: "in" } as const
const desk = { principal: "room_desks", match: "in" } as const
const requester = { principal: "room_requests", match: "in" } as const
const audience = { principal: "room_audience", match: "in" } as const
const publisher = { principal: "room_publishers", match: "in" } as const
const reader = { principal: "subject_id" }

export const access = Norn.access(rooms, {
  id: "access",
  grants: { room_creator: [createSpace] },
  abac: { rules: [
    { roles: ["room_spaces"], reads: Space, resource: { space_id: { principal: "room_spaces", match: "in" } } },
    { roles: ["room_steward"], reads: Space, actions: [createRoom], resource: { space_id: { principal: "room_spaces", match: "in" } } },
    { roles: ["room_memberships"], reads: Room, resource: { mode: "room", room_id: member } },
    { roles: ["room_writers"], reads: Room, actions: [post], resource: { mode: "room", room_id: { principal: "room_writers", match: "in" } } },
    { roles: ["room_requests"], reads: Room, actions: [post], resource: { mode: "helpdesk", room_id: requester } },
    { roles: ["room_desks"], reads: Room, resource: { mode: "helpdesk", room_id: desk } },
    { roles: ["room_audience"], reads: Room, resource: { mode: "broadcast", room_id: audience } },
    { roles: ["room_publishers"], reads: Room, actions: [post], resource: { mode: "broadcast", room_id: publisher } },
    { roles: ["room_memberships"], reads: WorkThread, actions: [mark], resource: { mode: "room", room_id: member } },
    { roles: ["room_writers"], reads: WorkThread, actions: [reply], resource: { mode: "room", room_id: { principal: "room_writers", match: "in" } } },
    { roles: ["room_requests"], reads: WorkThread, actions: [mark, reply], resource: { mode: "helpdesk", room_id: requester, requester_id: reader } },
    { roles: ["room_desks"], reads: WorkThread, actions: [mark, reply, queue], resource: { mode: "helpdesk", room_id: desk } },
    { roles: ["room_audience"], reads: WorkThread, actions: [mark], resource: { mode: "broadcast", room_id: audience } },
    { roles: ["room_publishers"], reads: WorkThread, actions: [reply, mark], resource: { mode: "broadcast", room_id: publisher } },
    { roles: ["room_voters"], reads: WorkThread, actions: [vote], resource: { mode: "broadcast", room_id: { principal: "room_voters", match: "in" } } },
    { roles: ["room_memberships"], reads: ThreadEntry, resource: { mode: "room", room_id: member } },
    { roles: ["room_requests"], reads: ThreadEntry, resource: { mode: "helpdesk", room_id: requester, requester_id: reader } },
    { roles: ["room_desks"], reads: ThreadEntry, resource: { mode: "helpdesk", room_id: desk } },
    { roles: ["room_audience"], reads: ThreadEntry, resource: { mode: "broadcast", room_id: audience } },
    { roles: ["room_publishers"], reads: ThreadEntry, resource: { mode: "broadcast", room_id: publisher } },
    { roles: ["room_memberships"], reads: TriageState, actions: [change], resource: { mode: "room", room_id: member, reader_id: reader } },
    { roles: ["room_requests"], reads: TriageState, actions: [change], resource: { mode: "helpdesk", room_id: requester, requester_id: reader, reader_id: reader } },
    { roles: ["room_desks"], reads: TriageState, actions: [change], resource: { mode: "helpdesk", room_id: desk, reader_id: reader } },
    { roles: ["room_audience"], reads: TriageState, actions: [change], resource: { mode: "broadcast", room_id: audience, reader_id: reader } },
    { roles: ["room_publishers"], reads: TriageState, actions: [change], resource: { mode: "broadcast", room_id: publisher, reader_id: reader } },
    { roles: ["room_audience"], reads: Vote, resource: { room_id: audience, reader_id: reader } },
  ] },
})
