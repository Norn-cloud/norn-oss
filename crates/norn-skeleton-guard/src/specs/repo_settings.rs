#![expect(clippy::struct_field_names, reason = "matches wire schema field names")]
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct RepoSettings {
    ruleset: Ruleset,
    actions: Actions,
    runners: Runners,
    variables: super::Map<Variable>,
    branches: Branches,
}

#[derive(Serialize)]
pub(super) struct Branches {
    main: BranchesMain,
    #[serde(rename = "cla-signatures")]
    cla_signatures: ClaSignatures,
}

#[derive(Serialize)]
pub(super) struct ClaSignatures {
    protected_by_main_ruleset: bool,
    signature_source: &'static str,
    maintainers_may_edit_others_signing_lines: bool,
    initial_document: InitialDocument,
    writer_event: &'static str,
    writer_source_branch: &'static str,
    evidence: &'static [&'static str],
}

#[derive(Serialize)]
pub(super) struct InitialDocument {
    #[serde(rename = "signedContributors")]
    signed_contributors: &'static [&'static str],
}

#[derive(Serialize)]
pub(super) struct BranchesMain {
    ruleset: &'static str,
}

#[derive(Serialize)]
pub(super) struct Variable {
    r#type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    when_unset: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    example: Option<&'static [&'static str]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    purpose: Option<&'static str>,
}

#[derive(Serialize)]
pub(super) struct Runners {
    group: &'static str,
    scope: &'static str,
    repository_access: &'static str,
    workflow_access: &'static str,
    allow_public_repositories: bool,
    allow_fork_pull_requests_on_self_hosted: bool,
    fallback_runner: &'static str,
    evidence: &'static [&'static str],
    pull_request: RunnersPullRequest,
    main: Main,
    nightly: Nightly,
}

#[derive(Serialize)]
pub(super) struct Nightly {
    label_variable: &'static str,
    events: &'static [&'static str],
    allowlisted_roles: &'static [&'static str],
    allowlist_variable: &'static str,
    allow_schedule_without_actor_allowlist: bool,
}

#[derive(Serialize)]
pub(super) struct Main {
    label_variable: &'static str,
    events: &'static [&'static str],
    push_branches: &'static [&'static str],
    allowlisted_roles: &'static [&'static str],
    allowlist_variable: &'static str,
}

#[derive(Serialize)]
pub(super) struct RunnersPullRequest {
    label_variable: &'static str,
    events: &'static [&'static str],
    require_same_repository_head: bool,
    allowlisted_roles: &'static [&'static str],
    allowlist_variable: &'static str,
}

#[derive(Serialize)]
pub(super) struct Actions {
    allow_organization_actions_and_workflows: &'static str,
    allow_github_actions: bool,
    allowed_actions: &'static [&'static str],
    require_full_commit_sha: bool,
    default_workflow_permissions: DefaultWorkflowPermissions,
    allow_create_and_approve_pull_requests: bool,
    required_secrets: &'static [&'static str],
    evidence: &'static [&'static str],
    fork_pull_requests: ForkPullRequests,
}

#[derive(Serialize)]
pub(super) struct ForkPullRequests {
    outside_collaborator_approval: &'static str,
    private_repository_settings_apply: bool,
    send_secrets: bool,
    send_variables: bool,
    token_permissions: &'static str,
}

#[derive(Serialize)]
pub(super) struct DefaultWorkflowPermissions {
    contents: &'static str,
    packages: &'static str,
}

#[derive(Serialize)]
pub(super) struct Ruleset {
    name: &'static str,
    target: &'static str,
    branch: &'static str,
    bypass_actors: &'static [&'static str],
    restrict_deletions: bool,
    block_force_pushes: bool,
    require_linear_history: bool,
    pull_request: PullRequest,
    status_checks: StatusChecks,
    merge_queue: MergeQueue,
}

#[derive(Serialize)]
pub(super) struct MergeQueue {
    required: bool,
    merge_method: &'static str,
    build_concurrency: u64,
    min_group_size: u64,
    max_group_size: u64,
    min_group_wait_minutes: u64,
    status_check_timeout_minutes: u64,
    grouping_strategy: &'static str,
}

#[derive(Serialize)]
pub(super) struct StatusChecks {
    required: bool,
    require_up_to_date: bool,
    check: &'static [Check],
}

#[derive(Serialize)]
pub(super) struct Check {
    name: &'static str,
    provider: &'static str,
    required: bool,
    events: &'static [&'static str],
    evidence: &'static [&'static str],
}

#[expect(clippy::struct_excessive_bools, reason = "one switch per setting")]
#[derive(Serialize)]
pub(super) struct PullRequest {
    required: bool,
    required_approvals: u64,
    dismiss_stale_approvals: bool,
    require_code_owner_review: bool,
    require_approval_of_most_recent_reviewable_push: bool,
    require_conversation_resolution: bool,
    evidence: &'static [&'static str],
}

