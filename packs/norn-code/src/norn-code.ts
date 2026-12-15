import { E, Norn, T } from "@norn/authoring/v2"

export const code = Norn.domain({
  namespace: "code",
  version: "1.0.0",
  scope: ["org", "environment"],
  access: "code.governance",
})

export const Repository = Norn.object(code, {
  name: "Repository",
  implements: ["source.Synced"],
  properties: {
    id: T.text({ maxBytes: 128 }),
    slug: T.text({ maxBytes: 128 }),
    default_branch: T.text({ maxBytes: 128 }),
    archived: T.bool(),
    created_by: T.text({ maxBytes: 256 }),
  },
  unique: [["id"], ["slug"]],
})

export const BranchRule = Norn.object(code, {
  name: "BranchRule",
  implements: ["source.Synced"],
  properties: {
    id: T.text({ maxBytes: 128 }),
    repo_id: T.text({ maxBytes: 128 }),
    ref_name: T.text({ maxBytes: 256 }),
    require_pr: T.bool(),
    require_checks: T.bool(),
    require_independent_review: T.bool(),
    allow_force_push: T.bool(),
    created_by: T.text({ maxBytes: 256 }),
  },
  links: {
    repo: T.link(Repository, "one"),
  },
  lifecycle: {
    states: ["active", "locked"],
    initial: "active",
    endings: { active: "resting" },
  },
  unique: [["id"], ["repo_id", "ref_name"]],
})

export const PullRequest = Norn.object(code, {
  name: "PullRequest",
  implements: ["core.Process"],
  properties: {
    id: T.text({ maxBytes: 128 }),
    target_ref: T.text({ maxBytes: 256 }),
    source_ref: T.text({ maxBytes: 256 }),
    head_sha: T.text({ maxBytes: 64 }),
    base_sha: T.text({ maxBytes: 64 }),
    author_id: T.text({ maxBytes: 256 }),
    approved_by: T.option(T.text({ maxBytes: 256 })),
    checks_passed: T.bool(),
    checks_failed: T.bool(),
    review_cycle: T.int({ lo: 1, hi: 100000 }),
  },
  links: {
    repo: T.link(Repository, "one"),
  },
  lifecycle: {
    states: ["draft", "open", "approved", "merged", "closed"],
    initial: "draft",
    endings: {
      merged: "completed",
      closed: "cancelled",
    },
  },
  unique: [["id"]],
  invariants: {
    merged_requires_checks_and_independent_approval: (pr) =>
      E.or(
        pr.status !== "merged",
        E.and(
          E.and(pr.checks_passed, E.not(pr.checks_failed)),
          E.and(
            E.isSome(pr.approved_by),
            E.ne(E.orElse(pr.approved_by, pr.author_id), pr.author_id),
          ),
        ),
      ),
  },
})

export const Review = Norn.object(code, {
  name: "Review",
  implements: ["core.Process"],
  properties: {
    id: T.text({ maxBytes: 128 }),
    reviewer_id: T.text({ maxBytes: 256 }),
    head_sha: T.text({ maxBytes: 64 }),
    verdict: T.enum(["approved", "changes_requested", "commented"]),
    review_cycle: T.int({ lo: 1, hi: 100000 }),
  },
  links: {
    pull_request: T.link(PullRequest, "one"),
  },
  unique: [["id"]],
})

export const StatusCheck = Norn.object(code, {
  name: "StatusCheck",
  implements: ["core.Process"],
  properties: {
    id: T.text({ maxBytes: 128 }),
    check_name: T.text({ maxBytes: 128 }),
    head_sha: T.text({ maxBytes: 64 }),
    review_cycle: T.int({ lo: 1, hi: 100000 }),
    conclusion: T.enum(["pending", "passed", "failed"]),
  },
  links: {
    pull_request: T.link(PullRequest, "one"),
  },
  unique: [["id"]],
})

