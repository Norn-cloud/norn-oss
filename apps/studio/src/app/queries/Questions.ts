import { Command, Query } from "@effect/ui"
import { Effect, Option, Schema } from "effect"

import { Scope } from "#domain/Account"
import { Answer, Declarations, Evaluation, HistoricalAnswer, MOVED_CODES, Question, Refusal, Trace, TraceRead, type Evaluation as EvaluationType, type TraceRead as TraceReadType } from "#domain/Answer"
import { CellError, CellRefused, CellUnavailable, NotServed, Undecodable } from "#domain/Cell"
import { findingsOf } from "#domain/Definition"
import { ObjectProfile, PROFILE_BUDGET, ProfileRead, type ProfileRead as ProfileReadType } from "#domain/Metrics"
import { QuestionCatalog, QuestionVerdict, Recommendations } from "#domain/Question"
import { askAnalytics, cellGetText, cellPostText, documentOf, exactJson, inAnalyticsLane, plainJson, workerExchange, type Exchange } from "#services/CellJson"

const refusalIn = (text: string): Option.Option<Refusal> => Schema.decodeUnknownOption(Refusal)(plainJson(text))

const MessageBody = Schema.Struct({ code: Schema.optionalKey(Schema.String), message: Schema.optionalKey(Schema.String), error: Schema.optionalKey(Schema.String) })

export const evaluationOf = ({ status, text }: Exchange): EvaluationType => {
  if (status === 200) {
    return Option.match(Schema.decodeUnknownOption(Answer)(exactJson(text)), {
      onNone: () => Evaluation.cases.Unanswered.make({ status }),
      onSome: (answer) => Evaluation.cases.Answered.make({ answer }),
    })
  }
  const refusal = refusalIn(text)
  if (status === 422 && Option.isSome(refusal) && refusal.value.code === "question.refused") return Evaluation.cases.NotAQuestion.make({ findings: findingsOf(plainJson(text)) })
  if ((status === 422 || status === 403) && Option.isSome(refusal)) return Evaluation.cases.Refused.make({ refusal: refusal.value })
  if (status === 413 || status === 400) {
    const body: typeof MessageBody.Type = Option.getOrElse(Schema.decodeUnknownOption(MessageBody)(plainJson(text)), () => ({}))
    const message = body.message ?? body.error ?? ""
    return status === 413 ? Evaluation.cases.TooLarge.make({ code: body.code ?? "request.too_large", message }) : Evaluation.cases.BadRequest.make({ message })
  }
  return Evaluation.cases.Unanswered.make({ status })
}

export const AnswersTag = Query.Tag("cell/Answers")

export class RefreshAnswers extends Command.Service<RefreshAnswers>()("cell/RefreshAnswers", {
  invalidates: () => [AnswersTag],
}) {
  static readonly layer = this.toLayer(() => Effect.void)
}

export class EvaluateQuestion extends Query.Service<EvaluateQuestion>()("cell/EvaluateQuestion", {
  args: { scope: Scope, question: Question },
  success: Evaluation,
  staleTime: "30 seconds",
  tags: [AnswersTag],
}) {
  static readonly layer = this.toLayer(({ scope, question }) =>
    inAnalyticsLane(askAnalytics(cellPostText(scope, "/v1/questions:evaluate", { question }))).pipe(
      Effect.map(evaluationOf),
      Effect.catchTag("CellUnavailable", (unavailable) => Effect.succeed(Evaluation.cases.Unanswered.make({ status: unavailable.status }))),
    ),
  )
}

export const traceOf = ({ status, text }: Exchange): TraceReadType => {
  if (status === 200) {
    return Option.match(Schema.decodeUnknownOption(Trace)(exactJson(text)), {
      onNone: () => TraceRead.cases.Unanswered.make({ status }),
      onSome: (trace) => TraceRead.cases.Traced.make({ trace }),
    })
  }
  const refusal = refusalIn(text)
  if (Option.isSome(refusal) && MOVED_CODES.has(refusal.value.code)) return TraceRead.cases.Moved.make({})
  if (status === 403 && Option.isSome(refusal)) return TraceRead.cases.Refused.make({ refusal: refusal.value })
  return TraceRead.cases.Unanswered.make({ status })
}

