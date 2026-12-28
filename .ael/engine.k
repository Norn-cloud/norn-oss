import ael
import ael.impl
import ael.ref
import ext.style

ael.Requirement("raw_data_to_governed_action") {
    title = "Raw data to governed action"
    statement = "A company turns its raw records into decisions that people and agents can act on under checked rules."
    description = "This is the product. A feature that only stores, only charts or only chats is not finished until it ends in a governed action with a receipt."
}

ael.Requirement("one_company_model") {
    title = "One company model"
    statement = "Operations, accounting, analytics, planning, conversation and agents all read and change the same typed company model."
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

style.PlannedCapability("customer_vpc_package") {
    title = "One-command customer VPC package"
    statement = "A customer installs all of Norn in their own AWS account with private networking, backup and a tested restore."
    missing = "Releases ship Linux binaries with checksums. There is no container image, Terraform module or Helm chart."
}

style.PlannedCapability("solver_in_the_engine") {
    title = "General optimisation in the engine"
    statement = "Any typed model can ask for the lowest-cost or least-disruptive plan and receive a proposal the kernel rechecks."
    missing = "The engine has a bounded capacity decision and scores one declared weighted goal. Neither searches for a plan. The older optimisation and process-mining compilers left the tree in #535."
}

style.PlannedCapability("omniview_map") {
    title = "Omniview living map"
    statement = "A person sees the whole operation as a living map, scrubs through time and opens a what-if from any point."
    missing = "Planned. The UI authoring guide states design requirements for a company map. No Omniview code is in the repository."
}

style.PlannedCapability("ambient_agent_overlay") {
    title = "Ambient steerable agent overlay"
    statement = "A person watches an agent work over the live screen, redirects it mid-task and takes control at any time."
    missing = "Room bots, agent leases, reviewed proposals and the MCP executor exist. The UI authoring guide states design requirements for an overlay. No overlay or mid-task steering surface exists."
}

ael.Requirement("trustworthy_fast_change") {
    title = "Fast change that stays correct"
    statement = "A contributor learns within minutes that an engine change is wrong, and deep checks attack the same change every night."
}

ael.Requirement("lawbook_checked_with_code") {
    title = "A lawbook that is checked with the code"
    statement = "Architecture, style and their exceptions live in typed specs that fail CI when the code moves away from them."
}

style.Law("law_2_one_typed_model") {
    number = 2
    today = "partly_enforced"
    category = "consistency"
    title = "Law 2: one typed domain model"
    statement = "Transactions, ledgers, analytics, solvers, forks, security, rooms and agents operate on one canonical typed model and its cell."
    description = "Derived stores such as the lake, search index and analytics segments are projections with a pinned revision. They never become a second source of truth or a second permission system."
    scope = [ref.component("ir"), ref.component("cell"), ref.component("olap"), ref.component("cell_rivet"), ref.component("studio")]
}

style.Law("law_4_fail_closed_ifc") {
    number = 4
    today = "partly_enforced"
    category = "security"
    title = "Law 4: fail-closed authority and disclosure"
    statement = "The kernel and storage boundary refuse unauthorized actions, reads and agent work through sealed Rust witnesses, whatever the client shows."
    description = "Sealed today: CanonicalKey, CheckedBatch, the branded v2 commit stages, VerifiedPrincipal, AdmittedSet, DisclosedField, DisclosedObject and DisclosedRow. Agent work rechecks delegation and revision at claim and at completion."
    scope = [ref.component("kernel"), ref.component("authz"), ref.component("cell"), ref.component("api"), ref.component("olap"), ref.component("cell_rivet")]
    assumes = [ref.assumption("trusted_host")]
}

style.Law("law_5_spatial_conversational") {
    number = 5
    today = "partly_enforced"
    category = "consistency"
    title = "Law 5: one spatial and conversational surface"
    statement = "Spaces hold rooms and apps, rooms hold threads and artifacts, and a generated artifact is as real as a prebuilt app."
    description = "Omniview and the ambient overlay are projections of the same records with the same permissions. Neither may own a store, a workflow engine or a login."
    scope = [ref.component("studio"), ref.component("editable_packs")]
}

style.Law("law_6_no_theater") {
    number = 6
    today = "partly_enforced"
    category = "safety"
    title = "Law 6: no verification theater"
    statement = "Every assurance claim names one of six evidence classes, and no proof repeats its own code or accepts a precomputed boolean."
    description = "The classes are checked proof, exhaustive finite, structural, runtime enforced, sampled and unknown. The assurance report keeps release_composition at not-implemented, so nobody may say that Norn as a whole is proved. Nobody may invent a micro-layer to show an empty gap list, or count unit or route membership as proof of a whole journey."
    scope = [ref.component("assurance"), ref.component("guard"), ref.component("engine_ci")]
}

style.Law("law_7_customer_sovereign") {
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

ael.Invariant("engine_repo_is_public") {
    category = "security"
    title = "The engine repository is public"
    statement = "No company name, business pack or secret enters norn-oss, its pull requests or its CI logs."
    scope = [ref.component("engine_ci")]
}

style.Rule("independent_test_oracle") {
    today = "partly_enforced"
    category = "safety"
    title = "No plain unit or example tests"
    statement = "Engine behavior is held by proofs, protocol models, properties and simulation with an independent oracle, never by an example that restates the code."
    description = """
    The mode is deny, not a slowly shrinking allowance. Accepted oracles are a Verus proof on shipped Rust, a Spock protocol model,
    a Lean composition theorem, exhaustive interleaving search with DPOR, a Hegel property or state machine, seeded VOPR simulation,
    a differential run against another implementation and a published conformance corpus.
    An old example goes only when a sealed type or a proof covers its whole assertion, including errors and conversions.
    Storage reopen, wire format, network, crypto, concurrency, native and WASM parity and live conformance checks stay.
    """
    scope = [ref.component("test_support"), ref.component("assurance"), ref.component("engine_ci")]
}

style.Rule("fast_pr_brutal_nightly") {
    today = "partly_enforced"
    category = "budget"
    title = "Minimal pull request CI, brutal nightly"
    statement = "Pull request CI checks only what the change can affect and aims for under five minutes, while nightly and release runs use the full search budget."
    description = """
    Pull requests run guards, affected fast checks and proofs on warm machine images. Nightly and release run Hegel with 2,000 cases,
    the 2,000-seed VOPR sweep and exhaustive interleavings. Only nightly.yml runs cargo-mutants. A test that a run leaves out is listed with its reason.
    A low-iteration property run on a pull request is not a substitute for the deep run.
    """
    scope = [ref.component("engine_ci")]
}

style.Rule("sealed_states_not_flags") {
    today = "partly_enforced"
    category = "safety"
    title = "Sealed typestates and explicit enums"
    statement = "A lifecycle or capability is a private-constructor witness or a named enum, never two booleans, an option pair or a wildcard dispatch arm."
    description = "A bypass must fail in rustc. The set of syn matchers in the guard should not grow, because a new one means a type is still open."
    scope = [ref.component("kernel"), ref.component("cell"), ref.component("api"), ref.component("authz"), ref.component("guard")]
}

style.Rule("ring0_total_determinism") {
    today = "partly_enforced"
    category = "consistency"
    title = "Total determinism, no ambient world"
    statement = "Decision code terminates and depends only on its arguments, so it never reads a clock, random source, environment or unordered map."
    description = "Entrypoints read configuration once and pass explicit values, clocks and resolvers down. The registry of ambient readers only shrinks."
    scope = [ref.component("core"), ref.component("checker"), ref.component("kernel"), ref.component("canonical"), ref.component("cell")]
}

style.Rule("invariants_always_on") {
    today = "partly_enforced"
    category = "safety"
    title = "Invariants stay on in release"
    statement = "Storage invariants run in release builds, and a breach stops the affected cell without taking down its neighbors."
    description = "Use norn_cell_invariant or an equivalent typed refusal. A debug assertion is not a guarantee."
    scope = [ref.component("cell"), ref.component("cell_rivet")]
}

style.Rule("parsers_not_patterns") {
    today = "review_only"
    category = "security"
    title = "Real parsers over text splitting"
    statement = "A guard that judges code, shell or data uses that language's parser, never a regular expression or a hand-written splitter."
    description = "Use syn and the rustc lexer for Rust, oxc or tsrs for TypeScript and the shfmt tree for shell. Default to an allowlist, because a blocklist misses the next spelling."
    scope = [ref.component("guard"), ref.component("engine_ci"), ref.component("authoring")]
}

style.Rule("rust_and_bun_only") {
    today = "review_only"
    category = "consistency"
    title = "Rust and Bun TypeScript only"
    statement = "New engine code, tools and scripts are Rust or Bun with Effect TypeScript, with no new Python, shell, JVM, ESLint or raw tsc."
    description = "The Python SDK is a product surface. Every other Python or shell file is legacy that may be deleted and never extended."
    scope = [ref.component("engine_ci"), ref.component("guard"), ref.component("reconcile"), ref.component("client_sdk")]
}

style.Rule("typed_before_text") {
    today = "partly_enforced"
    category = "consistency"
    title = "Typed code, then TOML, then JSON, then Markdown"
    statement = "Knowledge lives in the most checkable form that fits, and a mistake made twice becomes a type or a lint instead of a paragraph."
    description = "Generated files say what produced them. Markdown holds orientation and pointers, and no tool reads its configuration from it."
    scope = [ref.component("engine_ci"), ref.component("guard"), ref.component("assurance")]
}

style.Rule("code_without_narration") {
    today = "partly_enforced"
    category = "consistency"
    title = "No narration, suppression or attribution"
    statement = "Source and tests carry no narrative comment, lint suppression or tool attribution, and commits and pull requests carry no attribution footer."
    description = "Names, types and refusal messages explain the code. Derived docs, executable doctests and binding metadata stay."
    scope = [ref.component("engine_ci"), ref.component("guard")]
}

style.AntiPattern("business_content_in_engine") {
    title = "Business content in the engine"
    statement = "An agent adds a company model, vertical pack or company name to the public engine repository."
    law = ref.invariant("engine_repo_is_public")
    signal = "A new app or business pack, or a type such as PurchaseOrder, in norn-oss."
    instead = "Keep domain packs and company models in downstream repositories and install them with the CLI."
    caught_by = "ci_guard"
    scope = [ref.component("engine_ci"), ref.component("editable_packs"), ref.component("ontology")]
}

style.AntiPattern("syntax_matcher_as_security") {
    title = "String matching as security"
    statement = "An agent adds a regex or syn matcher to detect a bypass that a private constructor would make impossible."
    law = ref.invariant("law_4_fail_closed_ifc")
    signal = "A new guard that searches source text for a forbidden call."
    instead = "Make the witness constructor private so that the bypass does not compile."
    caught_by = "review"
    scope = [ref.component("guard"), ref.component("kernel")]
}

style.AntiPattern("autonomous_agent_write") {
    title = "An agent that approves itself"
    statement = "An agent commits, merges a fork or approves its own proposal without a live human grant."
    law = ref.invariant("law_4_fail_closed_ifc")
    signal = "An agent credential with an approve action, or a proposal applied without a human receipt."
    instead = "Record a proposal. A person with the right approves it through the ordinary action."
    caught_by = "runtime"
    scope = [ref.component("cell_rivet"), ref.component("studio")]
}

style.AntiPattern("mirror_lemma") {
    title = "A proof that repeats the code"
    statement = "An agent adds a contract that restates the function body or takes the conclusion as a boolean argument."
    law = ref.invariant("law_6_no_theater")
    signal = "An ensures clause equal to the body, or a parameter named is_valid or allowed."
    instead = "Prove a relation over real boundary data, and add a fault control that breaks the caller."
    caught_by = "review"
    scope = [ref.component("assurance"), ref.component("kernel")]
}

style.AntiPattern("bare_verified") {
    title = "The bare word verified"
    statement = "An agent reports verified, proven or production-ready without naming the evidence class and its limits."
    law = ref.invariant("law_6_no_theater")
    signal = "Verified in a pull request, deck or status note with no evidence class."
    instead = "Write, for example, sampled: 12 journeys, or checked proof of one version comparison."
    caught_by = "review"
    scope = [ref.component("assurance"), ref.component("engine_ci")]
}

style.AntiPattern("forced_saas_egress") {
    title = "A forced SaaS dependency"
    statement = "An agent makes a feature depend on a Norn-operated or third-party service that a customer cannot replace or switch off."
    law = ref.invariant("law_7_customer_sovereign")
    signal = "A hardcoded norn.cloud host, a mandatory model API key or default outbound telemetry."
    instead = "Make the endpoint configurable, default it to off and keep the feature useful without it."
    caught_by = "review"
    scope = [ref.component("cell_rivet"), ref.component("studio"), ref.component("cli")]
}

style.AntiPattern("example_unit_test_creep") {
    title = "One more example test"
    statement = "A change adds a plain test that feeds one input and asserts the value the code already returns."
    law = ref.invariant("independent_test_oracle")
    signal = "A new test attribute or bun test with literal inputs and no property, model, corpus or second implementation."
    instead = "State the property and let Hegel search it, extend a VOPR or Spock model, or prove it in Verus."
    caught_by = "review"
    scope = [ref.component("test_support"), ref.component("engine_ci")]
}

style.AntiPattern("diluted_property_run") {
    title = "A property test for show"
    statement = "A property runs a handful of cases on every pull request so that a box is ticked."
    law = ref.invariant("fast_pr_brutal_nightly")
    signal = "A case count lowered to make a pull request faster, with no full-budget nightly run of the same property."
    instead = "Keep the property brutal, run it at full budget at night and let affected selection keep the pull request fast."
    caught_by = "review"
    scope = [ref.component("engine_ci"), ref.component("test_support")]
}

style.AntiPattern("silent_test_omission") {
    title = "A test that quietly did not run"
    statement = "A pipeline skips, filters or ignores tests and still reports a green result."
    law = ref.invariant("fast_pr_brutal_nightly")
    signal = "A passed job whose list of tests that ran is shorter than the inventory and names no reason."
    instead = "List every omitted test with its reason and fail when one is missing without a reason."
    caught_by = "ci_guard"
    scope = [ref.component("engine_ci")]
}

style.AntiPattern("boolean_state_machine") {
    title = "A state machine made of booleans"
    statement = "A struct or function encodes a lifecycle in several booleans or optional fields that can contradict each other."
    law = ref.invariant("sealed_states_not_flags")
    signal = "More than one bool on a state struct, a bool argument that selects behavior, or a wildcard arm in transition dispatch."
    instead = "Name each state in an enum, keep its data in that variant and match every variant."
    caught_by = "review"
    scope = [ref.component("kernel"), ref.component("cell"), ref.component("api")]
}

style.AntiPattern("ambient_world_read") {
    title = "Reading the world from inside a decision"
    statement = "Library code reads an environment variable, the clock or random bytes instead of receiving them."
    law = ref.invariant("ring0_total_determinism")
    signal = "A new entry in the allowed env, clock or random reader lists of the law registry."
    instead = "Read it once in the entrypoint and pass a typed value or capability down."
    caught_by = "ci_guard"
    scope = [ref.component("core"), ref.component("kernel"), ref.component("cell"), ref.component("api"), ref.component("authz")]
}

style.AntiPattern("debug_only_invariant") {
    title = "An invariant that release builds drop"
    statement = "A storage guarantee is checked only by a debug assertion or by a panic that ends every tenant on the host."
    law = ref.invariant("invariants_always_on")
    signal = "debug_assert on ledger or claim state, or a panic on a path that serves many cells."
    instead = "Return a typed invariant violation for that cell and keep the host serving."
    caught_by = "review"
    scope = [ref.component("cell"), ref.component("cell_rivet")]
}

style.AntiPattern("regex_guard") {
    title = "A guard that splits text"
    statement = "A security or policy check tokenizes code or shell with a regular expression and misses quoting, nesting or comments."
    law = ref.invariant("parsers_not_patterns")
    signal = "A guard that splits on separators, strips comments by pattern or lists forbidden spellings."
    instead = "Parse the input with its real grammar, refuse what does not parse and allow only named forms."
    caught_by = "review"
    scope = [ref.component("guard"), ref.component("engine_ci")]
}

style.AntiPattern("script_sprawl") {
    title = "A new helper in another language"
    statement = "A change adds a Python, shell or JVM helper for something the Rust gate or a Bun script can do."
    law = ref.invariant("rust_and_bun_only")
    signal = "A new .py or .sh file, a Java runtime, an ESLint config or a tsc call in a script or workflow."
    instead = "Extend norn-gate or write a typed Bun script that uses the shared Effect runtime in scripts/ci/lib."
    caught_by = "review"
    scope = [ref.component("engine_ci"), ref.component("guard")]
}

style.AntiPattern("prose_silo") {
    title = "Another document to keep in step"
    statement = "A rule, status or design is explained in a new Markdown file that nothing checks."
    law = ref.invariant("typed_before_text")
    signal = "A new handoff, audit, plan or guideline file, or a rule copied into a second document."
    instead = "Add a decision, rule or anti-pattern to the spec, bind it to its verifier and link to it."
    caught_by = "review"
    scope = [ref.component("engine_ci"), ref.component("assurance")]
}

style.AntiPattern("suppression_creep") {
    title = "Silencing the lint"
    statement = "A change allows or expects a safety lint so that a fallible path compiles."
    law = ref.invariant("code_without_narration")
    signal = "A new allow or expect attribute, an ignore directive or an extended allowlist."
    instead = "Handle the fallible branch, or make the bad value impossible to construct."
    caught_by = "review"
    scope = [ref.component("engine_ci"), ref.component("kernel"), ref.component("cell")]
}

style.AntiPattern("narrated_source") {
    title = "Narrated source"
    statement = "A change explains itself in source comments."
    law = ref.invariant("code_without_narration")
    signal = "A comment that restates the next line."
    instead = "Rename until the code reads by itself."
    caught_by = "ci_guard"
    scope = [ref.component("engine_ci"), ref.component("guard")]
}

style.AntiPattern("attribution_footer") {
    title = "Attribution footer"
    statement = "A change leaves a co-author, tool or review footer in the public history."
    law = ref.invariant("code_without_narration")
    signal = "An attribution trailer in a commit or pull request."
    instead = "Describe only behavior in the commit and pull request."
    caught_by = "review"
    scope = [ref.component("engine_ci"), ref.component("guard")]
}

style.AntiPattern("click_ops_infrastructure") {
    title = "Infrastructure by hand"
    statement = "An environment is created in a dashboard, by a deploy script or with a hand-written provider config."
    law = ref.invariant("law_7_customer_sovereign")
    signal = "A console step in a runbook, a Wrangler config or a long-lived static secret in CI."
    instead = "Declare it in Alchemy with typed Effect SDKs and short-lived credentials, so an operator can rebuild it."
    caught_by = "review"
    scope = [ref.component("engine_ci"), ref.component("cell_rivet")]
}

style.AntiPattern("tool_catalog_flood") {
    title = "A flood of tool schemas"
    statement = "An agent receives the full schema of every action before it has asked for one."
    law = ref.invariant("law_4_fail_closed_ifc")
    signal = "A tools/list answer that grows with every installed action, or a new top-level CLI verb per capability."
    instead = "Let the agent search, describe and run governed code over only what its caller may see."
    caught_by = "review"
    scope = [ref.component("api"), ref.component("cli")]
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

ael.Component("linkage") {
    title = "Deterministic entity matching"
    statement = "Normalizes keys, builds cross-script blocking keys, and scores candidate record pairs from disclosed fields without I/O."
    uses = [ref.component("canonical")]
    preserves = [ref.invariant("ring0_purity")]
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
    preserves = [ref.invariant("ring0_purity"), ref.invariant("ring0_total_determinism")]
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
    preserves = [
        ref.invariant("ring0_purity"), ref.invariant("ring0_total_determinism"), ref.invariant("law_3_l0_no_duplicates")
        ref.invariant("packs_only_tighten"), ref.invariant("resources_used_once"), ref.invariant("duties_are_separated")
        ref.invariant("reads_closed_by_default"), ref.invariant("exact_amounts_with_units")
    ]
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
    preserves = [
        ref.invariant("ring0_purity"), ref.invariant("law_4_fail_closed_ifc"), ref.invariant("replay_is_harmless")
        ref.invariant("sealed_states_not_flags"), ref.invariant("ring0_total_determinism")
    ]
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
        ref.invariant("sealed_states_not_flags"), ref.invariant("invariants_always_on")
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
    preserves = [ref.invariant("law_1_zero_ci_apps"), ref.invariant("domain_language_first"), ref.invariant("infer_plumbing_state_meaning"), ref.invariant("exact_amounts_with_units")]
}

ael.Component("cli") {
    title = "Norn CLI"
    statement = "Gives builders one binary to add packs, check, test, serve, plan, apply, back up and restore."
    uses = [ref.component("ir"), ref.component("api"), ref.component("authoring"), ref.component("checker_wasm")]
    satisfies = [ref.requirement("change_business_without_engine_build"), ref.requirement("self_hosted_cell")]
    preserves = [
        ref.invariant("law_1_zero_ci_apps"), ref.invariant("law_3_l0_no_duplicates")
        ref.invariant("law_7_customer_sovereign"), ref.invariant("connector_cannot_stop_product")
        ref.invariant("packs_only_tighten"), ref.invariant("dirty_data_stays_visible")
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
        ref.invariant("data_shape_picks_the_view"), ref.invariant("show_before_telling"), ref.invariant("actions_for_facts_live_text_for_prose")
        ref.invariant("ui_request_totality"), ref.invariant("ui_refusal_words"), ref.invariant("ui_no_shadow_model")
        ref.invariant("ui_feed_state"), ref.invariant("ui_derived_flow")
    ]
}

ael.Component("assurance") {
    title = "Assurance evidence"
    statement = "Holds the five promises, feature contracts, proof harnesses and protocol models behind every claim."
    satisfies = [ref.requirement("honest_evidence")]
    preserves = [ref.invariant("law_6_no_theater"), ref.invariant("independent_test_oracle")]
}

ael.Component("guard") {
    title = "Engine gate"
    statement = "Enforces crate boundaries, proof enrollment, mediation and evidence rules through norn-gate."
    satisfies = [ref.requirement("honest_evidence"), ref.requirement("trustworthy_fast_change")]
    preserves = [
        ref.invariant("law_6_no_theater"), ref.invariant("sealed_states_not_flags"), ref.invariant("parsers_not_patterns")
        ref.invariant("typed_before_text"), ref.invariant("code_without_narration")
    ]
}

ael.Component("test_support") {
    title = "Engine test support"
    statement = "Provides shared state-machine templates and the consolidated engine test binaries."
    preserves = [ref.invariant("independent_test_oracle")]
}

ael.Component("engine_ci") {
    title = "Engine CI"
    statement = "Runs guards, proofs, tests and releases for the engine repository and for nothing downstream."
    satisfies = [ref.requirement("trustworthy_fast_change"), ref.requirement("lawbook_checked_with_code")]
    preserves = [
        ref.invariant("law_1_zero_ci_apps"), ref.invariant("law_6_no_theater"), ref.invariant("engine_repo_is_public")
        ref.invariant("independent_test_oracle"), ref.invariant("fast_pr_brutal_nightly"), ref.invariant("parsers_not_patterns")
        ref.invariant("rust_and_bun_only"), ref.invariant("typed_before_text"), ref.invariant("code_without_narration")
    ]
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

ael.Operation(ref.component("cell"), "stop_on_broken_invariant") {
    title = "Stop on a broken invariant"
    statement = "Logs the invariant and returns a typed violation for this store in every build."
    errors = { InvariantViolation = "Stored state contradicts a declared guarantee. Do not retry. Restore or repair the cell." }
    preserves = [ref.invariant("invariants_always_on")]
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

ael.Decision("converged_verification_stack") {
    title = "One converged verification stack"
    statement = "Verus proves shipped Rust, Spock proves protocols, Lean composes promises, DPOR and Hegel search the rest and VOPR injects faults."
    rationale = "Each tool answers a question the others cannot, and a second tool for one question produces two specs that drift."
    rejected_alternatives = {
        many_provers = "Parallel provers repeated the same claims over copied code and nobody could say which one governed."
        jvm_model_checkers = "A JVM toolchain in CI for models that Spock and native search already cover."
        coverage_by_examples = "Thousands of examples pass while the untested interleaving loses a write."
    }
    motivated_by = [ref.invariant("independent_test_oracle"), ref.invariant("law_6_no_theater")]
    governs = [ref.component("assurance"), ref.component("test_support"), ref.component("guard")]
}

ael.Decision("own_ring0_reuse_the_rest") {
    title = "Own Ring 0, reuse everything else"
    statement = "Norn owns its small pure decision core and adopts maintained permissive Rust libraries for every outer concern."
    rationale = "The decision core must be provable and portable to WASM. Storage, SQL, policy and cryptography already have better owners."
    rejected_alternatives = {
        own_everything = "A home-made SQL engine, parser or cipher is a second product with fewer eyes on it."
        heavy_core = "A native C++ or host dependency in Ring 0 ends browser preview and most proofs."
    }
    motivated_by = [ref.invariant("ring0_purity"), ref.invariant("ring0_total_determinism")]
    governs = [ref.component("core"), ref.component("kernel"), ref.component("checker"), ref.component("olap"), ref.component("authz")]
}

ael.Decision("effect_for_all_typescript") {
    title = "Effect for all engine TypeScript"
    statement = "Scripts, SDK internals and infrastructure use Effect with tagged errors, scoped resources and schemas at every boundary."
    rationale = "Failure, cleanup and concurrency become part of the type, so a script fails as clearly as the Rust it calls."
    rejected_alternatives = {
        raw_promises = "A thrown value has no type, and an interrupted script leaves its temporary state behind."
    }
    motivated_by = [ref.invariant("rust_and_bun_only")]
    governs = [ref.component("engine_ci"), ref.component("client_sdk"), ref.component("reconcile"), ref.component("ts_authoring_sdk")]
}

ael.Decision("alchemy_for_infrastructure") {
    title = "Infrastructure as typed programs"
    statement = "Direction: cloud resources are declared with Alchemy and typed Effect SDKs in the repository that operates them."
    rationale = "The same program builds our environment and a customer's, and a reviewer reads a typed diff before anything changes."
    description = "Gap: no file in this repository uses Alchemy yet."
    rejected_alternatives = {
        dashboards = "Nobody can review, repeat or restore a click."
        provider_configs = "Raw provider files are untyped and tie a cell to one vendor."
    }
    motivated_by = [ref.requirement("self_hosted_cell"), ref.invariant("law_7_customer_sovereign")]
    governs = [ref.component("engine_ci"), ref.component("cell_rivet"), ref.component("reconcile")]
}

ael.Decision("scale_to_zero_by_default") {
    title = "Scale to zero, sovereign by default"
    statement = "Direction: an idle cell costs nothing, runs on the operator's own machines, and every always-on service is an explicit choice."
    rationale = "A small company and a customer data center can then run the same product. A fixed cluster would exclude both."
    description = "Gap: zero idle cost is a design target. No measurement is bound to it yet."
    rejected_alternatives = {
        always_on_warehouse = "A permanent analytics cluster sets the minimum price of every tenant."
        paid_self_hosting = "Charging for the customer's own hardware contradicts Law 7."
    }
    motivated_by = [ref.requirement("self_hosted_cell"), ref.invariant("law_7_customer_sovereign")]
    governs = [ref.component("cell_rivet"), ref.component("olap"), ref.component("cli")]
}

ael.Decision("lazy_governed_code_mode") {
    title = "Governed Code Mode over tool catalogs"
    statement = "Agents find, describe and run typed capabilities on demand through nornfs instead of loading every tool schema."
    rationale = "Context stays small as the model grows, and one governed door checks the caller for every step."
    description = "Direction. Today the MCP route lists the caller's tools, and the nornfs projection has been removed, so a call to it is refused."
    rejected_alternatives = {
        flat_tool_list = "Hundreds of schemas crowd out the task and reveal actions the agent may not run."
        vendor_agent = "Binding Norn to one model vendor removes the customer's choice."
    }
    motivated_by = [ref.requirement("agents_work_for_people"), ref.invariant("law_4_fail_closed_ifc")]
    governs = [ref.component("api"), ref.component("cli"), ref.component("cell_rivet")]
}

ael.Decision("dogfood_norn_on_norn") {
    title = "Run Norn on Norn"
    statement = "Direction: Norn's own releases, governance and operations are modelled as Norn definitions before a separate tool is considered."
    rationale = "We meet every authoring gap before a customer does."
    description = "Gap: packs holds only lake-intent, norn-code and studio-ui today."
    rejected_alternatives = {
        internal_tools = "A bespoke admin tool hides the missing capability instead of fixing it."
    }
    motivated_by = [ref.requirement("one_company_model"), ref.invariant("law_2_one_typed_model")]
    governs = [ref.component("editable_packs"), ref.component("engine_ci"), ref.component("downstream_app")]
}

ael.Decision("two_specs_one_lawbook") {
    title = "Two specs, one lawbook"
    statement = "Engine style and domain style are separate AEL files in one package, and other documents link to them."
    rationale = "Engine contributors and app builders need different rules, while laws and references must still resolve across both."
    rejected_alternatives = {
        one_file = "An app builder would read engine internals to find the rules for a domain."
        copied_root_file = "A spec that must be copied before it is checked is checked by nobody."
    }
    motivated_by = [ref.requirement("lawbook_checked_with_code"), ref.invariant("typed_before_text")]
    governs = [ref.component("engine_ci"), ref.component("downstream_app"), ref.component("guard")]
}

ael.Tradeoff("test_deletion_vs_familiar_coverage") {
    title = "Fewer tests, stronger oracles"
    statement = "Removing examples gives up familiar line coverage in exchange for claims that hold over whole input spaces."
    rationale = "A smaller suite that can disagree with the code is worth more than a large one that repeats it."
    via = [ref.component("test_support"), ref.component("assurance")]
    sides = [
        ael.TradeoffSide {
            item = ref.invariant("independent_test_oracle")
            direction = "improves"
            explanation = "Every remaining check can fail for a reason the author did not think of."
        }
        ael.TradeoffSide {
            item = ref.requirement("trustworthy_fast_change")
            direction = "degrades"
            explanation = "A property or proof takes longer to write than an example, and deep failures appear at night instead of on the pull request."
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
impl.Bind(ref.component("linkage")) { owns = [impl.glob("crates/norn-linkage/**")] }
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
        impl.symbol("Checked::proposal", file = "crates/norn-kernel/src/commit/mod.rs")
        impl.symbol("CheckedBatch::verify", file = "crates/norn-cell/src/store/checked.rs", purpose = "Binds the checked writes to the submission and snapshot.")
        impl.symbol("CheckedBatch::apply", file = "crates/norn-cell/src/store/checked.rs", purpose = "Consumes the batch and checks the written versions.")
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

impl.Bind(ref.invariant("engine_repo_is_public")) {
    verified_by = [
        impl.file("scripts/ci/business-content.ts", purpose = "Refuses new business packs and business type names. Its allowlist may only shrink.")
        impl.file("scripts/ci/name-gate.ts", purpose = "Refuses private names in tracked files and commit messages.")
        impl.file("scripts/ci/secret-scan.ts")
    ]
}

impl.Bind(ref.component("cell").operation("stop_on_broken_invariant")) {
    code = [impl.symbol("HostStore::enforce_invariant_failed", file = "crates/norn-cell/src/invariant.rs")]
    unverified = [impl.Gap { reason = "The violation is returned to the caller and is not recorded as a durable fence." }]
}

impl.Bind(ref.invariant("independent_test_oracle")) {
    verified_by = [
        impl.symbol("vopr_seeded_simulation_meets_all_floors", file = "crates/norn-cell/tests/vopr/mod.rs", purpose = "Runs eight seeds against an independent oracle and fails below its coverage floors.")
        impl.symbol("dpor_matches_naive_dependency_orders", file = "crates/norn-cell/tests/dpor_cell_interleavings.rs", purpose = "Compares the reduced interleaving search with the naive one.")
        impl.file("tools/norn-ts/test-policy.ts", purpose = "Requires a property, oracle or contract in SDK tests. No CI task runs it yet.")
    ]
    unverified = [
        impl.Gap { reason = "Nothing refuses a new plain Rust test. The rule holds only in review." }
        impl.Gap { reason = "The TypeScript test policy is not part of any CI task, and Studio and script tests are outside it." }
    ]
}

impl.Bind(ref.invariant("fast_pr_brutal_nightly")) {
    verified_by = [
        impl.file("scripts/ci/affected.test.ts", purpose = "Checks that affected selection loses and duplicates no work.")
        impl.file("scripts/ci/test-report.test.ts", purpose = "Every test ran, was left out with a reason, or is reported missing.")
        impl.file("scripts/ci/test-tiers.test.ts", purpose = "Fast and heavy filters cover every active Rust test exactly once.")
        impl.symbol("vopr_nightly_2000_seed_sweep", file = "crates/norn-cell/tests/vopr/mod.rs")
    ]
    unverified = [
        impl.Gap { reason = "Pull requests still run every tier, and test-tiers.ts requires that, so the heavy tier is not yet left to nightly." }
        impl.Gap { reason = "No check limits the wall time or the number of jobs of a pull request." }
    ]
}

impl.Bind(ref.invariant("sealed_states_not_flags")) {
    verified_by = [
        impl.file("Cargo.toml", purpose = "Denies wildcard_enum_match_arm and match_wildcard_for_single_variants for the workspace.")
        impl.symbol("canonical_key_sealing_rejects_glue_mutations", file = "crates/norn-skeleton-guard/src/assurance/mediation/wiring/canonical_key.rs")
    ]
    unverified = [
        impl.Gap { reason = "No lint counts booleans on a state struct or a boolean argument that selects behavior." }
        impl.Gap { reason = "The guard does not freeze its own set of syn matchers, so a new one can appear instead of a sealed type." }
    ]
}

impl.Bind(ref.invariant("ring0_total_determinism")) {
    verified_by = [
        impl.file("crates/norn-skeleton-guard/src/ast_guards.rs", purpose = "Refuses ambient env, clock and random reads outside the registry.")
        impl.file("crates/norn-skeleton-guard/src/laws/registry.rs", purpose = "Lists every allowed ambient reader.")
        impl.file("clippy.toml", purpose = "Disallows ambient clocks, host time zones and unordered maps in core crates.")
    ]
    unverified = [impl.Gap { reason = "The registry still allows named readers outside entrypoints. Those are debt to remove." }]
}

impl.Bind(ref.invariant("invariants_always_on")) {
    unverified = [
        impl.Gap { reason = "No test breaks one cell on a shared host and confirms that the others keep serving." }
        impl.Gap { reason = "Nothing refuses a storage guarantee that only debug_assert checks." }
    ]
}

impl.Bind(ref.invariant("parsers_not_patterns")) {
    verified_by = [impl.symbol("rejects_comments_but_accepts_literals", file = "crates/norn-skeleton-guard/src/comments.rs", purpose = "The comment guard lexes Rust, so a comment marker inside a literal passes.")]
    unverified = [impl.Gap { reason = "Nothing detects a new guard built on text patterns. scripts/ci/business-content.ts and scripts/ci/test-tiers.ts still read source with patterns." }]
}

impl.Bind(ref.invariant("rust_and_bun_only")) {
    unverified = [
        impl.Gap { reason = "No guard refuses a new Python or shell file. The tree still holds legacy scripts in verification, scripts and apps/studio." }
        impl.Gap { reason = "The Effect boundary lint exists in tools/lint and no task enables it." }
    ]
}

impl.Bind(ref.invariant("typed_before_text")) {
    verified_by = [impl.file("scripts/ci/ael-check.ts", purpose = "Resolves every symbol, file and forbidden dependency in both specs with a pinned AEL release.")]
    unverified = [impl.Gap { reason = "No budget limits Markdown, and no tool notices a rule that is copied into a second document." }]
}

impl.Bind(ref.invariant("code_without_narration")) {
    verified_by = [
        impl.symbol("doc_attributes_require_a_consumer_or_doctest", file = "crates/norn-skeleton-guard/src/comments.rs")
        impl.file("tools/lint/comments.json", purpose = "Refuses comments in TypeScript and JavaScript.")
        impl.file("scripts/ci/name-gate.ts", purpose = "Refuses private terms and process residue in files, commits and pull requests.")
    ]
    unverified = [
        impl.Gap { reason = "The name gate does not look for co-author trailers or generated-by footers." }
        impl.Gap { reason = "An allow or expect attribute passes when it states a reason. No baseline makes their number shrink." }
    ]
}