export const PushReceipt = Norn.object(code, {
  name: "PushReceipt",
  implements: ["core.Process"],
  properties: {
    id: T.text({ maxBytes: 128 }),
    ref_name: T.text({ maxBytes: 256 }),
    old_oid: T.text({ maxBytes: 64 }),
    new_oid: T.text({ maxBytes: 64 }),
    actor_id: T.text({ maxBytes: 256 }),
    pull_request_id: T.option(T.text({ maxBytes: 128 })),
    verdict: T.enum(["allowed", "refused"]),
    reason: T.text({ maxBytes: 512 }),
  },
  links: {
    repo: T.link(Repository, "one"),
  },
  unique: [["id"]],
})

export const approvedRequiresIndependentApprover = Norn.law(code, {
  id: "approved_requires_independent_approver",
  on: PullRequest,
  invariant: (pr) =>
    E.or(
      pr.status !== "approved",
      E.and(
        E.isSome(pr.approved_by),
        E.ne(E.orElse(pr.approved_by, pr.author_id), pr.author_id),
      ),
    ),
})

export const RepositoryArchived = Norn.refusal(code, { code: "repository_archived", status: "conflict" })
export const RepositoryMismatch = Norn.refusal(code, { code: "repository_mismatch", status: "precondition" })
export const BranchLocked = Norn.refusal(code, { code: "branch_locked", status: "conflict" })
export const BranchAlreadyLocked = Norn.refusal(code, { code: "branch_already_locked", status: "conflict" })
export const BranchNotLocked = Norn.refusal(code, { code: "branch_not_locked", status: "conflict" })
export const BranchRuleMismatch = Norn.refusal(code, { code: "branch_rule_mismatch", status: "precondition" })
export const PullRequestNotDraft = Norn.refusal(code, { code: "pull_request_not_draft", status: "conflict" })
export const PullRequestNotOpen = Norn.refusal(code, { code: "pull_request_not_open", status: "conflict" })
export const PullRequestNotEditable = Norn.refusal(code, { code: "pull_request_not_editable", status: "conflict" })
export const PullRequestNotApproved = Norn.refusal(code, { code: "pull_request_not_approved", status: "precondition" })
export const PullRequestNotMerged = Norn.refusal(code, { code: "pull_request_not_merged", status: "precondition" })
export const PullRequestRequired = Norn.refusal(code, { code: "pull_request_required", status: "precondition" })
export const PullRequestClosed = Norn.refusal(code, { code: "pull_request_closed", status: "conflict" })
export const PullRequestFinalized = Norn.refusal(code, { code: "pull_request_finalized", status: "conflict" })
export const PullRequestMismatch = Norn.refusal(code, { code: "pull_request_mismatch", status: "precondition" })
export const ChecksRequired = Norn.refusal(code, { code: "checks_required", status: "precondition" })
export const ChecksFailed = Norn.refusal(code, { code: "checks_failed", status: "conflict" })
export const NotPullRequestAuthor = Norn.refusal(code, {
  code: "not_pull_request_author",
  status: "permission",
})
export const IndependentReviewRequired = Norn.refusal(code, {
  code: "independent_review_required",
  status: "precondition",
})
export const HeadShaMismatch = Norn.refusal(code, { code: "head_sha_mismatch", status: "conflict" })
export const StaleReviewCycle = Norn.refusal(code, { code: "stale_review_cycle", status: "conflict" })
export const ReviewCycleExhausted = Norn.refusal(code, { code: "review_cycle_exhausted", status: "limit" })
export const SelfApproval = Norn.refusal(code, { code: "self_approval", status: "permission" })
export const SelfMerge = Norn.refusal(code, { code: "self_merge", status: "permission" })
export const SelfUnlock = Norn.refusal(code, { code: "self_unlock", status: "permission" })
export const ForcePushDenied = Norn.refusal(code, { code: "force_push_denied", status: "permission" })
export const SameBranchRef = Norn.refusal(code, { code: "same_branch_ref", status: "invalid" })

export const registerRepository = Norn.action(code, {
  id: "register_repository",
  produces: { repo: Repository },
  input: {
    id: Repository.properties.id,
    slug: Repository.properties.slug,
    default_branch: Repository.properties.default_branch,
  },
  decide: (ctx) => ({
    write: {
      repo: {
        id: ctx.input.id,
        slug: ctx.input.slug,
        default_branch: ctx.input.default_branch,
        archived: false,
        created_by: ctx.actor.id,
      },
    },
  }),
})

