import ael
import ael.impl
import ael.ref
import ext.style

ael.Requirement("change_business_without_engine_build") {
    title = "Change the business without an engine build"
    statement = "A builder changes a domain, rule or screen with the installed CLI and sees it live without CI or a Rust build."
}

style.PlannedCapability("live_source_connectors") {
    title = "Live read-only source connectors"
    statement = "Database, ERP and accounting records arrive continuously as observations with provenance, without write access to the source."
    missing = "Source mapping packs read recorded REST fixtures only. Database introspection is one SQL dialect in live_introspect.rs with no caller."
}

ael.Requirement("model_reads_like_the_business") {
    title = "The model reads like the business"
    statement = "A person who knows the work can read a domain file and recognize its things, states, actions and refusals."
}

ael.Requirement("trusted_answers_from_messy_data") {
    title = "Trusted answers from messy data"
    statement = "A figure excludes records that failed a check, shows how many were excluded and opens to its sources."
}

style.Law("law_1_zero_ci_apps") {
    number = 1
    today = "partly_enforced"
    category = "safety"
    title = "Law 1: zero-CI dynamic apps"
    statement = "Only the Norn engine has CI. Apps, domains, authored screens and SDK consumers change through the installed CLI alone."
    description = "The checker reports NORN-PROJECT-CI for downstream workflow files and NORN-PROJECT-UI for a parallel frontend. A business change must never need a Rust rebuild."
    scope = [ref.component("cli"), ref.component("authoring"), ref.component("downstream_app"), ref.component("engine_ci")]
}

style.Law("law_3_l0_no_duplicates") {
    number = 3
    today = "partly_enforced"
    category = "consistency"
    title = "Law 3: L0 ontology, no duplicate concepts"
    statement = "Every vertical model connects to an L0 primitive of the correct meaning, and no concept is defined twice."
    description = """
    L0 names in the registry: Party is canon.Party and core.Agent. Asset is core.Resource. Agreement is agree.Agreement.
    Commitment is core.Commitment. Event is core.EconomicEvent. Posting is canon.Posting and core.LedgerEffect.
    The meaning matters: anchoring a courier, a parcel and a payout all to core.Process passes the checker and still breaks this law.
    """
    scope = [ref.component("ontology"), ref.component("checker"), ref.component("cli"), ref.component("downstream_app")]
}

ael.Invariant("connector_cannot_stop_product") {
    category = "liveness"
    title = "A connector cannot stop the product"
    statement = "Stopping, restarting or breaking any connector leaves sign-in, reads and saves available and shows the source as disconnected."
    scope = [ref.component("cli"), ref.component("source_systems")]
}

style.Rule("domain_language_first") {
    today = "partly_enforced"
    category = "consistency"
    title = "Fluent domain language, not an intermediate form"
    statement = "A domain is written as typed Effect-style TypeScript values named in the language of the business, and the compiler alone writes the JSON IR."
    description = """
    Declare domains, objects, lifecycles, actions, refusals, access and views with Norn. Write a decision as a plain typed function with native comparisons.
    Use E for what TypeScript cannot say exactly, such as decimal literals, division with rounding and calendar arithmetic.
    A helper around the model uses Effect with tagged errors. Classes, callbacks that survive compilation, any and hand-edited IR are refused.
    """
    scope = [ref.component("downstream_app"), ref.component("authoring"), ref.component("ts_authoring_sdk")]
}

style.Rule("infer_plumbing_state_meaning") {
    today = "partly_enforced"
    category = "consistency"
    title = "Infer plumbing, state meaning"
    statement = "The author states states, transitions, roles, laws, refusals, exceptions and source priority, and the compiler infers everything mechanical."
    description = "Ids, versions, write footprints, idempotency and size caps have defaults. A business threshold, currency, rounding mode or time zone never does."
    scope = [ref.component("downstream_app"), ref.component("authoring"), ref.component("checker")]
}

style.Rule("packs_only_tighten") {
    today = "partly_enforced"
    category = "safety"
    title = "Packs extend, never weaken"
    statement = "A downstream pack may add rules and named exceptions with a rationale, and may not remove, loosen or rescope a rule it inherits."
    scope = [ref.component("downstream_app"), ref.component("checker"), ref.component("cli")]
}

style.Rule("named_exceptions") {
    today = "review_only"
    category = "consistency"
    title = "Exceptions are named with unless"
    statement = "An exception to a rule is a named unless branch with a condition, a rationale and a stated precedence, never the order of the source file."
    description = "The IR carries exceptions on laws. The typed SDK has no unless form yet, so write the condition in the law and record the exception in its refusal."
    scope = [ref.component("downstream_app"), ref.component("ir")]
}

style.Rule("explicit_survivorship") {
    today = "review_only"
    category = "consistency"
    title = "Source priority is written down"
    statement = "When several systems describe one record, each field names its sources in order of preference and the rule that overrides that order."
    description = """
    Read the list as a priority order: the first source with an accepted value wins. A conditional rule states when a later source wins.
    Keep every losing value as an observation. The SDK has no survivorship declaration yet, so state the order in a reviewed action and name it.
    """
    scope = [ref.component("downstream_app"), ref.component("source_systems")]
}

style.Rule("resources_used_once") {
    today = "partly_enforced"
    category = "safety"
    title = "Holds and approvals are used once"
    statement = "A hold, approval, voucher or commitment is affine or linear, so it cannot be spent twice, revived or left open in a dead end."
    description = "Affine means at most once. Linear means exactly once, with a reachable discharge from every state. Use unrestricted only for a record that people may read and change freely."
    scope = [ref.component("downstream_app"), ref.component("checker")]
}