pub(super) const SETTINGS: RepoSettings = RepoSettings {
    ruleset: Ruleset {
        name: "Protect main",
        target: "default_branch",
        branch: "main",
        bypass_actors: &[],
        restrict_deletions: true,
        block_force_pushes: true,
        require_linear_history: true,
        pull_request: PullRequest {
            required: true,
            required_approvals: 1,
            dismiss_stale_approvals: true,
            require_code_owner_review: true,
            require_approval_of_most_recent_reviewable_push: true,
            require_conversation_resolution: true,
            evidence: &[".github/CODEOWNERS"],
        },
        status_checks: StatusChecks {
            required: true,
            require_up_to_date: false,
            check: &[
                Check {
                    name: "ci",
                    provider: "GitHub Actions",
                    required: true,
                    events: &["pull_request", "merge_group"],
                    evidence: &[".github/workflows/ci.yml"],
                },
                Check {
                    name: "cla",
                    provider: "GitHub Actions",
                    required: true,
                    events: &["pull_request", "merge_group"],
                    evidence: &[".github/workflows/cla.yml"],
                },
                Check {
                    name: "Name gate",
                    provider: "GitHub Actions",
                    required: false,
                    events: &["pull_request"],
                    evidence: &[
                        ".github/workflows/name-gate.yml",
                        ".github/workflows/ci.yml",
                    ],
                },
            ],
        },
        merge_queue: MergeQueue {
            required: true,
            merge_method: "squash",
            build_concurrency: 5,
            min_group_size: 1,
            max_group_size: 5,
            min_group_wait_minutes: 5,
            status_check_timeout_minutes: 180,
            grouping_strategy: "all_green",
        },
    },
    actions: Actions {
        allow_organization_actions_and_workflows: "Norn-cloud",
        allow_github_actions: true,
        allowed_actions: &["oven-sh/setup-bun@*", "taiki-e/install-action@*"],
        require_full_commit_sha: true,
        default_workflow_permissions: DefaultWorkflowPermissions {
            contents: "read",
            packages: "read",
        },
        allow_create_and_approve_pull_requests: false,
        required_secrets: &[],
        evidence: &[".github/workflows/ci.yml", ".github/workflows/nightly.yml"],
        fork_pull_requests: ForkPullRequests {
            outside_collaborator_approval: "all",
            private_repository_settings_apply: false,
            send_secrets: false,
            send_variables: false,
            token_permissions: "read_only",
        },
    },
    runners: Runners {
        group: "norn-oss",
        scope: "organization",
        repository_access: "this_repository_only",
        workflow_access: "all_workflows_in_repository",
        allow_public_repositories: true,
        allow_fork_pull_requests_on_self_hosted: false,
        fallback_runner: "ubuntu-24.04",
        evidence: &[
            ".github/workflows/ci.yml",
            ".github/workflows/nightly.yml",
            "docs/ci-runners.md",
        ],
        pull_request: RunnersPullRequest {
            label_variable: "NORN_PR_RUNNER",
            events: &["pull_request"],
            require_same_repository_head: true,
            allowlisted_roles: &["pull_request_author", "actor", "triggering_actor"],
            allowlist_variable: "NORN_FAST_RUNNER_USERS",
        },
        main: Main {
            label_variable: "NORN_MAIN_RUNNER",
            events: &["merge_group", "push", "workflow_dispatch"],
            push_branches: &["main", "staging"],
            allowlisted_roles: &["actor", "triggering_actor"],
            allowlist_variable: "NORN_FAST_RUNNER_USERS",
        },
        nightly: Nightly {
            label_variable: "NORN_NIGHTLY_RUNNER",
            events: &["schedule", "workflow_dispatch"],
            allowlisted_roles: &["actor", "triggering_actor"],
            allowlist_variable: "NORN_FAST_RUNNER_USERS",
            allow_schedule_without_actor_allowlist: true,
        },
    },
    variables: super::Map(&[
        (
            "NORN_PR_RUNNER",
            Variable {
                r#type: "runner_label",
                value: Some("norn-pr"),
                when_unset: Some("github_hosted"),
                example: None,
                purpose: None,
            },
        ),
        (
            "NORN_MAIN_RUNNER",
            Variable {
                r#type: "runner_label",
                value: Some("norn-main"),
                when_unset: Some("github_hosted"),
                example: None,
                purpose: None,
            },
        ),
        (
            "NORN_FAST_RUNNER_USERS",
            Variable {
                r#type: "json_list_of_logins",
                value: None,
                when_unset: None,
                example: Some(&["octocat", "github-merge-queue[bot]"]),
                purpose: None,
            },
        ),
        (
            "NORN_CLA_ALLOWLIST",
            Variable {
                r#type: "json_list_of_logins",
                value: None,
                when_unset: None,
                example: Some(&["dependabot[bot]"]),
                purpose: Some("CLA exemptions for the copyright holder and bots"),
            },
        ),
    ]),
    branches: Branches {
        main: BranchesMain {
            ruleset: "Protect main",
        },
        cla_signatures: ClaSignatures {
            protected_by_main_ruleset: false,
            signature_source: "pull_request_description",
            maintainers_may_edit_others_signing_lines: false,
            initial_document: InitialDocument {
                signed_contributors: &[],
            },
            writer_event: "push",
            writer_source_branch: "main",
            evidence: &[".github/workflows/cla.yml"],
        },
    },
};
