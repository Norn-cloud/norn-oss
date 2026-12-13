import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const ReplyDecision = Schema.Literals(["pending", "approved", "rejected"])

export const InboundRecord = Norn.interfaceType({
  name: "messaging.InboundRecord",
  title: "Messaging inbound evidence contract",
  version: "0.1.0",
  role: "happening",
  description: "Mapping target interface for inbound Slack/messaging channel evidence.",
  properties: Schema.Struct({
    observation_id: Schema.String,
    source_system: Schema.String,
    source_record: Schema.String,
    issuer: Schema.String,
    source_version: Schema.String,
    digest: Schema.String,
    accepted_at: Schema.Int,
    channel_id: Schema.String,
    message_ts: Schema.String,
    sender_id: Schema.String,
    body_text: Schema.String,
  }),
})

export const InboundEvidence = Norn.type({
  name: "messaging.InboundEvidence",
  title: "Messaging inbound evidence",
  version: "0.1.0",
  role: "happening",
  description: "Immutable observed messaging channel evidence anchored to L1 core.Observation (role: happening).",
  implements: ["core.Observation", InboundRecord],
  properties: Schema.Struct({
    observation_id: Schema.String,
    source_system: Schema.String,
    source_record: Schema.String,
    phenomenon_time: Schema.NullOr(Norn.json()),
    result_time: Schema.NullOr(Schema.Int),
    knowledge_frontier: Schema.NullOr(Schema.Int),
    issuer: Schema.String,
    source_version: Schema.String,
    digest: Schema.String,
    accepted_at: Schema.Int,
    channel_id: Schema.String,
    message_ts: Schema.String,
    sender_id: Schema.String,
    body_text: Schema.String,
  }),
  identity: [{ name: "primary", properties: ["observation_id"] }],
})

export const ApprovalReply = Norn.type({
  name: "messaging.ApprovalReply",
  title: "Messaging approval reply",
  version: "0.1.0",
  role: "thing",
  description: "Signed approval decision received over a messaging channel, anchored to L1 core.Evidence with separation of duties.",
  implements: ["core.Evidence"],
  distinctFrom: [
    {
      target: "gov.Attestation",
      reason: "Records a signed external messaging-channel approval receipt with inbound channel provenance and requester/approver separation rather than an internal governance attestation.",
    },
    {
      target: "gov.PolicyException",
      reason: "Records a signed external messaging-channel approval receipt with inbound channel provenance rather than a time-bounded internal governance policy exception.",
    },
  ],
  properties: Schema.Struct({
    reply_id: Schema.String,
    issuer: Schema.String,
    source_version: Schema.String,
    digest: Schema.String,
    accepted_at: Schema.Int,
    subject_ref: Schema.String,
    channel_id: Schema.String,
    requester_id: Schema.String,
    approver_id: Schema.String,
    decision: ReplyDecision,
    rationale: Schema.NullOr(Schema.String),
  }),
  identity: [{ name: "primary", properties: ["reply_id"] }],
})

export const ApprovalReplySeparationLaw = Norn.law("independent_reply_approver", {
  on: ApprovalReply,
  must: (self) => self.approver_id !== self.requester_id,
  because: "Separation of duties: a messaging approval reply cannot be signed off by the requester.",
})

export const ApprovalReplyIndependentHolds = Norn.example("distinct approver reply holds", {
  of: ApprovalReplySeparationLaw,
  given: {
    reply_id: "rep-1",
    issuer: "slack:T001",
    source_version: "1762084800.000100",
    digest: "sha256:abc123",
    accepted_at: 1762084800,
    subject_ref: "stripe.RefundRequest:rf_001",
    channel_id: "C_FINANCE",
    requester_id: "U_ALICE",
    approver_id: "U_BOB",
    decision: "approved",
    rationale: "Verified invoice match.",
  },
  expect: "holds",
})

export const ApprovalReplySelfViolated = Norn.example("self-approval reply is refused", {
  of: ApprovalReplySeparationLaw,
  given: {
    reply_id: "rep-self",
    issuer: "slack:T001",
    source_version: "1762084801.000100",
    digest: "sha256:def456",
    accepted_at: 1762084801,
    subject_ref: "stripe.RefundRequest:rf_001",
    channel_id: "C_FINANCE",
    requester_id: "U_ALICE",
    approver_id: "U_ALICE",
    decision: "approved",
    rationale: "Approving my own refund.",
  },
  expect: "violated",
})

