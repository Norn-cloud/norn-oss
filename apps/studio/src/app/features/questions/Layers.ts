import { GetMetrics } from "#queries/Metrics"
import { CheckQuestion, CheckerServed, EvaluateQuestion, GetCellQuestionCatalog, GetQuestionCatalog, RefreshAnswers, TraceQuestion } from "#queries/Questions"

export const QuestionLayers = [
  GetQuestionCatalog.layer,
  CheckQuestion.layer,
  CheckerServed.layer,
  GetMetrics.layer,
  EvaluateQuestion.layer,
  TraceQuestion.layer,
  GetCellQuestionCatalog.layer,
  RefreshAnswers.layer,
] as const