export class TraceQuestion extends Query.Service<TraceQuestion>()("cell/TraceQuestion", {
  args: { scope: Scope, question: Question, lineageRef: Schema.String, bucket: Schema.String, knownAsOf: Schema.Number, nowMs: Schema.Number },
  success: TraceRead,
  staleTime: "1 minute",
}) {
  static readonly layer = this.toLayer(({ scope, question, lineageRef, bucket, knownAsOf, nowMs }) =>
    inAnalyticsLane(askAnalytics(cellPostText(scope, "/v1/questions:trace", { question, lineageRef, bucket, knownAsOf, nowMs }))).pipe(
      Effect.map(traceOf),
      Effect.catchTag("CellUnavailable", (unavailable) => Effect.succeed(TraceRead.cases.Unanswered.make({ status: unavailable.status }))),
    ),
  )
}

export class GetProfile extends Query.Service<GetProfile>()("analytics/GetProfile", {
  args: { scope: Scope, objectType: Schema.String },
  success: ProfileRead,
  error: CellError,
  staleTime: "1 minute",
  tags: [AnswersTag],
}) {
  static readonly layer = this.toLayer(({ scope, objectType }) =>
    inAnalyticsLane(askAnalytics(cellGetText(scope, `/v1/objects/${encodeURIComponent(objectType)}:profile`)).pipe(Effect.timeoutOption(PROFILE_BUDGET))).pipe(
      Effect.flatMap((found): Effect.Effect<ProfileReadType, CellError> =>
        Option.match(found, {
          onNone: () => Effect.map(Effect.clockWith((clock) => clock.currentTimeMillis), (atMs) => ProfileRead.cases.Late.make({ atMs })),
          onSome: (answer) =>
            documentOf(ObjectProfile, "The profile", true)(answer).pipe(
              Effect.flatMap((profile) => Effect.map(Effect.clockWith((clock) => clock.currentTimeMillis), (atMs) => ProfileRead.cases.Profiled.make({ profile, atMs }))),
            ),
        }),
      ),
    ),
  )
}

export const CellQuestionCatalog = Schema.Struct({
  objectTypes: Schema.Array(Schema.Struct({ name: Schema.String, properties: Schema.Array(Schema.Struct({ id: Schema.String, type: Schema.optionalKey(Schema.NullOr(Schema.Struct({ kind: Schema.optionalKey(Schema.String) }))) })) })),
})
export type CellQuestionCatalog = typeof CellQuestionCatalog.Type

export class GetCellQuestionCatalog extends Query.Service<GetCellQuestionCatalog>()("cell/GetCellQuestionCatalog", {
  args: Scope,
  success: CellQuestionCatalog,
  error: CellError,
  staleTime: "1 minute",
  tags: [AnswersTag],
}) {
  static readonly layer = this.toLayer((scope) => cellGetText(scope, "/v1/questions:catalog").pipe(Effect.flatMap(documentOf(CellQuestionCatalog, "The question catalog", false))))
}

const workerError = (what: string, signIn: string) => ({ status }: Exchange) =>
  status === 401 ? new CellRefused({ status, code: "auth.signed_out", message: signIn }) : status >= 500 ? new CellUnavailable({ status }) : new NotServed({ what })

const workerDocument = <A>(schema: Schema.Decoder<A>, what: string, signIn: string) => (answer: Exchange): Effect.Effect<A, CellError> =>
  answer.status < 200 || answer.status >= 300
    ? Effect.fail(workerError(what, signIn)(answer))
    : Schema.decodeUnknownEffect(schema)(plainJson(answer.text)).pipe(Effect.mapError((issue) => new Undecodable({ what, issue: String(issue) })))

export class GetQuestionCatalog extends Query.Service<GetQuestionCatalog>()("studio/GetQuestionCatalog", {
  args: Schema.NullOr(Scope),
  success: QuestionCatalog,
  error: CellError,
  staleTime: "Infinity",
  tags: [AnswersTag],
}) {
  static readonly layer = this.toLayer((scope) =>
    workerExchange("GET", "/api/questions/catalog", scope).pipe(Effect.flatMap(workerDocument(QuestionCatalog, "The question catalogue", "Sign in to build questions."))),
  )
}

