import ael
import ael.impl
import ael.ref

schema Law[slug: str](ael.Invariant):
    id = slug
    subtype = "norn_law"
    number: int
    today: "enforced" | "partly_enforced" | "review_only"

    check:
        number >= 1 and number <= 7, "Norn has seven laws"

schema AntiPattern[slug: str](ael.Constraint):
    id = slug
    subtype = "anti_pattern"
    category = "policy"
    law: ael.InvariantRef
    signal: str
    instead: str
    caught_by: "compiler" | "checker" | "ci_guard" | "runtime" | "ael" | "review"

    check:
        len(signal) > 0, "An anti-pattern must name the signal that reveals it"
        len(instead) > 0, "An anti-pattern must name the correct move"

schema PlannedCapability[slug: str](ael.Requirement):
    id = slug
    subtype = "planned"
    missing: str

    check:
        len(missing) > 0, "A planned capability must say what is missing"

ael.Requirement("raw_data_to_governed_action") {
    title = "Raw data to governed action"
    statement = "A company turns its raw records into decisions that people and agents can act on under checked rules."
    description = "This is the product. A feature that only stores, only charts or only chats is not finished until it ends in a governed action with a receipt."
}

ael.Requirement("one_company_model") {
    title = "One company model"
    statement = "Operations, accounting, analytics, planning, conversation and agents all read and change the same typed company model."
}

ael.Requirement("change_business_without_engine_build") {
    title = "Change the business without an engine build"
    statement = "A builder changes a domain, rule or screen with the installed CLI and sees it live without CI or a Rust build."
}

ael.Requirement("refuse_illegal_work") {
    title = "Refuse illegal work"
    statement = "Every person, agent and integration gets the same refusal with the same reason when an action breaks a declared rule."
}

ael.Requirement("see_only_what_you_may") {
    title = "See only what you may"
    statement = "A reader learns only what policy permits, including through counts, ranking, errors, history and cached results."
}

ael.Requirement("try_before_commit") {
    title = "Try before commit"
    statement = "A person can test a change on an isolated copy, compare it with reality and then apply or discard it."
}

ael.Requirement("agents_work_for_people") {
    title = "Agents work for people"
    statement = "An agent works under a named person's revocable authority and hands back proposals that a person can approve."
}

ael.Requirement("spaces_rooms_apps") {
    title = "Spaces, rooms and apps together"
    statement = "People move between spaces, rooms, threads, apps and pinned artifacts in one signed workspace without switching products."
}

ael.Requirement("honest_evidence") {
    title = "Honest evidence"
    statement = "A reader of any Norn claim can tell a proof from a test, a sample and an unknown."
}

ael.Requirement("self_hosted_cell") {
    title = "Self-hosted cell"
    statement = "An operator runs a signed durable cell from released binaries on their own machine or their own Rivet engine."
}

PlannedCapability("customer_vpc_package") {
    title = "One-command customer VPC package"
    statement = "A customer installs all of Norn in their own AWS account with private networking, backup and a tested restore."
    missing = "Releases ship Linux binaries with checksums. There is no container image, Terraform module or Helm chart."
}

PlannedCapability("live_source_connectors") {
    title = "Live read-only source connectors"
    statement = "Postgres, Odoo, Zoho and QuickBooks records arrive continuously as observations with provenance, without write access to the source."
    missing = "Odoo and ERPNext have mapping packs and recorded REST fixtures only. Postgres is one SQL dialect in live_introspect.rs with no caller. Zoho and QuickBooks appear only as reference entries in registry/standards."
}

PlannedCapability("solver_in_the_engine") {
    title = "General optimisation in the engine"
    statement = "Any typed model can ask for the lowest-cost or least-disruptive plan and receive a proposal the kernel rechecks."
    missing = "The engine has a bounded capacity decision and scores one declared weighted goal. Neither searches for a plan. The older optimisation and process-mining compilers left the tree in #535."
}

PlannedCapability("omniview_map") {
    title = "Omniview living map"
    statement = "A person sees the whole operation as a living map, scrubs through time and opens a what-if from any point."
    missing = "Planned. The UI authoring guide states design requirements for a company map. No Omniview code is in the repository."
}

PlannedCapability("ambient_agent_overlay") {
    title = "Ambient steerable agent overlay"
    statement = "A person watches an agent work over the live screen, redirects it mid-task and takes control at any time."
    missing = "Room bots, agent leases, reviewed proposals and the MCP executor exist. The UI authoring guide states design requirements for an overlay. No overlay or mid-task steering surface exists."
}

Law("law_1_zero_ci_apps") {
    number = 1
    today = "partly_enforced"
    category = "safety"
    title = "Law 1: zero-CI dynamic apps"
    statement = "Only the Norn engine has CI. Apps, domains, authored screens and SDK consumers change through the installed CLI alone."
    description = "The checker reports NORN-PROJECT-CI for downstream workflow files and NORN-PROJECT-UI for a parallel frontend. A business change must never need a Rust rebuild."
    scope = [ref.component("cli"), ref.component("authoring"), ref.component("downstream_app"), ref.component("engine_ci")]
}

Law("law_2_one_typed_model") {
    number = 2
    today = "partly_enforced"
    category = "consistency"
    title = "Law 2: one typed domain model"
    statement = "Transactions, ledgers, analytics, solvers, forks, security, rooms and agents operate on one canonical typed model and its cell."
    description = "Derived stores such as the lake, search index and analytics segments are projections with a pinned revision. They never become a second source of truth or a second permission system."
    scope = [ref.component("ir"), ref.component("cell"), ref.component("olap"), ref.component("cell_rivet"), ref.component("studio")]
}