export const configureBranchRule = Norn.action(code, {
  id: "configure_branch_rule",
  pins: { repo: Repository },
  produces: { rule: BranchRule },
  input: {
    id: BranchRule.properties.id,
    ref_name: BranchRule.properties.ref_name,
    require_pr: BranchRule.properties.require_pr,
    require_checks: BranchRule.properties.require_checks,
    require_independent_review: BranchRule.properties.require_independent_review,
    allow_force_push: BranchRule.properties.allow_force_push,
  },
  refusal: [RepositoryArchived, PullRequestRequired],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.repo.archived, RepositoryArchived),
      Norn.refuseIf(
        !ctx.input.require_pr && (ctx.input.require_checks || ctx.input.require_independent_review),
        PullRequestRequired,
      ),
    ],
    write: {
      rule: {
        id: ctx.input.id,
        repo_id: ctx.repo.id,
        repo: ctx.repo,
        ref_name: ctx.input.ref_name,
        require_pr: ctx.input.require_pr,
        require_checks: ctx.input.require_checks,
        require_independent_review: ctx.input.require_independent_review,
        allow_force_push: ctx.input.allow_force_push,
        created_by: ctx.actor.id,
        status: "active",
      },
    },
  }),
})

export const openPullRequest = Norn.action(code, {
  id: "open_pull_request",
  pins: { repo: Repository },
  produces: { pr: PullRequest },
  input: {
    id: PullRequest.properties.id,
    target_ref: PullRequest.properties.target_ref,
    source_ref: PullRequest.properties.source_ref,
    head_sha: PullRequest.properties.head_sha,
    base_sha: PullRequest.properties.base_sha,
  },
  refusal: [RepositoryArchived, SameBranchRef],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.repo.archived, RepositoryArchived),
      Norn.refuseIf(ctx.input.source_ref === ctx.input.target_ref, SameBranchRef),
    ],
    write: {
      pr: {
        id: ctx.input.id,
        repo: ctx.repo,
        target_ref: ctx.input.target_ref,
        source_ref: ctx.input.source_ref,
        head_sha: ctx.input.head_sha,
        base_sha: ctx.input.base_sha,
        author_id: ctx.actor.id,
        approved_by: null,
        checks_passed: false,
        checks_failed: false,
        review_cycle: 1,
        status: "draft",
      },
    },
  }),
})

export const markPullRequestReady = Norn.action(code, {
  id: "mark_pull_request_ready",
  pins: { pr: PullRequest },
  refusal: [PullRequestNotDraft, NotPullRequestAuthor],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.pr.status !== "draft", PullRequestNotDraft),
      Norn.refuseIf(ctx.actor.id !== ctx.pr.author_id, NotPullRequestAuthor),
    ],
    write: {
      pr: {
        status: "open",
      },
    },
  }),
})

export const convertPullRequestToDraft = Norn.action(code, {
  id: "convert_pull_request_to_draft",
  pins: { pr: PullRequest },
  refusal: [PullRequestNotOpen, NotPullRequestAuthor],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.pr.status !== "open", PullRequestNotOpen),
      Norn.refuseIf(ctx.actor.id !== ctx.pr.author_id, NotPullRequestAuthor),
    ],
    write: {
      pr: {
        status: "draft",
      },
    },
  }),
})

export const updatePullRequestHead = Norn.action(code, {
  id: "update_pull_request_head",
  pins: { pr: PullRequest },
  input: {
    head_sha: PullRequest.properties.head_sha,
  },
  refusal: [PullRequestNotEditable, NotPullRequestAuthor, ReviewCycleExhausted],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.pr.status !== "draft" && ctx.pr.status !== "open", PullRequestNotEditable),
      Norn.refuseIf(ctx.actor.id !== ctx.pr.author_id, NotPullRequestAuthor),
      Norn.refuseIf(ctx.pr.review_cycle >= 100000, ReviewCycleExhausted),
    ],
    write: {
      pr: {
        head_sha: ctx.input.head_sha,
        checks_passed: false,
        checks_failed: false,
        review_cycle: ctx.pr.review_cycle + 1,
      },
    },
  }),
})