style.Rule("duties_are_separated") {
    today = "partly_enforced"
    category = "security"
    title = "Nobody approves their own work"
    statement = "A sensitive transition names an independent actor, a prior approval or an emergency stop as data that the checker can follow."
    scope = [ref.component("downstream_app"), ref.component("checker"), ref.component("kernel")]
}

style.Rule("reads_closed_by_default") {
    today = "partly_enforced"
    category = "security"
    title = "Reads are closed until granted"
    statement = "Every governed object and view names who may read it, and marked data reaches an output only through a stated declassification."
    description = "A view applies its own policy and the policies of its sources. Labels follow each expression, including the branch that chose it."
    scope = [ref.component("downstream_app"), ref.component("checker"), ref.component("olap")]
}

style.Rule("exact_amounts_with_units") {
    today = "partly_enforced"
    category = "safety"
    title = "Exact amounts with a currency or unit"
    statement = "Money, quantity and rates are bounded decimals with a declared currency or unit, rounding is stated once and totals never mix currencies."
    scope = [ref.component("downstream_app"), ref.component("checker"), ref.component("authoring")]
}

style.Rule("actions_for_facts_live_text_for_prose") {
    today = "review_only"
    category = "consistency"
    title = "Actions for facts, live editing for prose"
    statement = "Stock, sales, payouts and approvals change only through structured actions, while written text is edited together live by default."
    description = """
    A number, status or decision is never hidden in text. A note, brief or message is never locked behind a form.
    Type written text as T.prose with a byte limit. Each field gets its own edit action, and Norn.edits grants it to a role.
    Live merging is not built yet. Each save replaces the whole field. A save that sends seen is refused when the text has changed since it was opened.
    Without seen, the later save replaces the earlier one with no warning.
    """
    scope = [ref.component("downstream_app"), ref.component("studio"), ref.component("ts_authoring_sdk")]
}

style.Rule("dirty_data_stays_visible") {
    today = "partly_enforced"
    category = "safety"
    title = "Quarantine in sight, never guess"
    statement = "A record that fails a check is quarantined with its reason, counted beside the figure it was left out of and never silently dropped."
    scope = [ref.component("downstream_app"), ref.component("cli"), ref.component("cell")]
}

style.Rule("ambiguous_match_asks") {
    today = "review_only"
    category = "safety"
    title = "An ambiguous match asks a person"
    statement = "Two records are linked only by a declared key or a confirmed choice, and an uncertain match offers ranked candidates with their evidence."
    scope = [ref.component("downstream_app"), ref.component("source_systems")]
}

style.Rule("read_first_then_take_over") {
    today = "review_only"
    category = "safety"
    title = "Read first, then take over"
    statement = "A source starts as read-only observations, and Norn takes over a workflow and its permissions only when people already rely on it."
    description = "Mirror the source's access rules before administering them. Change capture on a source database is an explicit addition for operators who need it."
    scope = [ref.component("source_systems"), ref.component("downstream_app")]
}

style.Rule("data_shape_picks_the_view") {
    today = "partly_enforced"
    category = "consistency"
    title = "Data shape picks the view"
    statement = "Only a small set fixed by the model may render as pills or cards, and every open collection uses a list with detail, table, gallery, picker or graph."
    description = "The number of rows today does not matter. A graph is bounded and groups the rest."
    scope = [ref.component("downstream_app"), ref.component("studio")]
}

style.Rule("show_before_telling") {
    today = "review_only"
    category = "consistency"
    title = "Show before telling"
    statement = "A screen leads with the figure, graph, timeline or document, connects its nodes with labelled directed edges and keeps one color per kind of object."
    scope = [ref.component("downstream_app"), ref.component("studio")]
}

style.AntiPattern("downstream_ci_workflow") {
    title = "CI scaffolded for an app"
    statement = "An agent adds a workflow, build pipeline or engine compile step to a downstream Norn app."
    law = ref.invariant("law_1_zero_ci_apps")
    signal = "A .github/workflows file, a Dockerfile for the app or a cargo command inside a project with norn.json."
    instead = "Run norn check, norn test and an authorized norn cell plan with the installed CLI."
    caught_by = "checker"
    scope = [ref.component("downstream_app")]
}

style.AntiPattern("parallel_frontend") {
    title = "A second frontend"
    statement = "An agent builds a React, HTML or login screen beside the signed Studio surface."
    law = ref.invariant("law_5_spatial_conversational")
    signal = "JSX, a framework dependency, a new login or hardcoded records in an app."
    instead = "Declare a typed view or page. Record a missing control as a shared renderer gap."
    caught_by = "checker"
    scope = [ref.component("downstream_app"), ref.component("studio")]
}

style.AntiPattern("bolted_on_stack") {
    title = "A bolted-on stack"
    statement = "An agent adds a separate database, Python service, external lake or webhook glue as a second source of truth."
    law = ref.invariant("law_2_one_typed_model")
    signal = "A new store that accepts writes of business facts, or a permission check outside the cell."
    instead = "Land source rows as observations and change business facts only through typed actions."
    caught_by = "review"
    scope = [ref.component("cell"), ref.component("olap"), ref.component("downstream_app")]
}

style.AntiPattern("anchor_everything_to_process") {
    title = "Meaningless L0 anchor"
    statement = "An agent attaches every object to core.Process because that satisfies strict anchoring."
    law = ref.invariant("law_3_l0_no_duplicates")
    signal = "Most objects in a domain implement the same L0 interface."
    instead = "Choose by meaning: a courier is an Agent, a parcel a Resource, a payout a Commitment, a delivery an EconomicEvent."
    caught_by = "review"
    scope = [ref.component("downstream_app"), ref.component("ontology")]
}

