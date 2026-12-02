import { GetMetrics, RefreshMetrics } from "#queries/Metrics"
import { EvaluateQuestion, GetCellQuestionCatalog, GetProfile, GetRecordedAnswer, GetRecordedRestatement, RefreshAnswers, TraceQuestion } from "#queries/Questions"
import { GetRecordsPreview, RetryRecords } from "#queries/Records"
import { GetWorkspace, RetryWorkspace } from "#queries/Workspace"

export const MetricsLayers = [
  GetWorkspace.layer,
  GetMetrics.layer,
  GetProfile.layer,
  GetRecordedAnswer.layer,
  GetRecordedRestatement.layer,
  EvaluateQuestion.layer,
  TraceQuestion.layer,
  GetCellQuestionCatalog.layer,
  GetRecordsPreview.layer,
  RetryWorkspace.layer,
  RefreshMetrics.layer,
  RefreshAnswers.layer,
  RetryRecords.layer,
] as const