export const submitReview = Norn.action(code, {
  id: "submit_review",
  pins: { pr: PullRequest },
  produces: { review: Review },
  input: {
    review_id: Review.properties.id,
    head_sha: Review.properties.head_sha,
    verdict: Review.properties.verdict,
  },
  refusal: [PullRequestNotOpen, HeadShaMismatch, SelfApproval],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.pr.status !== "open", PullRequestNotOpen),
      Norn.refuseIf(ctx.input.head_sha !== ctx.pr.head_sha, HeadShaMismatch),
      Norn.refuseIf(ctx.input.verdict === "approved" && ctx.actor.id === ctx.pr.author_id, SelfApproval),
    ],
    write: {
      review: {
        id: ctx.input.review_id,
        pull_request: ctx.pr,
        reviewer_id: ctx.actor.id,
        head_sha: ctx.input.head_sha,
        verdict: ctx.input.verdict,
        review_cycle: ctx.pr.review_cycle,
      },
    },
  }),
})

export const recordCheck = Norn.action(code, {
  id: "record_check",
  pins: { pr: PullRequest },
  produces: { check: StatusCheck },
  input: {
    check_id: StatusCheck.properties.id,
    check_name: StatusCheck.properties.check_name,
    head_sha: StatusCheck.properties.head_sha,
    review_cycle: PullRequest.properties.review_cycle,
    conclusion: StatusCheck.properties.conclusion,
  },
  refusal: [PullRequestFinalized, HeadShaMismatch, StaleReviewCycle],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.pr.status === "merged" || ctx.pr.status === "closed", PullRequestFinalized),
      Norn.refuseIf(ctx.input.head_sha !== ctx.pr.head_sha, HeadShaMismatch),
      Norn.refuseIf(ctx.input.review_cycle !== ctx.pr.review_cycle, StaleReviewCycle),
    ],
    write: {
      pr: {
        checks_failed: E.or(ctx.pr.checks_failed, ctx.input.conclusion === "failed"),
        checks_passed: E.and(ctx.pr.checks_passed, ctx.input.conclusion !== "failed"),
      },
      check: {
        id: ctx.input.check_id,
        pull_request: ctx.pr,
        check_name: ctx.input.check_name,
        head_sha: ctx.input.head_sha,
        review_cycle: ctx.input.review_cycle,
        conclusion: ctx.input.conclusion,
      },
    },
  }),
})

export const certifyCheckSuite = Norn.action(code, {
  id: "certify_check_suite",
  pins: { pr: PullRequest },
  input: {
    head_sha: PullRequest.properties.head_sha,
    review_cycle: PullRequest.properties.review_cycle,
    passed: T.bool(),
  },
  refusal: [PullRequestFinalized, HeadShaMismatch, StaleReviewCycle, ChecksFailed],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.pr.status === "merged" || ctx.pr.status === "closed", PullRequestFinalized),
      Norn.refuseIf(ctx.input.head_sha !== ctx.pr.head_sha, HeadShaMismatch),
      Norn.refuseIf(ctx.input.review_cycle !== ctx.pr.review_cycle, StaleReviewCycle),
      Norn.refuseIf(ctx.input.passed && ctx.pr.checks_failed, ChecksFailed),
    ],
    write: {
      pr: {
        checks_passed: ctx.input.passed,
      },
    },
  }),
})

export const approvePullRequest = Norn.action(code, {
  id: "approve_pull_request",
  pins: { pr: PullRequest },
  input: {
    head_sha: PullRequest.properties.head_sha,
    review_cycle: PullRequest.properties.review_cycle,
  },
  refusal: [PullRequestNotOpen, SelfApproval, HeadShaMismatch, StaleReviewCycle],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.pr.status !== "open", PullRequestNotOpen),
      Norn.refuseIf(ctx.actor.id === ctx.pr.author_id, SelfApproval),
      Norn.refuseIf(ctx.input.head_sha !== ctx.pr.head_sha, HeadShaMismatch),
      Norn.refuseIf(ctx.input.review_cycle !== ctx.pr.review_cycle, StaleReviewCycle),
    ],
    write: {
      pr: {
        approved_by: ctx.actor.id,
        status: "approved",
      },
    },
  }),
})