style.AntiPattern("duplicate_concept") {
    title = "A renamed duplicate concept"
    statement = "An agent creates Customer2 or ClientAccount with the shape of an object that already exists."
    law = ref.invariant("law_3_l0_no_duplicates")
    signal = "NORN-STRUCTURAL-DUPLICATE, or a distinctFrom waiver with a vague reason."
    instead = "Reuse or extend the existing object. Waive only for records that are governed separately, and say how."
    caught_by = "checker"
    scope = [ref.component("ontology"), ref.component("downstream_app")]
}

style.AntiPattern("hidden_in_the_client") {
    title = "Security by hiding"
    statement = "An agent hides a field, row or button in the client and treats it as authorization."
    law = ref.invariant("law_4_fail_closed_ifc")
    signal = "A role check in Studio code with no matching policy, marking or refusal in the cell."
    instead = "Declare access and markings in the model, then test the same request with an unauthorized actor."
    caught_by = "review"
    scope = [ref.component("studio"), ref.component("downstream_app")]
}

style.AntiPattern("connector_with_write_access") {
    title = "A connector that can write"
    statement = "An agent requests write scopes, or runs a connector inside the cell process, for a read-only source."
    law = ref.invariant("connector_cannot_stop_product")
    signal = "A source credential that can insert, or a cell that restarts with its connector."
    instead = "Use a read-only account in a separate process that hands observations over through a durable queue."
    caught_by = "review"
    scope = [ref.component("source_systems"), ref.component("reconcile")]
}

style.AntiPattern("combinator_soup") {
    title = "Intermediate form written by hand"
    statement = "An author nests expression builders or case tables until the TypeScript looks like the JSON it compiles to."
    law = ref.invariant("domain_language_first")
    signal = "Three or more nested E calls, a cases and fallback object tree, or raw IR literals in a domain file."
    instead = "Name each step with a const, compare with native operators and split the rule by business meaning."
    caught_by = "review"
    scope = [ref.component("downstream_app"), ref.component("authoring")]
}

style.AntiPattern("edited_artifact") {
    title = "Editing the output"
    statement = "An author fixes generated IR, OpenAPI or a generated client instead of the declaration that produced it."
    law = ref.invariant("domain_language_first")
    signal = "A diff under generated, or an artifact change with no source change."
    instead = "Change the typed source and compile again."
    caught_by = "review"
    scope = [ref.component("downstream_app"), ref.component("client_sdk")]
}

style.AntiPattern("semantics_left_to_guess") {
    title = "Meaning left to a default"
    statement = "An author leaves a threshold, currency, transition or refusal implicit, or adds boilerplate for something the compiler already knows."
    law = ref.invariant("infer_plumbing_state_meaning")
    signal = "A generic failed refusal, a status any action can set, a limit inside a screen, or a write list that repeats the decision."
    instead = "Declare the setting, lifecycle and named refusal, and delete the repeated plumbing."
    caught_by = "review"
    scope = [ref.component("downstream_app")]
}

style.AntiPattern("weakened_upstream_rule") {
    title = "A pack that loosens its base"
    statement = "A pack redeclares an inherited rule with a wider condition, a lower severity or a dropped exception."
    law = ref.invariant("packs_only_tighten")
    signal = "A redeclared law id, a wider role on an installed policy, or a local edit that removes a condition."
    instead = "Keep the inherited rule and add one named exception with its rationale, or propose the change upstream."
    caught_by = "checker"
    scope = [ref.component("downstream_app"), ref.component("cli")]
}

style.AntiPattern("last_write_wins_merge") {
    title = "The last import wins"
    statement = "An author merges sources by arrival time or a score that nobody can explain."
    law = ref.invariant("explicit_survivorship")
    signal = "An overwrite on every sync, or a merge with no source name beside the value."
    instead = "Write the priority order per field, keep the losing observations and show which source won."
    caught_by = "review"
    scope = [ref.component("downstream_app"), ref.component("source_systems")]
}

style.AntiPattern("reusable_approval") {
    title = "An approval that can be used again"
    statement = "An author stores an approval or hold as a boolean that any later action can read or reset."
    law = ref.invariant("resources_used_once")
    signal = "A property named approved or reserved, or a terminal state with a way back."
    instead = "Model the approval as its own affine or linear object and consume it in the action that relies on it."
    caught_by = "review"
    scope = [ref.component("downstream_app")]
}

style.AntiPattern("open_until_someone_notices") {
    title = "Open until someone notices"
    statement = "An author ships an object or view without a read policy, or widens a grant so that a demo works."
    law = ref.invariant("reads_closed_by_default")
    signal = "A missing_read_policy finding, a role that covers everybody, or a total that reveals a withheld row."
    instead = "Grant the narrowest role, mark private data at its source and test the same read as someone without access."
    caught_by = "checker"
    scope = [ref.component("downstream_app")]
}

style.AntiPattern("approximate_money") {
    title = "Approximate money"
    statement = "An author uses a float, drops the currency or adds amounts in different currencies."
    law = ref.invariant("exact_amounts_with_units")
    signal = "NORN-V2-NUMERIC, NORN-V2-ROUNDING, an amount without currencySource or a sum that is not grouped by currency."
    instead = "Use a bounded decimal with its currency source, state rounding at the division and group by currency."
    caught_by = "checker"
    scope = [ref.component("downstream_app")]
}