Law("law_3_l0_no_duplicates") {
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

Law("law_4_fail_closed_ifc") {
    number = 4
    today = "partly_enforced"
    category = "security"
    title = "Law 4: fail-closed authority and disclosure"
    statement = "The kernel and storage boundary refuse unauthorized actions, reads and agent work through sealed Rust witnesses, whatever the client shows."
    description = "Sealed today: CanonicalKey, CommitSeal, the branded v2 commit stages, VerifiedPrincipal, AdmittedSet, DisclosedField, DisclosedObject and DisclosedRow. Agent work rechecks delegation and revision at claim and at completion."
    scope = [ref.component("kernel"), ref.component("authz"), ref.component("cell"), ref.component("api"), ref.component("olap"), ref.component("cell_rivet")]
    assumes = [ref.assumption("trusted_host")]
}

Law("law_5_spatial_conversational") {
    number = 5
    today = "partly_enforced"
    category = "consistency"
    title = "Law 5: one spatial and conversational surface"
    statement = "Spaces hold rooms and apps, rooms hold threads and artifacts, and a generated artifact is as real as a prebuilt app."
    description = "Omniview and the ambient overlay are projections of the same records with the same permissions. Neither may own a store, a workflow engine or a login."
    scope = [ref.component("studio"), ref.component("editable_packs")]
}

Law("law_6_no_theater") {
    number = 6
    today = "partly_enforced"
    category = "safety"
    title = "Law 6: no verification theater"
    statement = "Every assurance claim names one of six evidence classes, and no proof repeats its own code or accepts a precomputed boolean."
    description = "The classes are checked proof, exhaustive finite, structural, runtime enforced, sampled and unknown. The assurance report keeps release_composition at not-implemented, so nobody may say that Norn as a whole is proved."
    scope = [ref.component("assurance"), ref.component("guard"), ref.component("engine_ci")]
}

Law("law_7_customer_sovereign") {
    number = 7
    today = "review_only"
    category = "security"
    title = "Law 7: customer-cloud sovereign"
    statement = "A customer runs all of Norn inside their own network, and no feature requires sending data to a Norn-operated service."
    description = "Model and OCR providers are optional, chosen by the customer and off by default. A default that reaches a Norn host is a defect."
    scope = [ref.component("cli"), ref.component("cell_rivet"), ref.component("studio")]
}

ael.Invariant("ring0_purity") {
    category = "safety"
    title = "Ring 0 stays pure"
    statement = "IR, core, checker, authorization and kernel crates never depend on storage, network, analytics or host crates."
    scope = [ref.component("ir"), ref.component("core"), ref.component("checker"), ref.component("authz"), ref.component("kernel")]
}

ael.Invariant("replay_is_harmless") {
    category = "consistency"
    title = "Replay is harmless"
    statement = "Repeating a command with the same key and content returns the first receipt, and different content under that key is refused."
    scope = [ref.component("kernel"), ref.component("cell")]
}

ael.Invariant("fork_never_leaks") {
    category = "consistency"
    title = "A fork never leaks"
    statement = "Writes in a fork never reach the main world, and a stale fork cannot be merged after main moves."
    scope = [ref.component("cell"), ref.component("cell").state("forks"), ref.component("studio")]
}

ael.Invariant("solver_only_proposes") {
    category = "safety"
    title = "A solver only proposes"
    statement = "A solver or model output changes nothing until the kernel rechecks it as an ordinary action from an authorized person."
    scope = [ref.component("api"), ref.component("downstream_app")]
}

ael.Invariant("connector_cannot_stop_product") {
    category = "liveness"
    title = "A connector cannot stop the product"
    statement = "Stopping, restarting or breaking any connector leaves sign-in, reads and saves available and shows the source as disconnected."
    scope = [ref.component("cli"), ref.component("source_systems")]
}

ael.Invariant("engine_repo_is_public") {
    category = "security"
    title = "The engine repository is public"
    statement = "No company name, business pack or secret enters norn-oss, its pull requests or its CI logs."
    scope = [ref.component("engine_ci")]
}

AntiPattern("downstream_ci_workflow") {
    title = "CI scaffolded for an app"
    statement = "An agent adds a workflow, build pipeline or engine compile step to a downstream Norn app."
    law = ref.invariant("law_1_zero_ci_apps")
    signal = "A .github/workflows file, a Dockerfile for the app or a cargo command inside a project with norn.json."
    instead = "Run norn check, norn test and an authorized norn cell plan with the installed CLI."
    caught_by = "checker"
    scope = [ref.component("downstream_app")]
}

AntiPattern("parallel_frontend") {
    title = "A second frontend"
    statement = "An agent builds a React, HTML or login screen beside the signed Studio surface."
    law = ref.invariant("law_5_spatial_conversational")
    signal = "JSX, a framework dependency, a new login or hardcoded records in an app."
    instead = "Declare a typed view or page. Record a missing control as a shared renderer gap."
    caught_by = "checker"
    scope = [ref.component("downstream_app"), ref.component("studio")]
}

AntiPattern("bolted_on_stack") {
    title = "A bolted-on stack"
    statement = "An agent adds a separate database, Python service, external lake or webhook glue as a second source of truth."
    law = ref.invariant("law_2_one_typed_model")
    signal = "A new store that accepts writes of business facts, or a permission check outside the cell."
    instead = "Land source rows as observations and change business facts only through typed actions."
    caught_by = "review"
    scope = [ref.component("cell"), ref.component("olap"), ref.component("downstream_app")]
}

AntiPattern("anchor_everything_to_process") {
    title = "Meaningless L0 anchor"
    statement = "An agent attaches every object to core.Process because that satisfies strict anchoring."
    law = ref.invariant("law_3_l0_no_duplicates")
    signal = "Most objects in a domain implement the same L0 interface."
    instead = "Choose by meaning: a courier is an Agent, a parcel a Resource, a payout a Commitment, a delivery an EconomicEvent."
    caught_by = "review"
    scope = [ref.component("downstream_app"), ref.component("ontology")]
}

AntiPattern("duplicate_concept") {
    title = "A renamed duplicate concept"
    statement = "An agent creates Customer2 or ClientAccount with the shape of an object that already exists."
    law = ref.invariant("law_3_l0_no_duplicates")
    signal = "NORN-STRUCTURAL-DUPLICATE, or a distinctFrom waiver with a vague reason."
    instead = "Reuse or extend the existing object. Waive only for records that are governed separately, and say how."
    caught_by = "checker"
    scope = [ref.component("ontology"), ref.component("downstream_app")]
}

AntiPattern("business_content_in_engine") {
    title = "Business content in the engine"
    statement = "An agent adds a company model, vertical pack or company name to the public engine repository."
    law = ref.invariant("engine_repo_is_public")
    signal = "A new app or business pack, or a type such as PurchaseOrder, in norn-oss."
    instead = "Keep domain packs and company models in downstream repositories and install them with the CLI."
    caught_by = "ci_guard"
    scope = [ref.component("engine_ci"), ref.component("editable_packs"), ref.component("ontology")]
}

AntiPattern("hidden_in_the_client") {
    title = "Security by hiding"
    statement = "An agent hides a field, row or button in the client and treats it as authorization."
    law = ref.invariant("law_4_fail_closed_ifc")
    signal = "A role check in Studio code with no matching policy, marking or refusal in the cell."
    instead = "Declare access and markings in the model, then test the same request with an unauthorized actor."
    caught_by = "review"
    scope = [ref.component("studio"), ref.component("downstream_app")]
}

AntiPattern("syntax_matcher_as_security") {
    title = "String matching as security"
    statement = "An agent adds a regex or syn matcher to detect a bypass that a private constructor would make impossible."
    law = ref.invariant("law_4_fail_closed_ifc")
    signal = "A new guard that searches source text for a forbidden call."
    instead = "Make the witness constructor private so that the bypass does not compile."
    caught_by = "review"
    scope = [ref.component("guard"), ref.component("kernel")]
}

AntiPattern("autonomous_agent_write") {
    title = "An agent that approves itself"
    statement = "An agent commits, merges a fork or approves its own proposal without a live human grant."
    law = ref.invariant("law_4_fail_closed_ifc")
    signal = "An agent credential with an approve action, or a proposal applied without a human receipt."
    instead = "Record a proposal. A person with the right approves it through the ordinary action."
    caught_by = "runtime"
    scope = [ref.component("cell_rivet"), ref.component("studio")]
}

AntiPattern("mirror_lemma") {
    title = "A proof that repeats the code"
    statement = "An agent adds a contract that restates the function body or takes the conclusion as a boolean argument."
    law = ref.invariant("law_6_no_theater")
    signal = "An ensures clause equal to the body, or a parameter named is_valid or allowed."
    instead = "Prove a relation over real boundary data, and add a fault control that breaks the caller."
    caught_by = "review"
    scope = [ref.component("assurance"), ref.component("kernel")]
}

AntiPattern("bare_verified") {
    title = "The bare word verified"
    statement = "An agent reports verified, proven or production-ready without naming the evidence class and its limits."
    law = ref.invariant("law_6_no_theater")
    signal = "Verified in a pull request, deck or status note with no evidence class."
    instead = "Write, for example, sampled: 12 journeys, or checked proof of one version comparison."
    caught_by = "review"
    scope = [ref.component("assurance"), ref.component("engine_ci")]
}

AntiPattern("forced_saas_egress") {
    title = "A forced SaaS dependency"
    statement = "An agent makes a feature depend on a Norn-operated or third-party service that a customer cannot replace or switch off."
    law = ref.invariant("law_7_customer_sovereign")
    signal = "A hardcoded norn.cloud host, a mandatory model API key or default outbound telemetry."
    instead = "Make the endpoint configurable, default it to off and keep the feature useful without it."
    caught_by = "review"
    scope = [ref.component("cell_rivet"), ref.component("studio"), ref.component("cli")]
}

AntiPattern("connector_with_write_access") {
    title = "A connector that can write"
    statement = "An agent requests write scopes, or runs a connector inside the cell process, for a read-only source."
    law = ref.invariant("connector_cannot_stop_product")
    signal = "A source credential that can insert, or a cell that restarts with its connector."
    instead = "Use a read-only account in a separate process that hands observations over through a durable queue."
    caught_by = "review"
    scope = [ref.component("source_systems"), ref.component("reconcile")]
}

ael.Component("downstream_app") {
    external = True
    runtime = "typed_source_installed_into_a_cell"
    title = "Downstream Norn app"
    statement = "A company's own typed domain, rules and screens, kept in its own repository and installed into its cell."
    uses = [ael.Use(ref.component("cli")) { purpose = "Checks, tests, plans and applies definitions without CI." }]
    preserves = [ref.invariant("law_3_l0_no_duplicates")]
}

ael.Component("source_systems") {
    external = True
    title = "Source systems"
    statement = "The Postgres, Odoo, Zoho, QuickBooks, ERPNext, Shopify and WhatsApp systems a company already runs."
}

ael.Component("rivet_engine") {
    external = True
    runtime = "self_hosted_actor_engine"
    title = "Rivet engine"
    statement = "Places one actor per cell and commits its SQLite writes to a majority of engine instances."
}

ael.Component("datafusion_engine") {
    external = True
    runtime = "in_process_rust_crate"
    title = "Apache DataFusion"
    statement = "Plans and executes read-only analytical queries inside the Norn process."
}

ael.Component("model_provider") {
    external = True
    title = "Model or OCR provider"
    statement = "An optional language, embedding or OCR service that the customer selects and may leave off."
}

ael.Component("canonical") {
    title = "Canonical bytes"
    statement = "Turns every value into one canonical byte form for hashing and identity."
    forbids = [ref.component("cell"), ref.component("api"), ref.component("cli")]
}

ael.Component("ir") {
    title = "Typed IR"
    statement = "Defines the one typed form of entities, rules, actions, policies, mappings and views."
    uses = [ref.component("canonical")]
    forbids = [
        ael.Forbid(ref.component("cell")) { per = [ref.invariant("ring0_purity")] }
        ael.Forbid(ref.component("api")) { per = [ref.invariant("ring0_purity")] }
        ael.Forbid(ref.component("olap")) { per = [ref.invariant("ring0_purity")] }
        ael.Forbid(ref.component("kernel")) { reason = "The IR describes decisions. It never makes them." }
    ]
    satisfies = [ref.requirement("one_company_model")]
    preserves = [ref.invariant("ring0_purity"), ref.invariant("law_2_one_typed_model")]
}

ael.Component("match_tables") {
    title = "Decision tables"
    statement = "Checks decision tables for missing and overlapping cases and compiles them to bounded lookups."
    uses = [ref.component("ir")]
}

ael.Component("core") {
    title = "Typed Core"
    statement = "Checks and evaluates business logic with exact numbers, guaranteed termination and a fuel budget."
    uses = [ref.component("canonical"), ref.component("ir"), ref.component("match_tables")]
    forbids = [
        ael.Forbid(ref.component("cell")) { per = [ref.invariant("ring0_purity")] }
        ael.Forbid(ref.component("api")) { per = [ref.invariant("ring0_purity")] }
        ael.Forbid(ref.component("olap")) { per = [ref.invariant("ring0_purity")] }
    ]
    preserves = [ref.invariant("ring0_purity")]
}

ael.Component("expr") {
    title = "Expression shim"
    statement = "Re-exports the surviving fuel and time symbols from Core for older callers and holds no logic."
    uses = [ref.component("core")]
}

ael.Component("cert") {
    title = "Certificate checker"
    statement = "Rechecks a proof certificate against the exact program it was issued for."
    uses = [ref.component("canonical"), ref.component("ir")]
}

ael.Component("datalog") {
    title = "Datalog engine"
    statement = "Derives facts to a fixed point for reachability, information-flow and coverage questions."
    uses = [ref.component("canonical"), ref.component("ir")]
}

ael.Component("model_checker") {
    title = "Bounded model checker"
    statement = "Explores every reachable state of a bounded workflow and returns a counterexample trace."
    uses = [ref.component("core"), ref.component("ir")]
}

ael.Component("checker") {
    title = "Admission checker"
    statement = "Admits a whole set of definitions with a content-addressed receipt or refuses it with precise diagnostics."
    uses = [
        ref.component("canonical"), ref.component("cert"), ref.component("core"), ref.component("datalog")
        ref.component("expr"), ref.component("ir"), ref.component("model_checker")
    ]
    forbids = [
        ael.Forbid(ref.component("kernel")) { reason = "The kernel depends on the checker, never the reverse." }
        ael.Forbid(ref.component("cell")) { per = [ref.invariant("ring0_purity")] }
        ael.Forbid(ref.component("api")) { per = [ref.invariant("ring0_purity")] }
        ael.Forbid(ref.component("olap")) { per = [ref.invariant("ring0_purity")] }
    ]
    satisfies = [ref.requirement("refuse_illegal_work")]
    preserves = [ref.invariant("ring0_purity"), ref.invariant("law_3_l0_no_duplicates")]
}

ael.Component("projections") {
    title = "Pure projections"
    statement = "Derives SQLite tables, Cedar schemas, lifecycle diagrams and MCP tool lists from the IR."
    uses = [ref.component("ir")]
}

ael.Component("authz") {
    title = "Authorization"
    statement = "Compiles access rules to Cedar and decides every request with default denial."
    uses = [ref.component("ir"), ref.component("projections")]
    forbids = [
        ael.Forbid(ref.component("cell")) { per = [ref.invariant("ring0_purity")] }
        ael.Forbid(ref.component("api")) { per = [ref.invariant("ring0_purity")] }
    ]
    satisfies = [ref.requirement("see_only_what_you_may")]
    preserves = [ref.invariant("ring0_purity"), ref.invariant("law_4_fail_closed_ifc")]
}

ael.Component("builtins") {
    title = "Host functions"
    statement = "Registers the small pinned set of functions that a host may offer to a program."
    uses = [ref.component("ir")]
}

ael.Component("kernel") {
    title = "Decision kernel"
    statement = "Decides whether an action may commit and returns its effects without doing any input or output."
    uses = [ref.component("authz"), ref.component("checker"), ref.component("core"), ref.component("expr"), ref.component("ir")]
    forbids = [
        ael.Forbid(ref.component("cell")) { per = [ref.invariant("ring0_purity")] }
        ael.Forbid(ref.component("api")) { per = [ref.invariant("ring0_purity")] }
        ael.Forbid(ref.component("olap")) { per = [ref.invariant("ring0_purity")] }
        ael.Forbid(ref.component("rivet_engine")) { per = [ref.invariant("ring0_purity")] }
    ]
    satisfies = [ref.requirement("refuse_illegal_work"), ref.requirement("raw_data_to_governed_action")]
    preserves = [ref.invariant("ring0_purity"), ref.invariant("law_4_fail_closed_ifc"), ref.invariant("replay_is_harmless")]
}

ael.Component("cell") {
    title = "Cell store"
    statement = "Keeps one company's ordered commits, facts, markings, forks and receipts in one SQLite cell."
    uses = [ref.component("checker"), ref.component("ir"), ref.component("builtins"), ref.component("kernel"), ref.component("projections")]
    forbids = [
        ael.Forbid(ref.component("olap")) { per = [ref.invariant("law_2_one_typed_model")], reason = "Analytics derives from the cell. The cell never depends on analytics." }
        ael.Forbid(ref.component("api")) { reason = "Transport depends on storage, never the reverse." }
    ]
    satisfies = [ref.requirement("one_company_model"), ref.requirement("try_before_commit"), ref.requirement("see_only_what_you_may")]
    preserves = [
        ref.invariant("law_2_one_typed_model"), ref.invariant("law_4_fail_closed_ifc")
        ref.invariant("replay_is_harmless"), ref.invariant("fork_never_leaks")
    ]
}

ael.Component("olap") {
    title = "Analytics engine"
    statement = "Answers governed questions with DataFusion over snapshots of the cell and propagates information-flow labels."
    uses = [ref.component("cell"), ref.component("checker"), ref.component("core"), ref.component("ir"), ref.component("datafusion_engine")]
    forbids = [ael.Forbid(ref.component("api")) { reason = "Hosts call analytics, never the reverse." }]
    satisfies = [ref.requirement("one_company_model")]
    preserves = [ref.invariant("law_2_one_typed_model"), ref.invariant("law_4_fail_closed_ifc")]
}

ael.Component("ui_checker") {
    title = "UI checker"
    statement = "Refuses a screen whose bindings, actions or widgets do not match the admitted model."
    uses = [ref.component("checker"), ref.component("core"), ref.component("datalog"), ref.component("expr"), ref.component("ir")]
}

ael.Component("api") {
    title = "Cell runtime and HTTP API"
    statement = "Serves reads, actions, views, goals, decisions, live updates and MCP over one authorized cell runtime."
    uses = [
        ref.component("cell"), ref.component("olap"), ref.component("checker"), ref.component("ui_checker")
        ref.component("kernel"), ref.component("ir"), ref.component("cell_wasm")
    ]
    forbids = [ael.Forbid(ref.component("cell_rivet")) { reason = "The runtime is portable. Rivet is one thin host of it." }]
    implements = [ref.interface("cell_http_api")]
    satisfies = [ref.requirement("raw_data_to_governed_action"), ref.requirement("see_only_what_you_may")]
    preserves = [ref.invariant("law_4_fail_closed_ifc"), ref.invariant("solver_only_proposes")]
}

ael.Component("cell_rivet") {
    runtime = "rivet_actor_runner"
    title = "Rivet runner"
    statement = "Hosts one actor per tenant cell plus opt-in analytics, search, agent and Git actors."
    description = "Each extra actor is off until the operator sets its switch, for example NORN_AGENTS_ENABLED. There is no solver actor."
    uses = [
        ref.component("api"), ref.component("canonical"), ref.component("cell"), ref.component("kernel")
        ael.Use(ref.component("rivet_engine")) { purpose = "Places actors and stores their SQLite pages durably." }
    ]
    implements = [ref.interface("cell_http_api")]
    satisfies = [ref.requirement("agents_work_for_people"), ref.requirement("self_hosted_cell")]
    preserves = [ref.invariant("law_2_one_typed_model"), ref.invariant("law_4_fail_closed_ifc"), ref.invariant("law_7_customer_sovereign")]
}

ael.Component("cell_wasm") {
    runtime = "browser_wasm"
    title = "Browser cell"
    statement = "Previews an action on a pinned snapshot in the browser and never issues a receipt."
    uses = [ref.component("checker"), ref.component("core"), ref.component("ir"), ref.component("kernel"), ref.component("authz")]
}

ael.Component("checker_wasm") {
    runtime = "browser_wasm"
    title = "Browser checker"
    statement = "Runs the same admission checker in the browser through a JSON interface."
    uses = [ref.component("checker"), ref.component("core"), ref.component("ir"), ref.component("projections"), ref.component("ui_checker")]
}

ael.Component("authoring") {
    title = "Authoring compiler"
    statement = "Compiles typed TypeScript declarations to canonical IR without running user callbacks."
    uses = [ref.component("ir"), ref.component("canonical")]
    forbids = [
        ael.Forbid(ref.component("kernel")) { reason = "Compiling a definition grants it no authority." }
        ael.Forbid(ref.component("cell")) { reason = "Compilation never reads company data." }
    ]
    satisfies = [ref.requirement("change_business_without_engine_build")]
    preserves = [ref.invariant("law_1_zero_ci_apps")]
}

ael.Component("cli") {
    title = "Norn CLI"
    statement = "Gives builders one binary to add packs, check, test, serve, plan, apply, back up and restore."
    uses = [ref.component("ir"), ref.component("api"), ref.component("authoring"), ref.component("checker_wasm")]
    satisfies = [ref.requirement("change_business_without_engine_build"), ref.requirement("self_hosted_cell")]
    preserves = [
        ref.invariant("law_1_zero_ci_apps"), ref.invariant("law_3_l0_no_duplicates")
        ref.invariant("law_7_customer_sovereign"), ref.invariant("connector_cannot_stop_product")
    ]
}

ael.Component("ts_authoring_sdk") {
    title = "TypeScript authoring SDK"
    statement = "Provides the typed declarations that builders write and the generated client they call."
}

ael.Component("client_sdk") {
    title = "Client SDKs"
    statement = "Expose the cell API to TypeScript and Python callers from the published OpenAPI contract."
    consumes = [ref.interface("cell_http_api")]
}

ael.Component("reconcile") {
    title = "Resource reconciler"
    statement = "Drives external resources toward a declared state with crash-safe steps, adoption and drift detection."
}

ael.Component("ontology") {
    title = "Ontology registry"
    statement = "Holds the L0 foundation, the archived business packs and the recorded connector mappings."
    preserves = [ref.invariant("law_3_l0_no_duplicates")]
}

ael.Component("editable_packs") {
    title = "Editable engine packs"
    statement = "Offer copyable typed sources for lake intake, code governance and the Studio interface."
    preserves = [ref.invariant("law_5_spatial_conversational")]
}

ael.Component("studio") {
    runtime = "exact_contracts_and_bun_host"
    title = "Exact Studio"
    statement = "Presents rooms, inbox, apps, pinned artifacts, forks and the ontology over signed cell reads and actions."
    consumes = [ref.interface("cell_http_api")]
    satisfies = [ref.requirement("spaces_rooms_apps"), ref.requirement("try_before_commit"), ref.requirement("agents_work_for_people")]
    preserves = [
        ref.invariant("law_2_one_typed_model"), ref.invariant("law_5_spatial_conversational")
        ref.invariant("law_7_customer_sovereign"), ref.invariant("fork_never_leaks")
    ]
}

ael.Component("assurance") {
    title = "Assurance evidence"
    statement = "Holds the five promises, feature contracts, proof harnesses and protocol models behind every claim."
    satisfies = [ref.requirement("honest_evidence")]
    preserves = [ref.invariant("law_6_no_theater")]
}

ael.Component("guard") {
    title = "Engine gate"
    statement = "Enforces crate boundaries, proof enrollment, mediation and evidence rules through norn-gate."
    satisfies = [ref.requirement("honest_evidence")]
    preserves = [ref.invariant("law_6_no_theater")]
}

ael.Component("test_support") {
    title = "Engine test support"
    statement = "Provides shared state-machine templates and the consolidated engine test binaries."
}

ael.Component("engine_ci") {
    title = "Engine CI"
    statement = "Runs guards, proofs, tests and releases for the engine repository and for nothing downstream."
    preserves = [ref.invariant("law_1_zero_ci_apps"), ref.invariant("law_6_no_theater"), ref.invariant("engine_repo_is_public")]
}

ael.Interface("cell_http_api") {
    mechanism = "api"
    title = "Signed cell API"
    statement = "Carries signed, scoped reads and idempotent actions for one organization and environment."
    compatibility = "Operations are pinned in sdks/openapi and checked in both directions against verification/engine/contracts.toml."
    preserves = [ref.invariant("law_4_fail_closed_ifc")]
}

ael.State(ref.component("cell"), "ledger") {
    form = "log"
    persistence = "replicated"
    access = "owner_only"
    concurrency = "append_only"
    title = "Commit ledger"
    statement = "The hash-chained order of accepted commits is the only source of truth for a cell."
    description = "Replicated on Rivet, where a commit returns after a majority fsync and the whole history is checked each time a cell opens. A plain norn serve cell is durable on one disk."
    preserves = [ref.invariant("replay_is_harmless")]
}

ael.State(ref.component("cell"), "forks") {
    form = "store"
    persistence = "memory"
    access = "owner_only"
    derived_from = ref.component("cell").state("ledger")
    title = "What-if forks"
    statement = "Each fork copies the cell at a pinned ledger head and ends as promoted, discarded or expired."
    description = "The native engine opens a fork in memory. A fork can also be exported to and reopened from its own file."
    preserves = [ref.invariant("fork_never_leaks")]
}

ael.State(ref.component("cell_rivet"), "agent_leases") {
    form = "store"
    persistence = "replicated"
    access = "owner_only"
    title = "Agent work ledger"
    statement = "Records delegations, exclusive thread leases, due wakes and proposals for each tenant's agents."
    preserves = [ref.invariant("law_4_fail_closed_ifc")]
}

ael.State(ref.component("cell_rivet"), "derived_segments") {
    form = "store"
    persistence = "disk"
    access = "owner_only"
    derived_from = ref.component("cell").state("ledger")
    title = "Search and analytics segments"
    statement = "Immutable segments serve search and analytics after each row is rechecked against the live cell."
    preserves = [ref.invariant("law_2_one_typed_model")]
}

ael.Operation(ref.component("authoring"), "compile_source") {
    title = "Compile source"
    statement = "Compiles typed source to canonical IR and refuses anything it cannot represent as data."
    satisfies = [ref.requirement("change_business_without_engine_build")]
}

ael.Operation(ref.component("checker"), "admit_definitions") {
    title = "Admit definitions"
    statement = "Checks a complete set of definitions and returns a content-addressed receipt or a list of findings."
    post = ["The receipt names the exact definitions, scope and bases that were checked."]
    errors = {
        Refused = "At least one finding blocks admission. Nothing is installed."
        AnalysisUnavailable = "Strict analysis could not finish. Treat it as refused, never as clean."
    }
    preserves = [ref.invariant("law_3_l0_no_duplicates")]
}

ael.Operation(ref.component("kernel"), "authorize_and_seal") {
    title = "Authorize and seal"
    statement = "Checks the grant, then moves a proposed commit through version and invariant checks to a seal that storage requires."
    description = "The action code checks the grant. The Proposed, Authorized and Checked types enforce the order of the commit steps and do not look for a grant."
    pre = ["The principal comes from a verified token, not from the request body."]
    post = ["Only a sealed commit can be written.", "The versions read are the versions fenced."]
    errors = {
        Denied = "No grant covers this principal, action and scope. The caller learns nothing about the row."
        RebaseRequired = "Another commit changed a version that this decision read. Read again and decide again."
        InvariantBroken = "The result would break a declared law. State is unchanged."
    }
    preserves = [ref.invariant("law_4_fail_closed_ifc"), ref.invariant("replay_is_harmless")]
}

ael.Operation(ref.component("cell"), "read_governed") {
    title = "Governed read"
    statement = "Returns only disclosed rows and fields, and answers uniformly when a row is missing or withheld."
    reads = [ref.component("cell").state("ledger")]
    preserves = [ref.invariant("law_4_fail_closed_ifc")]
}

ael.Operation(ref.component("cell"), "fork") {
    title = "Fork the cell"
    statement = "Creates an isolated copy pinned to a ledger head and refuses a head that is no longer current."
    reads = [ref.component("cell").state("ledger")]
    writes = [ref.component("cell").state("forks")]
    errors = { ForkClosed = "The fork was promoted, discarded or expired. Create a new one." }
    preserves = [ref.invariant("fork_never_leaks")]
}

ael.Operation(ref.component("cell"), "restore") {
    title = "Restore a backup"
    statement = "Rebuilds a cell from a backup and refuses tampered, truncated or drifted history."
    writes = [ref.component("cell").state("ledger")]
    preserves = [ref.invariant("replay_is_harmless")]
}

ael.Operation(ref.component("olap"), "check_view_labels") {
    title = "Check view labels"
    statement = "Computes the information-flow label of an analytical result, including what its filters reveal."
    preserves = [ref.invariant("law_4_fail_closed_ifc")]
}

ael.Operation(ref.component("api"), "apply_capacity_choice") {
    title = "Apply a capacity choice"
    statement = "Rechecks a selected staffing alternative and commits it as an ordinary authorized action."
    preserves = [ref.invariant("solver_only_proposes")]
}

ael.Operation(ref.component("api"), "evaluate_goal") {
    title = "Evaluate a weighted goal"
    statement = "Scores one declared goal over the rows the caller may read, with weights inside their declared bounds."
    post = ["Nothing is stored. The declared weights stay as they were."]
    errors = {
        Withheld = "An objective is withheld from the caller. The answer matches an unknown goal and carries no partial score."
        SnapshotMoved = "The objective views answered at different snapshots. Read again."
    }
    preserves = [ref.invariant("law_4_fail_closed_ifc"), ref.invariant("solver_only_proposes")]
}

ael.Operation(ref.component("api"), "reveal_views") {
    title = "Open protected reports"
    statement = "Opens up to eight views at one snapshot for a stated reason, or opens none of them."
    post = ["The person, reason, views and markings are recorded before any value is returned."]
    preserves = [ref.invariant("law_4_fail_closed_ifc")]
}

ael.Operation(ref.component("cell_rivet"), "agent_propose") {
    title = "Agent proposes"
    statement = "Accepts a proposal only from the current lease holder while the delegation and revision still hold."
    reads = [ref.component("cell_rivet").state("agent_leases")]
    writes = [ref.component("cell_rivet").state("agent_leases")]
    post = ["The proposal stays in the agent ledger until a person reviews it.", "Recording it publishes nothing and merges nothing."]
    errors = { Fenced = "The lease expired, was handed over or the delegation was revoked. The work is discarded." }
    preserves = [ref.invariant("law_4_fail_closed_ifc")]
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

ael.Flow("agent_to_human_approval") {
    mode = "pipeline"
    title = "Agent work to human approval"
    statement = "A delegated agent claims a thread, proposes a change and waits for a person to approve it."
    trigger = "A room message or a due wake."
    steps = [
        "The agent claims an exclusive lease under the delegating person"
        ref.component("cell").operation("read_governed")
        ref.component("cell_rivet").operation("agent_propose")
        "The person sees the proposal in the inbox and confirms or declines"
        ref.component("kernel").operation("authorize_and_seal")
    ]
    satisfies = [ref.requirement("agents_work_for_people")]
    preserves = [ref.invariant("law_4_fail_closed_ifc")]
}

ael.Flow("optimise_safely") {
    mode = "pipeline"
    subtype = "planned"
    title = "Optimise safely (planned)"
    statement = "Planned: a solver proposes a plan on a fork, a person compares it and the kernel rechecks what is applied."
    description = "No solver exists yet, see solver_in_the_engine. The capacity choice that exists today is the separate apply_capacity_choice operation."
    trigger = "A person asks for a better plan."
    steps = [
        ref.component("cell").operation("fork")
        "The solver returns status, bound, gap and proposed moves"
        "The person compares the fork with the main world"
        ref.component("kernel").operation("authorize_and_seal")
    ]
    preserves = [ref.invariant("solver_only_proposes"), ref.invariant("fork_never_leaks")]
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

ael.Decision("one_cell_per_company_scope") {
    title = "One cell per organization and environment"
    statement = "One SQLite cell with a single writer owns all facts of one organization and environment."
    rationale = "One ordered history makes ledgers, permissions, forks and replay agree without distributed transactions."
    rejected_alternatives = {
        erp_plus_lake_plus_glue = "Three systems hold three truths and three permission models, and the joins between them leak or drift."
        service_per_domain = "A sale that touches stock, cash and a commission would need a saga for one ordinary event."
    }
    motivated_by = [ref.requirement("one_company_model"), ref.invariant("law_2_one_typed_model")]
    governs = [ref.component("cell"), ref.component("cell_rivet"), ref.component("olap")]
    assumes = [ref.assumption("cell_fits_one_writer")]
}

ael.Decision("types_before_guards") {
    title = "Types before guards"
    statement = "A security boundary is a Rust type with a private constructor, and a source guard only covers what types cannot."
    rationale = "A bypass that does not compile needs no reviewer. A text matcher misses the next spelling."
    rejected_alternatives = { syntax_guards = "A renamed import, a macro or a helper function escapes the pattern." }
    motivated_by = [ref.invariant("law_4_fail_closed_ifc"), ref.invariant("law_6_no_theater")]
    governs = [ref.component("kernel"), ref.component("cell"), ref.component("api"), ref.component("guard")]
}

ael.Decision("self_hosted_rivet") {
    title = "Self-hosted Rivet as cell host"
    statement = "Hosted cells run as actors on a Rivet engine that the operator controls."
    rationale = "The same runner and engine work on our servers and inside a customer's account, so Law 7 needs no second architecture."
    rejected_alternatives = {
        managed_edge_only = "A customer could not run the product in their own network."
        custom_placement_layer = "Writing our own fencing, placement and replicated storage would delay the product for no customer benefit."
    }
    motivated_by = [ref.requirement("self_hosted_cell"), ref.invariant("law_7_customer_sovereign")]
    governs = [ref.component("cell_rivet"), ref.component("api")]
}

ael.Decision("business_content_outside_engine") {
    title = "Public engine, downstream business content"
    statement = "The engine and its ontology foundation are public, while company models and vertical packs live downstream."
    rationale = "Anyone can inspect and self-host the engine, and a company's model stays under that company's control."
    rejected_alternatives = { one_repository = "Company models would share the history, review and release cycle of the engine." }
    motivated_by = [ref.invariant("engine_repo_is_public")]
    governs = [ref.component("engine_ci"), ref.component("editable_packs"), ref.component("ontology"), ref.component("downstream_app")]
}

ael.Tradeoff("strictness_vs_onboarding") {
    title = "Strict anchoring versus fast onboarding"
    statement = "Strict L0 anchoring catches duplicate concepts but slows the first import of a messy source system."
    rationale = "New projects start strict. A project that omits the flag is not, so every real app must state strictAnchoring true before go-live."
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

ael.Assumption("trusted_host") {
    title = "Trusted host and storage"
    statement = "The operator protects the process, the raw database files, the clock and the signing keys."
    if_broken = "Policy, disclosure and receipt guarantees cover access through Norn, so they no longer describe the system."
}

ael.Assumption("cell_fits_one_writer") {
    title = "One writer is enough"
    statement = "One organization and environment stays within the write rate of a single SQLite writer."
    if_broken = "Commits queue up and the company must be split across cells with an explicit commitment protocol."
}

impl.Bind(ref.component("canonical")) { owns = [impl.glob("crates/norn-canonical/**")] }
impl.Bind(ref.component("ir")) { owns = [impl.glob("crates/norn-ir/**")] }
impl.Bind(ref.component("match_tables")) { owns = [impl.glob("crates/norn-match/**")] }
impl.Bind(ref.component("core")) { owns = [impl.glob("crates/norn-core/**")] }
impl.Bind(ref.component("expr")) { owns = [impl.glob("crates/norn-expr/**")] }
impl.Bind(ref.component("cert")) { owns = [impl.glob("crates/norn-cert/**")] }
impl.Bind(ref.component("datalog")) { owns = [impl.glob("crates/norn-datalog/**")] }
impl.Bind(ref.component("model_checker")) { owns = [impl.glob("crates/norn-mc/**")] }
impl.Bind(ref.component("checker")) { owns = [impl.glob("crates/norn-checker/**")] }
impl.Bind(ref.component("projections")) { owns = [impl.glob("crates/norn-projections/**")] }
impl.Bind(ref.component("authz")) { owns = [impl.glob("crates/norn-authz/**")] }
impl.Bind(ref.component("builtins")) { owns = [impl.glob("crates/norn-builtins/**")] }
impl.Bind(ref.component("kernel")) { owns = [impl.glob("crates/norn-kernel/**")] }
impl.Bind(ref.component("cell")) { owns = [impl.glob("crates/norn-cell/**")] }
impl.Bind(ref.component("olap")) { owns = [impl.glob("crates/norn-olap-datafusion/**")] }
impl.Bind(ref.component("ui_checker")) { owns = [impl.glob("crates/norn-ui-checker/**")] }
impl.Bind(ref.component("api")) { owns = [impl.glob("crates/norn-api/**")] }
impl.Bind(ref.component("cell_rivet")) { owns = [impl.glob("crates/norn-cell-rivet/**")] }
impl.Bind(ref.component("cell_wasm")) { owns = [impl.glob("crates/norn-cell-wasm/**")] }
impl.Bind(ref.component("checker_wasm")) { owns = [impl.glob("crates/norn-checker-wasm/**")] }
impl.Bind(ref.component("authoring")) { owns = [impl.glob("crates/norn-authoring/**")] }
impl.Bind(ref.component("cli")) { owns = [impl.glob("crates/norn-cli/**")] }
impl.Bind(ref.component("ts_authoring_sdk")) { owns = [impl.glob("tools/norn-ts/**")] }
impl.Bind(ref.component("client_sdk")) { owns = [impl.glob("packages/norn-sdk/**"), impl.glob("sdks/**")] }
impl.Bind(ref.component("reconcile")) { owns = [impl.glob("packages/norn-reconcile/**")] }
impl.Bind(ref.component("ontology")) { owns = [impl.glob("registry/**")] }
impl.Bind(ref.component("editable_packs")) { owns = [impl.glob("packs/**")] }
impl.Bind(ref.component("studio")) { owns = [impl.glob("apps/studio/**")] }
impl.Bind(ref.component("assurance")) { owns = [impl.glob("verification/**"), impl.glob("formal/**")] }
impl.Bind(ref.component("guard")) { owns = [impl.glob("crates/norn-skeleton-guard/**")] }
impl.Bind(ref.component("test_support")) {
    owns = [impl.glob("crates/norn-testkit/**"), impl.glob("crates/norn-tests-core/**"), impl.glob("crates/norn-tests-runtime/**")]
}
impl.Bind(ref.component("engine_ci")) { owns = [impl.glob("scripts/**"), impl.glob("tools/lint/**"), impl.glob("benchmarks/**")] }

impl.Bind(ref.component("rivet_engine")) { packages = ["rivetkit"] }
impl.Bind(ref.component("datafusion_engine")) { packages = ["datafusion"] }

impl.Bind(ref.component("authoring").operation("compile_source")) {
    code = [impl.symbol("compile_source", file = "crates/norn-authoring/src/compiler/v2/mod.rs")]
}
impl.Bind(ref.component("checker").operation("admit_definitions")) {
    code = [
        impl.symbol("check_artifact_set_with_receipt", file = "crates/norn-checker/src/receipt.rs")
        impl.symbol("AdmittedSet", file = "crates/norn-api/src/kernel_set.rs", purpose = "Private fields keep an admitted set unchanged after the check.")
    ]
}
impl.Bind(ref.component("kernel").operation("authorize_and_seal")) {
    code = [
        impl.symbol("Proposed::authorize", file = "crates/norn-kernel/src/commit/mod.rs", purpose = "Fixes the step order. It checks no grant.")
        impl.symbol("Authorized::check", file = "crates/norn-kernel/src/commit/mod.rs")
        impl.symbol("Checked::seal", file = "crates/norn-kernel/src/commit/mod.rs", purpose = "Produces the CommitSeal that the write door consumes.")
        impl.symbol("VerifiedPrincipal::verify", file = "crates/norn-authz/src/request.rs", purpose = "Refuses conflicting identity data. The host authenticates the credential first.")
        impl.symbol("CanonicalKey", file = "crates/norn-kernel/src/commit/canonical_key.rs", purpose = "Private field stops an uncanonical key from reaching a claim.")
        impl.symbol("certify", file = "crates/norn-kernel/src/action_commit/v2_witness.rs", purpose = "Runs the branded v2 stages in one order.")
    ]
}
impl.Bind(ref.component("cell").operation("read_governed")) {
    code = [
        impl.symbol("GovernedReadView::object", file = "crates/norn-cell/src/disclosure/mod.rs")
        impl.symbol("GovernedReadView::list", file = "crates/norn-cell/src/disclosure/mod.rs")
    ]
}
impl.Bind(ref.component("cell").operation("fork")) { code = [impl.symbol("HostStore::fork", file = "crates/norn-cell/src/fork.rs")] }
impl.Bind(ref.component("cell").operation("restore")) {
    code = [impl.symbol("HostStore::restore_from", file = "crates/norn-cell/src/restore.rs")]
    verified_by = [impl.symbol("restore_reproduces_full_state_and_refuses_tampering_or_drift", file = "crates/norn-cell/tests/restore.rs")]
}
impl.Bind(ref.component("olap").operation("check_view_labels")) {
    code = [impl.symbol("check_program_ifc", file = "crates/norn-olap-datafusion/src/v2_view_ifc.rs")]
}
impl.Bind(ref.component("api").operation("apply_capacity_choice")) {
    code = [impl.symbol("apply", file = "crates/norn-api/src/actions/v2/native/capacity.rs")]
}
impl.Bind(ref.component("api").operation("evaluate_goal")) {
    code = [impl.symbol("evaluate_goal", file = "crates/norn-api/src/goal_routes.rs")]
    verified_by = [
        impl.symbol("a_goal_scores_its_objectives_under_declared_and_live_weights", file = "crates/norn-cli/src/local/serve_tests/weighted_goal.rs")
        impl.symbol("a_goal_is_refused_whole_when_one_objective_is_withheld", file = "crates/norn-cli/src/local/serve_tests/weighted_goal.rs")
    ]
}
impl.Bind(ref.component("api").operation("reveal_views")) {
    code = [impl.symbol("reveal_views", file = "crates/norn-api/src/view_routes/opening.rs")]
    verified_by = [impl.symbol("a_report_opens_for_those_who_may_and_tells_nobody_else_of_a_hidden_record", file = "crates/norn-api/tests/opened_reports.rs")]
}
impl.Bind(ref.component("cell_rivet").operation("agent_propose")) {
    code = [impl.symbol("AgentService", file = "crates/norn-cell-rivet/src/agent_actor.rs")]
    verified_by = [impl.symbol("proposals_preserve_attribution_and_bind_scope_room_fork_and_content", file = "crates/norn-cell-rivet/tests/agents.rs")]
}

impl.Bind(ref.invariant("law_1_zero_ci_apps")) {
    verified_by = [
        impl.symbol("project_layout_is_checked_before_source_and_artifact_admission", file = "crates/norn-cli/src/authoring/security_tests.rs", purpose = "Plants a workflow and a frontend in a project and expects both findings.")
        impl.symbol("warm_runs_recheck_source_permissions_and_project_rules", file = "crates/norn-cli/src/local/scenario_tests/reuse.rs")
    ]
    unverified = [impl.Gap { reason = "The check reads local files. A remote cell that receives only compiled artifacts cannot see a workflow in the app repository." }]
}

impl.Bind(ref.invariant("law_2_one_typed_model")) {
    verified_by = [
        impl.symbol("authored_attendance_to_closed_periods_and_capacity", file = "crates/norn-tests-runtime/tests/capacity_journey.rs", purpose = "Compiles one typed source, queries synthetic rows through its view and evaluates a capacity decision. It runs no action.")
        impl.symbol("scoped_storage_authority_and_cell_judgments", file = "crates/norn-cell-rivet/tests/disaggregated_actors.rs", purpose = "Search and Git actors defer to the cell's judgment.")
    ]
    unverified = [
        impl.Gap { reason = "Nothing detects a downstream project that keeps business facts in its own database." }
        impl.Gap { reason = "The capacity test starts from synthetic rows, so the step from a committed action to analytics is not covered by it." }
    ]
}

impl.Bind(ref.invariant("law_3_l0_no_duplicates")) {
    verified_by = [
        impl.symbol("forbid_structural_duplicates_checks_authored_base_original_and_waiver", file = "crates/norn-cli/src/structural_duplicates_tests.rs")
        impl.symbol("strict_anchoring_requires_a_complete_analysis_and_accepts_empty_findings", file = "crates/norn-cli/src/red_team.rs")
    ]
    unverified = [
        impl.Gap { reason = "norn add --init writes strictAnchoring true, but a hand-written norn.json that omits it is treated as false and passes without the check." }
        impl.Gap { reason = "The checker accepts any L0 anchor. It cannot tell that a courier anchored to core.Process has the wrong meaning." }
    ]
}

impl.Bind(ref.invariant("law_4_fail_closed_ifc")) {
    verified_by = [
        impl.symbol("canonical_key_sealing_rejects_glue_mutations", file = "crates/norn-skeleton-guard/src/assurance/mediation/wiring/canonical_key.rs")
        impl.symbol("host_reads_pass_only_the_joint_gate_and_deny_uniformly", file = "crates/norn-api/tests/read_authority.rs")
        impl.symbol("a_marking_answers_the_same_wherever_it_is_stated", file = "crates/norn-api/tests/carried_markings.rs")
        impl.symbol("dispatch_and_completion_recheck_policy_and_revision", file = "crates/norn-cell-rivet/tests/agents.rs")
        impl.symbol("specialized_routes_require_cell_policy_before_forwarding", file = "crates/norn-cell-rivet/tests/disaggregated_actors.rs")
    ]
    unverified = [
        impl.Gap { reason = "End-to-end noninterference for every observer is unknown. The assurance report leaves each whole journey open." }
    ]
}

impl.Bind(ref.invariant("law_5_spatial_conversational")) {
    verified_by = [
        impl.file("apps/studio/test/studio-rooms.test.ts", purpose = "Signed sessions enforce room scope, disclosure and replay.")
        impl.file("apps/studio/test/studio-live-assembly.test.ts", purpose = "The packaged workspace serves rooms and limits requester threads to their members.")
    ]
    unverified = [impl.Gap { reason = "Omniview and the ambient agent overlay do not exist, so only the spaces, rooms, threads and artifacts part is exercised." }]
}

impl.Bind(ref.invariant("law_6_no_theater")) {
    verified_by = [
        impl.file("verification/engine/report.py", purpose = "Rebuilds the assessment and refuses a trace labelled as a proof.")
        impl.file("verification/engine/contracts.toml", purpose = "Names the gap of every layer and the six observers of every feature.")
        impl.file("verification/assurance/Counterexamples.lean", purpose = "Shows that a faulty engine violates each of the five promises.")
    ]
    unverified = [impl.Gap { reason = "No tool reads prose. A deck or a pull request can still say verified without an evidence class." }]
}

impl.Bind(ref.invariant("law_7_customer_sovereign")) {
    unverified = [
        impl.Gap { reason = "No test runs the whole product with outbound network blocked and compares behavior." }
        impl.Gap { reason = "No customer-account package exists, so sovereignty is a property of the design and not yet of a delivery." }
    ]
}

impl.Bind(ref.invariant("ring0_purity")) {
    unverified = [impl.Gap { reason = "Cargo.toml and norn-gate registry boundaries hold this today. AEL adds a second check on imports." }]
}

impl.Bind(ref.invariant("replay_is_harmless")) {
    verified_by = [
        impl.symbol("exact_retries_replay_before_authorization_and_stale_coverage_refuses", file = "crates/norn-kernel/src/action_commit/v2_commit.rs")
        impl.symbol("connector_function_crash_recovery_dedup_and_single_use_commit", file = "crates/norn-cell/tests/v2_connector_receipt.rs")
    ]
}

impl.Bind(ref.invariant("fork_never_leaks")) {
    verified_by = [
        impl.symbol("a_fork_answers_with_its_own_writes_and_reopens_from_its_file", file = "crates/norn-cell/tests/fork_reopen.rs")
        impl.file("formal/spock/cell_fork.spock", purpose = "Models fork isolation, closing and stale tickets. It covers the model, not the Rust code.")
    ]
}

impl.Bind(ref.invariant("solver_only_proposes")) {
    verified_by = [impl.symbol("authored_attendance_to_closed_periods_and_capacity", file = "crates/norn-tests-runtime/tests/capacity_journey.rs", purpose = "Evaluates a capacity decision. It applies nothing.")]
    unverified = [
        impl.Gap { reason = "The linked test evaluates a decision and applies nothing, so the recheck and commit on apply are not covered by it." }
        impl.Gap { reason = "The engine has no general solver. This evidence covers evaluation of the bounded capacity choice only." }
    ]
}

impl.Bind(ref.invariant("connector_cannot_stop_product")) {
    unverified = [impl.Gap { reason = "norn serve check-services compares the declared service layout. No test kills a live connector under load and watches the product." }]
}

impl.Bind(ref.invariant("engine_repo_is_public")) {
    verified_by = [
        impl.file("scripts/ci/business-content.ts", purpose = "Refuses new business packs and business type names. Its allowlist may only shrink.")
        impl.file("scripts/ci/name-gate.ts", purpose = "Refuses private names in tracked files and commit messages.")
        impl.file("scripts/ci/secret-scan.ts")
    ]
}