export const MessagingConnector = Norn.connector({
  id: "messaging.connector",
  title: "Messaging approval channel connector",
  version: "0.1.0",
  auth: {
    kind: "api_key",
    authId: "messaging_bot_token",
    placement: "header",
    name: "Authorization",
    secretRef: "secrets.messaging.bot_token",
    prefix: "Bearer ",
  },
  resources: [
    {
      kind: "cursor",
      resourceId: "channel_history",
      endpoint: "/api/conversations.history",
      cursorParam: "cursor",
      nextCursorPath: "/response_metadata/next_cursor",
      itemsPath: "/messages",
      missingItemsIsEmpty: false,
    },
  ],
  mappings: [
    { kind: "external_id", resourceId: "channel_history", sourcePath: "/ts", targetObjectKind: "messaging.InboundEvidence", externalSource: "slack" },
    { kind: "field", resourceId: "channel_history", sourcePath: "/text", targetObjectKind: "messaging.InboundEvidence", targetField: "body_text" },
  ],
  cursor: { cursorId: "messaging_history_cursor", resourceId: "channel_history", storageKey: "messaging.history.cursor" },
  deadLetterPolicy: { maxFailures: 3, route: "ledger" },
  poll: {
    feeds: [{ resourceId: "channel_history", recordKeyPath: "/ts" }],
  },
  pull: {
    source: "slack",
    pipeline: "norn-messaging-pull/1",
    feeds: [{
      dataset: "ChannelMessage",
      request: { method: "GET", path: "/api/conversations.history", query: { channel: "{{param:channel}}", cursor: "{{cursor}}", oldest: "{{version}}", inclusive: "true", limit: "{{size}}" } },
      itemsPath: "/messages",
      paging: { kind: "token", size: 15, nextCursorPath: "/response_metadata/next_cursor" },
      idPath: "/ts",
      versionPath: "/ts",
      initial: { version: "0", id: null },
      fields: { id: "/ts", issuer: "literal:slack", ts: "/ts", digest: "digest:", accepted_at: "epoch-ms:/ts", channel: "param:channel", user: "/user", text: "/text" },
    }],
  },
})