style.AntiPattern("fact_in_free_text") {
    title = "A fact hidden in text"
    statement = "An author keeps a status, amount or decision in a free text field that no rule can read."
    law = ref.invariant("actions_for_facts_live_text_for_prose")
    signal = "A text property named status, state, reason code, amount or outcome."
    instead = "Use a lifecycle, enum or decimal changed by a named action, and keep text for explanation."
    caught_by = "review"
    scope = [ref.component("downstream_app")]
}

style.AntiPattern("form_for_prose") {
    title = "A form around writing"
    statement = "An author puts a brief, note or comment behind save and lock instead of letting people write together."
    law = ref.invariant("actions_for_facts_live_text_for_prose")
    signal = "A plain text property for long writing, or an edit action whose only input is a body of text."
    instead = "Declare live text and record a checkpoint only where a decision depends on the wording."
    caught_by = "review"
    scope = [ref.component("downstream_app"), ref.component("studio")]
}

style.AntiPattern("clean_looking_total") {
    title = "A clean total over dirty rows"
    statement = "An import drops or coerces bad rows, or a report includes them without a word."
    law = ref.invariant("dirty_data_stays_visible")
    signal = "A row count that differs from the source with no quarantine entry, or a zero where a value was unreadable."
    instead = "Quarantine the row with its reason, exclude it from the figure and show how many were excluded."
    caught_by = "review"
    scope = [ref.component("downstream_app"), ref.component("source_systems")]
}

style.AntiPattern("guessed_link") {
    title = "A guessed link"
    statement = "An import or agent links the most similar record when two or more candidates fit."
    law = ref.invariant("ambiguous_match_asks")
    signal = "A link created from a name or amount alone, or a confidence score used as permission."
    instead = "Show the candidates with evidence and commit the link through the person's typed choice."
    caught_by = "review"
    scope = [ref.component("downstream_app"), ref.component("source_systems")]
}

style.AntiPattern("replace_everything_first") {
    title = "Replace everything on day one"
    statement = "A rollout asks for write access or a full migration before it has shown one useful answer."
    law = ref.invariant("read_first_then_take_over")
    signal = "A cutover date before the first read-only view, or change capture installed for every source."
    instead = "Connect read-only, prove one decision on live data and then move that one workflow."
    caught_by = "review"
    scope = [ref.component("source_systems"), ref.component("downstream_app")]
}

style.AntiPattern("cards_for_a_collection") {
    title = "Cards for an open collection"
    statement = "An author lays out one card or pill per record because there are only four today."
    law = ref.invariant("data_shape_picks_the_view")
    signal = "A pill switcher or card row bound to a query, or a layout that names individual records."
    instead = "Bind the query to a list with detail or a table, and keep pills for a declared enum."
    caught_by = "review"
    scope = [ref.component("downstream_app"), ref.component("studio")]
}

style.AntiPattern("wall_of_text") {
    title = "A wall of text or loose boxes"
    statement = "An author explains a process in paragraphs, or draws boxes whose arrows have no meaning or do not connect."
    law = ref.invariant("show_before_telling")
    signal = "A screen that opens with a paragraph, an edge without a label, or a branching process drawn as one line."
    instead = "Derive the graph from declared links and transitions, label each edge and let text explain only the exception."
    caught_by = "review"
    scope = [ref.component("downstream_app"), ref.component("studio")]
}

style.AntiPattern("strictness_switched_off") {
    title = "Strictness switched off"
    statement = "A project explicitly sets strictAnchoring to false and keeps it that way, or uses placeholder text in distinctFrom."
    law = ref.invariant("law_3_l0_no_duplicates")
    signal = "strictAnchoring false in norn.json (anchoring.policy.strict_opt_out), or a thin distinctFrom reason (anchoring.domain.thin_waiver)."
    instead = "Keep the strictAnchoring default and name the concrete governance or lifecycle difference that keeps two objects apart."
    caught_by = "checker"
    scope = [ref.component("downstream_app"), ref.component("cli")]
}

ael.Component("downstream_app") {
    external = True
    runtime = "typed_source_installed_into_a_cell"
    title = "Downstream Norn app"
    statement = "A company's own typed domain, rules and screens, kept in its own repository and installed into its cell."
    uses = [ael.Use(ref.component("cli")) { purpose = "Checks, tests, plans and applies definitions without CI." }]
    satisfies = [ref.requirement("model_reads_like_the_business"), ref.requirement("trusted_answers_from_messy_data")]
    preserves = [
        ref.invariant("law_1_zero_ci_apps")
        ref.invariant("law_2_one_typed_model")
        ref.invariant("law_3_l0_no_duplicates")
        ref.invariant("domain_language_first")
        ref.invariant("infer_plumbing_state_meaning")
        ref.invariant("packs_only_tighten")
        ref.invariant("named_exceptions")
        ref.invariant("explicit_survivorship")
        ref.invariant("resources_used_once")
        ref.invariant("duties_are_separated")
        ref.invariant("reads_closed_by_default")
        ref.invariant("exact_amounts_with_units")
        ref.invariant("actions_for_facts_live_text_for_prose")
        ref.invariant("dirty_data_stays_visible")
        ref.invariant("ambiguous_match_asks")
        ref.invariant("read_first_then_take_over")
        ref.invariant("data_shape_picks_the_view")
        ref.invariant("show_before_telling")
    ]
}

ael.Component("source_systems") {
    external = True
    title = "Source systems"
    statement = "The databases, ERP, accounting, commerce and messaging systems a company already runs."
}