export class CheckQuestion extends Query.Service<CheckQuestion>()("studio/CheckQuestion", {
  args: { scope: Schema.NullOr(Scope), question: Question },
  success: QuestionVerdict,
  error: CellError,
  staleTime: "5 minutes",
  tags: [AnswersTag],
}) {
  static readonly layer = this.toLayer(({ scope, question }) =>
    workerExchange("POST", "/api/questions/check", scope, { question }).pipe(
      Effect.flatMap((answer) =>
        Schema.decodeUnknownEffect(QuestionVerdict)(plainJson(answer.text)).pipe(Effect.mapError(() => (answer.status >= 200 && answer.status < 300 ? new Undecodable({ what: "The checker's verdict", issue: "unreadable" }) : new CellUnavailable({ status: answer.status })))),
      ),
    ),
  )
}

export class CheckerServed extends Query.Service<CheckerServed>()("studio/CheckerServed", {
  success: Schema.Boolean,
  staleTime: "Infinity",
}) {
  static readonly layer = this.toLayer(() =>
    workerExchange("GET", "/api/questions/check", null).pipe(
      Effect.map(({ status }) => status !== 404 && status !== 503),
      Effect.orElseSucceed(() => false),
    ),
  )
}

export class GetRecommendations extends Query.Service<GetRecommendations>()("studio/GetRecommendations", {
  args: Schema.NullOr(Scope),
  success: Recommendations,
  error: CellError,
  staleTime: "1 minute",
  tags: [AnswersTag],
}) {
  static readonly layer = this.toLayer((scope) =>
    workerExchange("GET", "/api/questions/recommendations", scope).pipe(Effect.flatMap(workerDocument(Recommendations, "The question tree", "Sign in to build questions."))),
  )
}

export const RecordedAnswer = Schema.Struct({ question: Question, answer: Answer, declarations: Declarations })
export type RecordedAnswer = typeof RecordedAnswer.Type

export const RecordedRestatement = Schema.Struct({ question: Question, declarations: Declarations, answer: Answer, corrected: Answer, asOf: HistoricalAnswer })
export type RecordedRestatement = typeof RecordedRestatement.Type

const ANSWERS = "../../../../../fixtures/demo/answers/"

const recordingOf = (kind: string): Effect.Effect<unknown, Undecodable> =>
  Effect.tryPromise({
    try: async () => {
      const recordings = import.meta.glob<string>("../../../../../fixtures/demo/answers/*.json", { query: "?raw", import: "default" })
      const names = Object.keys(recordings).filter((path) => {
        if (!path.startsWith(ANSWERS) || !path.endsWith(`.${kind}`)) return false
        const question = path.slice(ANSWERS.length, -kind.length - 1)
        return question !== "" && !question.includes(".")
      })
      const [name] = names
      const load = name === undefined || names.length !== 1 ? undefined : recordings[name]
      if (load === undefined) throw new Error(kind)
      return exactJson(await load())
    },
    catch: () => new Undecodable({ what: "The recording", issue: `no single recorded ${kind}` }),
  })

const recorded = <A>(schema: Schema.Decoder<A>, kind: string): Effect.Effect<A, Undecodable> =>
  recordingOf(kind).pipe(Effect.flatMap((document) => Schema.decodeUnknownEffect(schema)(document).pipe(Effect.mapError((issue) => new Undecodable({ what: "The recording", issue: String(issue) })))))

const declarations = Effect.all({ metrics: recorded(Declarations.fields.metrics, "metrics.json"), objectType: recorded(Declarations.fields.objectType, "object-type.json") })

export class GetRecordedAnswer extends Query.Service<GetRecordedAnswer>()("studio/GetRecordedAnswer", {
  success: RecordedAnswer,
  error: Undecodable,
  staleTime: "Infinity",
}) {
  static readonly layer = this.toLayer(() => Effect.all({ question: recorded(Question, "question.json"), answer: recorded(Answer, "k1.answer.json"), declarations }))
}

export class GetRecordedRestatement extends Query.Service<GetRecordedRestatement>()("studio/GetRecordedRestatement", {
  success: RecordedRestatement,
  error: Undecodable,
  staleTime: "Infinity",
}) {
  static readonly layer = this.toLayer(() =>
    Effect.all({
      question: recorded(Question, "question.json"),
      declarations,
      answer: recorded(Answer, "k1.answer.json"),
      corrected: recorded(Answer, "k2.answer.json"),
      asOf: recorded(HistoricalAnswer, "k1-as-of.answer.json"),
    }),
  )
}