export const mergePullRequest = Norn.action(code, {
  id: "merge_pull_request",
  pins: { pr: PullRequest, rule: BranchRule },
  refusal: [
    RepositoryArchived,
    PullRequestNotApproved,
    SelfMerge,
    BranchLocked,
    BranchRuleMismatch,
    RepositoryMismatch,
    ChecksRequired,
    IndependentReviewRequired,
  ],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.pr.repo.archived, RepositoryArchived),
      Norn.refuseIf(ctx.pr.status !== "approved", PullRequestNotApproved),
      Norn.refuseIf(ctx.actor.id === ctx.pr.author_id, SelfMerge),
      Norn.refuseIf(ctx.rule.status !== "active", BranchLocked),
      Norn.refuseIf(ctx.rule.ref_name !== ctx.pr.target_ref, BranchRuleMismatch),
      Norn.refuseIf(ctx.pr.repo.id !== ctx.rule.repo.id, RepositoryMismatch),
      Norn.refuseIf(!ctx.pr.checks_passed || ctx.pr.checks_failed, ChecksRequired),
      Norn.refuseIf(
        E.or(
          E.not(E.isSome(ctx.pr.approved_by)),
          E.eq(E.orElse(ctx.pr.approved_by, ctx.pr.author_id), ctx.pr.author_id),
        ),
        IndependentReviewRequired,
      ),
    ],
    write: {
      pr: {
        status: "merged",
      },
    },
  }),
})

export const closeOwnPullRequest = Norn.action(code, {
  id: "close_own_pull_request",
  pins: { pr: PullRequest },
  refusal: [PullRequestFinalized, NotPullRequestAuthor],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.pr.status === "merged" || ctx.pr.status === "closed", PullRequestFinalized),
      Norn.refuseIf(ctx.actor.id !== ctx.pr.author_id, NotPullRequestAuthor),
    ],
    write: {
      pr: {
        status: "closed",
      },
    },
  }),
})

export const closePullRequest = Norn.action(code, {
  id: "close_pull_request",
  pins: { pr: PullRequest },
  refusal: [PullRequestFinalized],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.pr.status === "merged" || ctx.pr.status === "closed", PullRequestFinalized),
    ],
    write: {
      pr: {
        status: "closed",
      },
    },
  }),
})

export const judgeGitPush = Norn.action(code, {
  id: "judge_git_push",
  pins: { repo: Repository, rule: BranchRule, pr: PullRequest },
  produces: { receipt: PushReceipt },
  input: {
    receipt_id: PushReceipt.properties.id,
    ref_name: PushReceipt.properties.ref_name,
    old_oid: PushReceipt.properties.old_oid,
    new_oid: PushReceipt.properties.new_oid,
    is_force_push: T.bool(),
    reason: PushReceipt.properties.reason,
  },
  refusal: [
    RepositoryArchived,
    RepositoryMismatch,
    BranchLocked,
    BranchRuleMismatch,
    ForcePushDenied,
    PullRequestClosed,
    PullRequestNotMerged,
    PullRequestMismatch,
    ChecksRequired,
    IndependentReviewRequired,
  ],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.repo.archived, RepositoryArchived),
      Norn.refuseIf(ctx.rule.repo.id !== ctx.repo.id, RepositoryMismatch),
      Norn.refuseIf(ctx.rule.status !== "active", BranchLocked),
      Norn.refuseIf(ctx.rule.ref_name !== ctx.input.ref_name, BranchRuleMismatch),
      Norn.refuseIf(ctx.input.is_force_push && !ctx.rule.allow_force_push, ForcePushDenied),
      Norn.refuseIf(ctx.pr.repo.id !== ctx.repo.id, RepositoryMismatch),
      Norn.refuseIf(ctx.pr.status === "closed", PullRequestClosed),
      Norn.refuseIf(ctx.pr.status !== "merged", PullRequestNotMerged),
      Norn.refuseIf(
        ctx.pr.target_ref !== ctx.input.ref_name || ctx.pr.head_sha !== ctx.input.new_oid,
        PullRequestMismatch,
      ),
      Norn.refuseIf(
        ctx.rule.require_checks && (!ctx.pr.checks_passed || ctx.pr.checks_failed),
        ChecksRequired,
      ),
      Norn.refuseIf(
        E.and(
          ctx.rule.require_independent_review,
          E.or(
            E.not(E.isSome(ctx.pr.approved_by)),
            E.eq(E.orElse(ctx.pr.approved_by, ctx.pr.author_id), ctx.pr.author_id),
          ),
        ),
        IndependentReviewRequired,
      ),
    ],
    write: {
      receipt: {
        id: ctx.input.receipt_id,
        repo: ctx.repo,
        ref_name: ctx.input.ref_name,
        old_oid: ctx.input.old_oid,
        new_oid: ctx.input.new_oid,
        actor_id: ctx.actor.id,
        pull_request_id: ctx.pr.id,
        verdict: "allowed",
        reason: ctx.input.reason,
      },
    },
  }),
})