ael.Operation(ref.component("cli"), "check_project_layout") {
    title = "Check project layout"
    statement = "Refuses a downstream project that carries its own pipeline, build tooling, separate database/web stack, or parallel frontend inside the norn.json subtree before any source is compiled."
    errors = {
        PipelineFound = "NORN-PROJECT-CI. Delete pipelines, containers, build manifests, Rust sources, or build scripts and run the installed CLI."
        FrontendFound = "NORN-PROJECT-UI. Use an admitted view or a shared pack."
        SeparateStackFound = "NORN-PROJECT-STACK. Remove Python files, separate database clients, web servers, or unexempted host modules."
    }
    preserves = [ref.invariant("law_1_zero_ci_apps"), ref.invariant("law_5_spatial_conversational")]
}

ael.Operation(ref.component("cli"), "refuse_duplicate_shapes") {
    title = "Refuse duplicate shapes"
    statement = "Turns an unwaived exact or near duplicate object into an error and treats a missing analysis as a failure."
    errors = { Duplicate = "NORN-STRUCTURAL-DUPLICATE. Reuse or extend the named object, or waive it with distinctFrom and a real reason." }
    preserves = [ref.invariant("law_3_l0_no_duplicates")]
}

ael.Operation(ref.component("cli"), "draft_from_samples") {
    title = "Draft a model from samples"
    statement = "Profiles sample tables, drafts typed source and quarantines rows that contradict the inferred type, key or link."
    post = ["The draft is a proposal. A person reviews every field before it is installed."]
    preserves = [ref.invariant("dirty_data_stays_visible")]
}

ael.Operation(ref.component("authoring"), "guard_module") {
    title = "Guard a domain module"
    statement = "Refuses any, classes, story text, brand casts and suppressions in a domain module with no escape hatch."
    preserves = [ref.invariant("domain_language_first")]
}

ael.Operation(ref.component("checker"), "attack_the_model") {
    title = "Attack the model"
    statement = "Searches the whole installed scope for missing policies and for paths where one person completes both sides of a duty."
    preserves = [ref.invariant("duties_are_separated"), ref.invariant("reads_closed_by_default")]
}

ael.Operation(ref.component("checker"), "compare_laws_on_upgrade") {
    title = "Compare laws on upgrade"
    statement = "Reports every inherited or installed law that a new set of definitions removes or weakens."
    preserves = [ref.invariant("packs_only_tighten")]
}

ael.Flow("change_the_business") {
    mode = "pipeline"
    title = "Change the business"
    statement = "A builder edits a typed definition and installs it in a live cell without CI or an engine build."
    trigger = "A builder or agent edits a downstream app."
    steps = [
        ref.component("authoring").operation("compile_source")
        ref.component("checker").operation("admit_definitions")
        "norn test runs scenarios with an allowed and an unauthorized actor"
        "norn cell plan shows the change against the installed revision, and an apply of the same input reuses the accepted check"
        ref.component("kernel").operation("authorize_and_seal")
    ]
    satisfies = [ref.requirement("change_business_without_engine_build")]
    preserves = [ref.invariant("law_1_zero_ci_apps")]
}

ael.Flow("model_a_domain") {
    mode = "pipeline"
    title = "Model a domain"
    statement = "A builder names the work, reuses what exists, declares the smallest change and tries to break it."
    trigger = "A person describes a workflow that Norn does not cover yet."
    steps = [
        "Name who acts, what they may read, what they change, what is refused and what remains"
        "Search installed packs and extend an existing object before declaring one"
        "Anchor each object by meaning and declare lifecycle, refusals, access, duties and exact amounts"
        ref.component("authoring").operation("guard_module")
        ref.component("cli").operation("check_project_layout")
        ref.component("checker").operation("admit_definitions")
        ref.component("checker").operation("attack_the_model")
        ref.component("cli").operation("refuse_duplicate_shapes")
        "Break each new rule on purpose, then run it as an allowed and as an unauthorized actor"
    ]
    satisfies = [ref.requirement("model_reads_like_the_business"), ref.requirement("change_business_without_engine_build")]
}

ael.Flow("take_over_a_source") {
    mode = "pipeline"
    title = "Take over a source"
    statement = "A source moves from read-only observations to governed facts, and only then to actions and access that Norn owns."
    trigger = "A company connects a system it already runs."
    steps = [
        ref.component("cli").operation("draft_from_samples")
        "Read-only observations arrive with their source, digest and times"
        "Each field names its source priority, and uncertain matches wait for a person"
        "A reviewed action turns an observation into a fact"
        "Norn mirrors the source's access rules, then administers them"
        "One workflow at a time moves its writes to Norn"
    ]
    satisfies = [ref.requirement("trusted_answers_from_messy_data")]
}

ael.Decision("typed_data_not_callbacks") {
    title = "Definitions are data"
    statement = "Business definitions compile to canonical data, and no user callback survives into the runtime."
    rationale = "Data can be checked as a whole, compared, migrated and changed live. Code can only be tested."
    rejected_alternatives = {
        python_low_code = "Arbitrary code cannot be admitted, explained or given an information-flow label before it runs."
        rust_per_domain = "Every business change would need an engine build and CI, which breaks Law 1."
    }
    motivated_by = [ref.requirement("change_business_without_engine_build"), ref.invariant("law_1_zero_ci_apps")]
    governs = [ref.component("authoring"), ref.component("ir"), ref.component("downstream_app")]
}

