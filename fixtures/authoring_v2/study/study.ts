import { E, Norn, T } from "@norn/authoring/v2"

export const learning = Norn.domain({
  namespace: "learning",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "learning.policy",
})

export const Course = Norn.object(learning, {
  name: "Course",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 128 }),
    code: T.text({ maxBytes: 64 }),
    label: T.text({ maxBytes: 160 }),
    rank: T.int({ lo: 1, hi: 10000 }),
  },
  unique: [["code"]],
})

export const Prerequisite = Norn.object(learning, {
  name: "Prerequisite",
  implements: ["canon.Catalog"],
  properties: {
    id: T.text({ maxBytes: 128 }),
    code: T.text({ maxBytes: 128 }),
    label: T.text({ maxBytes: 240 }),
  },
  links: {
    course: T.link(Course, "one"),
    requires: T.link(Course, "one"),
  },
  unique: [["code"]],
})

// Every prerequisite edge strictly decreases rank. A directed cycle would
// require rank to decrease and return to its starting value, so it is refused.
export const PrerequisiteOrder = Norn.law(learning, {
  id: "prerequisite_order",
  on: Prerequisite,
  invariant: (edge) => E.gt(edge.course.rank, edge.requires.rank),
})

export const StudyAttempt = Norn.object(learning, {
  name: "StudyAttempt",
  implements: ["education.Assessment"],
  properties: {
    learner_id: T.text({ maxBytes: 256 }),
    course_code: T.text({ maxBytes: 64 }),
    scheduled_on: T.date(),
    attempt_no: T.int({ lo: 1, hi: 1000 }),
    score: T.int({ lo: 0, hi: 100 }),
  },
  links: { course: T.link(Course, "one") },
  unique: [["learner_id", "course_code", "attempt_no"]],
  lifecycle: { states: ["open", "submitted", "corrected"], initial: "open" },
})

export const AttemptAlreadySubmitted = Norn.refusal(learning, {
  code: "attempt_already_submitted",
  status: "conflict",
})

export const AttemptNotSubmitted = Norn.refusal(learning, {
  code: "attempt_not_submitted",
  status: "precondition",
})

export const addPrerequisite = Norn.action(learning, {
  id: "add_prerequisite",
  produces: { edge: Prerequisite },
  pins: { course: Course, requires: Course },
  input: {
    code: T.text({ maxBytes: 128 }),
    label: T.text({ maxBytes: 240 }),
  },
  decide: (ctx) => ({
    write: {
      edge: {
        id: ctx.input.code,
        code: ctx.input.code,
        label: ctx.input.label,
        course: ctx.course,
        requires: ctx.requires,
      },
    },
  }),
})

export const createAttempt = Norn.action(learning, {
  id: "create_attempt",
  produces: { attempt: StudyAttempt },
  pins: { course: Course },
  input: { attempt_no: StudyAttempt.properties.attempt_no, scheduled_on: T.date() },
  decide: (ctx) => ({
    write: {
      attempt: {
        learner_id: ctx.actor.id,
        course_code: ctx.course.code,
        attempt_no: ctx.input.attempt_no,
        scheduled_on: ctx.input.scheduled_on,
        score: 0,
        course: ctx.course,
        status: "open",
      },
    },
  }),
})

export const submitAttempt = Norn.action(learning, {
  id: "submit_attempt",
  pins: { attempt: StudyAttempt },
  input: { score: StudyAttempt.properties.score },
  refusal: [AttemptAlreadySubmitted],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.attempt.status !== "open", AttemptAlreadySubmitted)],
    write: { attempt: { score: ctx.input.score, status: "submitted" } },
  }),
})

export const correctAttempt = Norn.action(learning, {
  id: "correct_attempt",
  pins: { attempt: StudyAttempt },
  input: { score: StudyAttempt.properties.score },
  refusal: [AttemptNotSubmitted],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.attempt.status !== "submitted", AttemptNotSubmitted)],
    write: { attempt: { score: ctx.input.score, status: "corrected" } },
  }),
})

export const policy = Norn.access(learning, {
  id: "policy",
  grants: {
    instructor: [addPrerequisite, submitAttempt, correctAttempt],
    learner: [createAttempt],
  },
})