export const judgeDirectGitPush = Norn.action(code, {
  id: "judge_direct_git_push",
  pins: { repo: Repository, rule: BranchRule },
  produces: { receipt: PushReceipt },
  input: {
    receipt_id: PushReceipt.properties.id,
    ref_name: PushReceipt.properties.ref_name,
    old_oid: PushReceipt.properties.old_oid,
    new_oid: PushReceipt.properties.new_oid,
    is_force_push: T.bool(),
    reason: PushReceipt.properties.reason,
  },
  refusal: [
    RepositoryArchived,
    RepositoryMismatch,
    BranchLocked,
    BranchRuleMismatch,
    ForcePushDenied,
    PullRequestRequired,
  ],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.repo.archived, RepositoryArchived),
      Norn.refuseIf(ctx.rule.repo.id !== ctx.repo.id, RepositoryMismatch),
      Norn.refuseIf(ctx.rule.status !== "active", BranchLocked),
      Norn.refuseIf(ctx.rule.ref_name !== ctx.input.ref_name, BranchRuleMismatch),
      Norn.refuseIf(ctx.input.is_force_push && !ctx.rule.allow_force_push, ForcePushDenied),
      Norn.refuseIf(
        ctx.rule.require_pr || ctx.rule.require_checks || ctx.rule.require_independent_review,
        PullRequestRequired,
      ),
    ],
    write: {
      receipt: {
        id: ctx.input.receipt_id,
        repo: ctx.repo,
        ref_name: ctx.input.ref_name,
        old_oid: ctx.input.old_oid,
        new_oid: ctx.input.new_oid,
        actor_id: ctx.actor.id,
        pull_request_id: null,
        verdict: "allowed",
        reason: ctx.input.reason,
      },
    },
  }),
})

export const recordPushRefusal = Norn.action(code, {
  id: "record_push_refusal",
  pins: { repo: Repository },
  produces: { receipt: PushReceipt },
  input: {
    receipt_id: PushReceipt.properties.id,
    ref_name: PushReceipt.properties.ref_name,
    old_oid: PushReceipt.properties.old_oid,
    new_oid: PushReceipt.properties.new_oid,
    reason: PushReceipt.properties.reason,
  },
  decide: (ctx) => ({
    write: {
      receipt: {
        id: ctx.input.receipt_id,
        repo: ctx.repo,
        ref_name: ctx.input.ref_name,
        old_oid: ctx.input.old_oid,
        new_oid: ctx.input.new_oid,
        actor_id: ctx.actor.id,
        pull_request_id: null,
        verdict: "refused",
        reason: ctx.input.reason,
      },
    },
  }),
})