ael.Tradeoff("strictness_vs_onboarding") {
    title = "Strict anchoring versus fast onboarding"
    statement = "Strict L0 anchoring catches duplicate concepts but slows the first import of a messy source system."
    rationale = "Any project with a norn.json is checked with strict anchoring by default; explicit strictAnchoring false opts out with a warning (anchoring.policy.strict_opt_out) during initial onboarding and should be removed before go-live."
    via = [ref.component("cli"), ref.component("checker").operation("admit_definitions")]
    sides = [
        ael.TradeoffSide {
            item = ref.invariant("law_3_l0_no_duplicates")
            direction = "improves"
            explanation = "Unanchored and structurally duplicated objects are refused before they are installed."
        }
        ael.TradeoffSide {
            item = ref.requirement("change_business_without_engine_build")
            direction = "degrades"
            explanation = "A builder must decide what each imported object means before the check passes."
        }
    ]
}

ael.Decision("domain_driven_typed_authoring") {
    title = "Domain-driven design in typed TypeScript"
    statement = "Bounded contexts, entities, lifecycles, commands and refusals are ordinary typed values in the style of Effect and infrastructure as code."
    rationale = "Editors, reviewers and coding agents already know this shape, and the compiler can still read all of it as data."
    rejected_alternatives = {
        json_ir_builders = "Nested builders expose compiler internals and hide the business rule."
        state_machine_dsl = "A second vocabulary for states cannot carry permissions, ledgers and markings."
        yaml_config = "Untyped strings fail at admission instead of in the editor."
    }
    motivated_by = [ref.requirement("model_reads_like_the_business"), ref.invariant("domain_language_first")]
    governs = [ref.component("authoring"), ref.component("ts_authoring_sdk"), ref.component("downstream_app")]
}

ael.Decision("projections_over_one_ontology") {
    title = "Everything else is a projection"
    statement = "Analytics, forecasts, solvers, event logs and screens read the ontology that actions change, and own no model of their own."
    rationale = "The model is the hard part. Once it is right, a report, a plan and a permission are small and agree with each other."
    rejected_alternatives = {
        glue_between_tools = "Separate stores for records, reports and automation give three answers to one question."
        graph_beside_the_model = "A second knowledge graph for agents drifts from the facts and has no permissions."
    }
    motivated_by = [ref.requirement("one_company_model"), ref.invariant("law_2_one_typed_model")]
    governs = [ref.component("downstream_app"), ref.component("olap"), ref.component("studio")]
}

ael.Decision("live_text_by_default") {
    title = "Live text by default"
    statement = "Written text is shared and live unless a decision depends on its exact wording, and facts are never edited that way."
    rationale = "People write together without conflicts, while concurrent edits to a balance must be ordered and checked."
    rejected_alternatives = {
        merge_everything = "A merged stock count is a number nobody entered."
        lock_everything = "Locks make two people wait to fix a sentence."
    }
    motivated_by = [ref.invariant("actions_for_facts_live_text_for_prose")]
    governs = [ref.component("downstream_app"), ref.component("studio"), ref.component("ts_authoring_sdk")]
}

ael.Decision("integrate_then_take_over") {
    title = "Integrate, then take over"
    statement = "Norn proves its value on read-only data and replaces an existing system one workflow at a time."
    rationale = "A company keeps working through the change, and each step can be undone."
    rejected_alternatives = {
        big_bang_cutover = "One date carries every risk, and the first mistake stops the business."
        change_capture_for_all = "Log-based capture needs database privileges and operations that most sources do not justify."
    }
    motivated_by = [ref.requirement("raw_data_to_governed_action"), ref.invariant("read_first_then_take_over")]
    governs = [ref.component("source_systems"), ref.component("downstream_app")]
}

impl.Bind(ref.invariant("law_1_zero_ci_apps")) {
    verified_by = [
        impl.symbol("project_layout_is_checked_before_source_and_artifact_admission", file = "crates/norn-cli/src/authoring/security_tests.rs", purpose = "Plants a workflow and a frontend in a project and expects both findings.")
        impl.symbol("warm_runs_recheck_source_permissions_and_project_rules", file = "crates/norn-cli/src/local/scenario_tests/reuse.rs")
    ]
    unverified = [impl.Gap { reason = "The check reads local files. A remote cell that receives only compiled artifacts cannot see a workflow in the app repository." }]
}

impl.Bind(ref.invariant("law_3_l0_no_duplicates")) {
    verified_by = [
        impl.symbol("forbid_structural_duplicates_checks_authored_base_original_and_waiver", file = "crates/norn-cli/src/structural_duplicates_tests.rs")
        impl.symbol("a_manifest_is_strict_until_it_opts_out_with_a_warning", file = "crates/norn-cli/src/structural_duplicates_tests.rs")
        impl.symbol("strict_anchoring_requires_a_complete_analysis_and_accepts_empty_findings", file = "crates/norn-cli/src/red_team.rs")
        impl.symbol("anchor_collapse_needs_three_distinct_shapes_on_three_quarters_of_bare_process", file = "crates/norn-checker/src/admission_analysis.rs")
    ]
    unverified = [
        impl.Gap { reason = "Explicit strictAnchoring false in norn.json still opts out with a warning rather than refusing; standalone --source inputs outside any norn.json tree and self-contained artifact bundles that carry their own base skip the default strict anchoring and structural-duplicate checks unless flagged or explicitly enabled." }
        impl.Gap { reason = "The checker warns when most of a domain collapses onto bare core.Process, but it cannot judge whether a specific chosen L0 anchor matches business meaning." }
    ]
}