export const MessagingSource = Norn.sourceSchema({
  id: "messaging.source",
  title: "Messaging channel history observed schema",
  version: "0.1.0",
  source: { system: "slack", instance: "emulate", version: "web-api/1" },
  observedAt: "2026-11-04T00:00:00Z",
  adapter: { name: "norn-messaging-pull", version: "1" },
  rawMetadata: { uri: "registry/packs/messaging-approvals/synthetic.json", sha256: "eaa3682abd75a7e1ad530e4deb9a8d3bb9871d18cb96155217a60894ec3f4ee2" },
  datasets: [{ id: "ChannelMessage", nativeName: "messages", kind: "document" }],
  fields: [
    { dataset: "ChannelMessage", name: "id", ordinal: 0, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "ChannelMessage", name: "issuer", ordinal: 1, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "ChannelMessage", name: "ts", ordinal: 2, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "ChannelMessage", name: "digest", ordinal: 3, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "ChannelMessage", name: "accepted_at", ordinal: 4, nativeType: "integer", typeCandidate: { type: "integer", origin: "declared" }, required: true },
    { dataset: "ChannelMessage", name: "channel", ordinal: 5, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "ChannelMessage", name: "user", ordinal: 6, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
    { dataset: "ChannelMessage", name: "text", ordinal: 7, nativeType: "string", typeCandidate: { type: "string", origin: "declared" }, required: true },
  ],
  constraints: [{ id: "message_pk", kind: "primary_key", dataset: "ChannelMessage", fields: ["id"], origin: "declared" }],
})

const ChannelMessageRow = Schema.Struct({
  id: Schema.String,
  issuer: Schema.String,
  ts: Schema.String,
  digest: Schema.String,
  accepted_at: Schema.Int,
  channel: Schema.String,
  user: Schema.String,
  text: Schema.String,
})

export const MessagingMapping = Norn.mapping({
  id: "messaging.inbound.mapping",
  title: "Messaging channel messages to L1 core.Observation + core.Evidence",
  version: "0.1.0",
  source: MessagingSource,
  sourceContract: { kind: "generic" },
  interfaces: [InboundRecord],
  maps: [
    {
      id: "channel_message",
      source: { dataset: "ChannelMessage" },
      target: { type: InboundEvidence, interface: InboundRecord },
      subject: Norn.expression(ChannelMessageRow, (input) => input.id),
      sourceRecord: Norn.expression(ChannelMessageRow, (input) => input.ts),
      properties: [
        { property: "observation_id", value: Norn.expression(ChannelMessageRow, (input) => input.id) },
        { property: "source_system", value: Norn.expression(ChannelMessageRow, () => "slack") },
        { property: "source_record", value: Norn.expression(ChannelMessageRow, (input) => input.ts) },
        { property: "issuer", value: Norn.expression(ChannelMessageRow, (input) => input.issuer) },
        { property: "source_version", value: Norn.expression(ChannelMessageRow, (input) => input.ts) },
        { property: "digest", value: Norn.expression(ChannelMessageRow, (input) => input.digest) },
        { property: "accepted_at", value: Norn.expression(ChannelMessageRow, (input) => input.accepted_at) },
        { property: "channel_id", value: Norn.expression(ChannelMessageRow, (input) => input.channel) },
        { property: "message_ts", value: Norn.expression(ChannelMessageRow, (input) => input.ts) },
        { property: "sender_id", value: Norn.expression(ChannelMessageRow, (input) => input.user) },
        { property: "body_text", value: Norn.expression(ChannelMessageRow, (input) => input.text) },
      ],
      gaps: [
        { member: "phenomenon_time", reason: "not_in_source", note: "Slack message ts is mapped to source_version and message_ts." },
        { member: "result_time", reason: "derived_elsewhere", note: "Captured as accepted_at on receipt." },
        { member: "knowledge_frontier", reason: "derived_elsewhere", note: "Assigned by the local cell ledger upon commit." },
      ],
    },
  ],
})

const PostPromptInput = Schema.Struct({
  channel_id: Schema.String,
  subject_ref: Schema.String,
  prompt_text: Schema.String,
})

const RecordReplyInput = Schema.Struct({
  reply_id: Schema.String,
  issuer: Schema.String,
  source_version: Schema.String,
  digest: Schema.String,
  accepted_at: Schema.Int,
  subject_ref: Schema.String,
  channel_id: Schema.String,
  requester_id: Schema.String,
  approver_id: Schema.String,
  decision: ReplyDecision,
  rationale: Schema.NullOr(Schema.String),
})

export const PostApprovalPrompt = Norn.action({
  id: "messaging.approval.prompt",
  title: "Post approval prompt via POST /api/chat.postMessage",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: PostPromptInput,
  output: Schema.Struct({ channel_id: Schema.String }),
  preconditions: [
    Norn.expression(
      Schema.Struct({ input: PostPromptInput }),
      (ctx) => ctx.input.channel_id !== "" && ctx.input.prompt_text !== "",
      { root: "context" },
    ),
  ],
  commands: [
    {
      connector: "messaging.connector",
      operation: "create",
      doctype: "ChatPostMessage",
      fields: {
        channel: Norn.expression(Schema.Struct({ input: PostPromptInput }), (ctx) => ctx.input.channel_id, { root: "context" }),
        text: Norn.expression(Schema.Struct({ input: PostPromptInput }), (ctx) => ctx.input.prompt_text, { root: "context" }),
        subject_ref: Norn.expression(Schema.Struct({ input: PostPromptInput }), (ctx) => ctx.input.subject_ref, { root: "context" }),
      },
    },
  ],
  writes: [],
  access: { artifactId: "messaging.access.policy", version: "0.1.0" },
})

export const RecordApprovalReply = Norn.action({
  id: "messaging.approval.reply",
  title: "Record independent messaging approval reply",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: RecordReplyInput,
  output: Schema.Struct({ reply_id: Schema.String }),
  preconditions: [
    Norn.expression(
      Schema.Struct({ input: RecordReplyInput }),
      (ctx) => ctx.input.approver_id !== ctx.input.requester_id,
      { root: "context" },
    ),
  ],
  writes: [{ type: ApprovalReply, change: "created" }],
  effect: { kind: "upsert_input_object", type: ApprovalReply, objectIdField: "reply_id", writeMode: { kind: "create_only" } },
  access: { artifactId: "messaging.access.policy", version: "0.1.0" },
})

export const MessagingAccess = Norn.access({
  id: "messaging.access",
  title: "Messaging approval channel authorization policy",
  version: "0.1.0",
  rules: [
    {
      ruleId: "approval_channel_steward",
      actions: ["norn.read", PostApprovalPrompt, RecordApprovalReply],
      resourceType: ApprovalReply,
      scope: { dimensions: ["org", "environment"] },
      allOf: [{ role: { anyOf: ["Approver", "OpsReviewer", "admin", "owner"] } }],
    },
  ],
})