export const recordPrPushRefusal = Norn.action(code, {
  id: "record_pr_push_refusal",
  pins: { repo: Repository, pr: PullRequest },
  produces: { receipt: PushReceipt },
  input: {
    receipt_id: PushReceipt.properties.id,
    ref_name: PushReceipt.properties.ref_name,
    old_oid: PushReceipt.properties.old_oid,
    new_oid: PushReceipt.properties.new_oid,
    reason: PushReceipt.properties.reason,
  },
  refusal: [RepositoryMismatch],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.pr.repo.id !== ctx.repo.id, RepositoryMismatch)],
    write: {
      receipt: {
        id: ctx.input.receipt_id,
        repo: ctx.repo,
        ref_name: ctx.input.ref_name,
        old_oid: ctx.input.old_oid,
        new_oid: ctx.input.new_oid,
        actor_id: ctx.actor.id,
        pull_request_id: ctx.pr.id,
        verdict: "refused",
        reason: ctx.input.reason,
      },
    },
  }),
})

export const emergencyLockBranch = Norn.action(code, {
  id: "emergency_lock_branch",
  pins: { rule: BranchRule },
  refusal: [BranchAlreadyLocked],
  decide: (ctx) => ({
    refuse: [Norn.refuseIf(ctx.rule.status !== "active", BranchAlreadyLocked)],
    write: {
      rule: {
        status: "locked",
      },
    },
  }),
})

export const unlockBranch = Norn.action(code, {
  id: "unlock_branch",
  pins: { rule: BranchRule },
  refusal: [BranchNotLocked, SelfUnlock],
  decide: (ctx) => ({
    refuse: [
      Norn.refuseIf(ctx.rule.status !== "locked", BranchNotLocked),
      Norn.refuseIf(ctx.actor.id === ctx.rule.created_by, SelfUnlock),
    ],
    write: {
      rule: {
        status: "active",
      },
    },
  }),
})

export const governance = Norn.access(code, {
  id: "governance",
  grants: {
    developer: [
      openPullRequest,
      markPullRequestReady,
      convertPullRequestToDraft,
      updatePullRequestHead,
      closeOwnPullRequest,
      judgeGitPush,
      judgeDirectGitPush,
    ],
    reviewer: [submitReview, approvePullRequest],
    ci_bot: [
      recordCheck,
      certifyCheckSuite,
      judgeGitPush,
      judgeDirectGitPush,
      recordPushRefusal,
      recordPrPushRefusal,
    ],
    maintainer: [
      registerRepository,
      configureBranchRule,
      mergePullRequest,
      closePullRequest,
      judgeGitPush,
      judgeDirectGitPush,
      recordPushRefusal,
      recordPrPushRefusal,
    ],
    security_admin: [
      emergencyLockBranch,
      unlockBranch,
      closePullRequest,
      recordPushRefusal,
      recordPrPushRefusal,
    ],
  },
  separationOfDuties: [
    {
      kind: "independentActor",
      action: approvePullRequest,
      resource: PullRequest,
      binding: "pr",
      actorFields: ["author_id"],
    },
    {
      kind: "independentActor",
      action: mergePullRequest,
      resource: PullRequest,
      binding: "pr",
      actorFields: ["author_id"],
    },
    {
      kind: "priorApproval",
      action: mergePullRequest,
      resource: PullRequest,
      binding: "pr",
      lifecycle: "status",
      approvalActions: [approvePullRequest],
      cycleField: "review_cycle",
      immutableTerms: ["head_sha", "target_ref"],
    },
    {
      kind: "emergencyStop",
      action: emergencyLockBranch,
      resource: BranchRule,
      binding: "rule",
      lifecycle: "status",
    },
    {
      kind: "independentActor",
      action: unlockBranch,
      resource: BranchRule,
      binding: "rule",
      actorFields: ["created_by"],
    },
    {
      kind: "emergencyStop",
      action: closeOwnPullRequest,
      resource: PullRequest,
      binding: "pr",
      lifecycle: "status",
    },
    {
      kind: "emergencyStop",
      action: closePullRequest,
      resource: PullRequest,
      binding: "pr",
      lifecycle: "status",
    },
  ],
})