impl.Bind(ref.invariant("connector_cannot_stop_product")) {
    unverified = [impl.Gap { reason = "norn serve check-services compares the declared service layout. No test kills a live connector under load and watches the product." }]
}

impl.Bind(ref.component("cli").operation("check_project_layout")) {
    code = [impl.symbol("check_layout", file = "crates/norn-cli/src/authoring/project.rs")]
    verified_by = [
        impl.symbol("project_layout_is_checked_before_source_and_artifact_admission", file = "crates/norn-cli/src/authoring/security_tests.rs")
        impl.symbol("project_layout_names_every_separate_stack_file", file = "crates/norn-cli/src/authoring/security_tests.rs")
    ]
    unverified = [impl.Gap { reason = "The check is scoped to the local norn.json project subtree; standalone --source inputs outside any norn.json tree and remote cells receiving only compiled artifacts are not scanned." }]
}

impl.Bind(ref.component("cli").operation("refuse_duplicate_shapes")) {
    code = [impl.symbol("enforce", file = "crates/norn-cli/src/red_team/structural.rs")]
    verified_by = [impl.symbol("whole_project_strict_modes_refuse_exact_and_renamed_reordered_clones", file = "crates/norn-cli/src/structural_duplicates_tests.rs")]
    unverified = [impl.Gap { reason = "The thin-waiver heuristic checks length and specific-word count, not whether a longer distinctFrom reason is truthful." }]
}

impl.Bind(ref.component("cli").operation("draft_from_samples")) {
    code = [impl.symbol("quarantine", file = "crates/norn-cli/src/introspect/laws.rs"), impl.symbol("type_outliers", file = "crates/norn-cli/src/introspect/laws.rs")]
    verified_by = [impl.symbol("dirty_column_majority_infers_type_and_quarantines_outlier", file = "crates/norn-cli/src/introspect/tests.rs")]
}

impl.Bind(ref.component("authoring").operation("guard_module")) {
    code = [impl.symbol("check", file = "crates/norn-authoring/src/compiler/v2/guard.rs")]
    verified_by = [impl.symbol("fixtures_lower_to_golden_payloads_and_probes_under_any_tool_root", file = "crates/norn-authoring/src/compiler/v2/mod.rs", purpose = "Compiles refused fixtures and expects the NORN-V2 code and line for any, class, story, brand cast and suppression.")]
}

impl.Bind(ref.component("checker").operation("attack_the_model")) {
    code = [impl.symbol("analyze_red_team", file = "crates/norn-checker/src/red_team/mod.rs")]
    verified_by = [impl.symbol("typed_sod_packs_admit_and_reject_bypasses", file = "crates/norn-checker/tests/sod_typed_paths.rs")]
}

impl.Bind(ref.component("checker").operation("compare_laws_on_upgrade")) {
    code = [impl.symbol("check_upgrade", file = "crates/norn-checker/src/formal.rs")]
    verified_by = [impl.symbol("child_override_must_preserve_the_nearest_inherited_law", file = "crates/norn-checker/tests/law_proofs.rs")]
}

impl.Bind(ref.invariant("domain_language_first")) {
    verified_by = [
        impl.symbol("fixtures_lower_to_golden_payloads_and_probes_under_any_tool_root", file = "crates/norn-authoring/src/compiler/v2/mod.rs")
        impl.symbol("list_bindings_are_lexical_and_reject_non_declarative_steps", file = "crates/norn-authoring/src/compiler/v2/boundary_tests.rs", purpose = "Refuses mutation, clock reads and other steps that are not data.")
        impl.file("tools/lint/norn-v2-preset.js", purpose = "Lint preset for app repositories. Refuses edits to generated files and brand casts.")
    ]
    unverified = [
        impl.Gap { reason = "Nothing measures expression nesting, so valid source can still read like an intermediate form." }
        impl.Gap { reason = "The lint preset runs only where a project enables it. norn check does not compare a generated file with its source." }
    ]
}

impl.Bind(ref.invariant("infer_plumbing_state_meaning")) {
    verified_by = [
        impl.symbol("inferred_inputs_are_independent_of_write_order", file = "crates/norn-authoring/tests/suites.rs")
        impl.symbol("value_limits_enforce_defaults_overrides_and_hard_ceilings", file = "crates/norn-ir/tests/limit_profile.rs")
        impl.symbol("a_project_check_refuses_today_without_the_project_timezone", file = "crates/norn-cli/src/pack_lock/tests.rs", purpose = "A missing time zone is refused and never defaulted.")
    ]
    unverified = [impl.Gap { reason = "The checker cannot tell that a threshold is a hardcoded business limit or that a refusal name says nothing." }]
}

impl.Bind(ref.invariant("packs_only_tighten")) {
    verified_by = [
        impl.symbol("child_override_must_preserve_the_nearest_inherited_law", file = "crates/norn-checker/tests/law_proofs.rs")
        impl.symbol("independent_components_cannot_expand_foreign_policies", file = "crates/norn-authoring/src/compiler/v2/boundary_tests.rs")
        impl.symbol("an_installed_policy_cannot_widen_a_scoped_role", file = "crates/norn-cli/src/local/scenario_tests.rs")
    ]
    unverified = [impl.Gap { reason = "A project owns its editable copy of a pack. norn pack diff shows a removed condition and does not refuse it." }]
}

impl.Bind(ref.invariant("named_exceptions")) {
    unverified = [impl.Gap { reason = "The typed SDK has no unless form. Exceptions exist only in the IR, so no authored exception carries a rationale or precedence that a check can read." }]
}

impl.Bind(ref.invariant("explicit_survivorship")) {
    unverified = [impl.Gap { reason = "No declaration orders sources and no check notices a mapping that lets the last import win." }]
}

impl.Bind(ref.invariant("resources_used_once")) {
    verified_by = [
        impl.symbol("resting_paths_preserve_deadlocks_and_linear_discharges", file = "crates/norn-cli/src/authoring/security_tests.rs", purpose = "norn check refuses a linear object that can be stranded.")
        impl.symbol("three_state_progress_table", file = "crates/norn-checker/src/consumption_v2.rs", purpose = "Compares progress over every three-state lifecycle.")
        impl.symbol("linear_consumption_excludes_frozen_starts_and_successors", file = "crates/norn-checker/src/v2_mc/tests.rs")
    ]
    unverified = [impl.Gap { reason = "Consumption defaults to unrestricted, and nothing suggests affine or linear for an object that looks like a hold or an approval." }]
}

impl.Bind(ref.invariant("duties_are_separated")) {
    verified_by = [
        impl.symbol("typed_sod_packs_admit_and_reject_bypasses", file = "crates/norn-checker/tests/sod_typed_paths.rs")
        impl.symbol("only_a_matching_creator_comparison_that_refuses_equality_is_credited", file = "crates/norn-checker/src/red_team/sod/v2_guard.rs")
        impl.symbol("reopening_requires_a_fresh_revision_and_independent_approval", file = "crates/norn-cli/src/red_team.rs")
    ]
    unverified = [impl.Gap { reason = "The check compares identities. It cannot see that two accounts belong to one person or that an agent acts for both." }]
}

impl.Bind(ref.invariant("reads_closed_by_default")) {
    verified_by = [
        impl.symbol("check_with_red_team_omits_refused_sets_and_enforces_read_policy_over_base_pool", file = "crates/norn-cli/src/red_team.rs", purpose = "An object without a norn.read policy is refused.")
        impl.symbol("marked_treasury_writes_require_a_reveal_grant", file = "crates/norn-checker/tests/v2_extension.rs", purpose = "A marked flow is refused until a role holds the declassify grant.")
        impl.symbol("signed_view_reads_intersect_the_selected_policy_with_row_and_marking_access", file = "crates/norn-cli/src/local/serve_tests/keyed_view.rs")
    ]
    unverified = [impl.Gap { reason = "The checker cannot tell that a grant is wider than the job needs." }]
}

impl.Bind(ref.invariant("exact_amounts_with_units")) {
    verified_by = [
        impl.symbol("typed_money_requires_a_reachable_currency_and_explicit_additivity", file = "crates/norn-cli/src/authoring/base_packs.rs")
        impl.symbol("monetary_views_require_a_fixed_or_visible_currency", file = "crates/norn-cli/src/authoring/base_packs.rs")
        impl.symbol("unpartitioned_mixed_currency_and_unit_block_until_partitioned", file = "crates/norn-checker/src/answerable.rs")
    ]
    unverified = [impl.Gap { reason = "A plain decimal named amount with no currency source is accepted as an ordinary number." }]
}

impl.Bind(ref.invariant("actions_for_facts_live_text_for_prose")) {
    unverified = [
        impl.Gap { reason = "T.prose is not edited together live. Each save replaces the whole field, and edits by two people are never merged. Without seen, the later save replaces the earlier one with no warning." }
        impl.Gap { reason = "No test covers two people editing one T.prose field at the same time." }
        impl.Gap { reason = "No check notices a text property that holds a status, amount or decision." }
    ]
}

impl.Bind(ref.invariant("dirty_data_stays_visible")) {
    verified_by = [
        impl.symbol("dirty_column_majority_infers_type_and_quarantines_outlier", file = "crates/norn-cli/src/introspect/tests.rs")
        impl.symbol("contradictory_slash_dates_fail_closed_under_majority", file = "crates/norn-cli/src/introspect/tests.rs", purpose = "Contradictory date formats stay text and are never guessed.")
        impl.symbol("compiled_review_survives_correction_commit_and_reopen", file = "crates/norn-tests-runtime/tests/review_journey.rs", purpose = "Reviewed evidence stays out of authoritative reads.")
    ]
    unverified = [impl.Gap { reason = "Quarantine covers drafts and reviewed evidence. No check makes a report show how many rows it left out." }]
}

impl.Bind(ref.invariant("ambiguous_match_asks")) {
    unverified = [impl.Gap { reason = "No shared matching declaration or candidate review exists. An import action can link a guessed record." }]
}

impl.Bind(ref.invariant("read_first_then_take_over")) {
    verified_by = [impl.symbol("connector_effects_require_unique_commands_and_read_only_reconciliation", file = "crates/norn-checker/src/tool_effect.rs", purpose = "A connector command must name a query that reconciles it. Queries cannot be declared as commands.")]
    unverified = [impl.Gap { reason = "The credential is outside the model, so no check proves that a source account is read-only." }]
}

impl.Bind(ref.invariant("data_shape_picks_the_view")) {
    verified_by = [impl.file("apps/studio/test/screen-laws.test.ts", purpose = "Checks every fixed size from 0 to 200 and every presentation, and refuses pills and cards for a collection.")]
    unverified = [impl.Gap { reason = "The limits hold in the Studio renderer. norn check does not apply them to an authored view." }]
}

impl.Bind(ref.invariant("show_before_telling")) {
    unverified = [impl.Gap { reason = "Only a person can judge a screen. Edges and colors that the renderer derives from the model are not checked against it." }]
}
