import ael
import ael.impl
import ael.ref
import ext.style

style.ScreenExemption("platform_facts") {
    title = "Platform facts are not requests"
    statement = "Page, viewport, geometry, clock and account readings come from the screen host, so they need no loading or failed state."
    description = "check-screen-states.ts reads this list. A private app adds its own ScreenExemption in its own spec and passes the file with --spec."
    bindings = ["exactPage", "exactViewport", "exactGeometry", "exactTime", "exactAccount"]
    scope = [ref.component("studio")]
}

style.ScreenExemption("warm_up_reads") {
    title = "Warm-up reads stay silent"
    statement = "A read that only fills a cache ahead of a visit draws nothing, so its failure is reported by the read that shows the answer."
    bindings = ["warmScreens"]
    scope = [ref.component("studio"), ref.component("downstream_app")]
}

style.Rule("ui_request_totality") {
    today = "partly_enforced"
    category = "liveness"
    title = "Every request has every state on screen"
    statement = "Every read on a screen shows loading, failed and its value, and every write shows pending and failed."
    description = """
    A resource is a read and a mutation is a write. A binding whose declared effect is local, and a name in a ScreenExemption, is not a request.
    A failed write runs no then action, so a none case inside that action does not show the failure. Use failed(name), a Failed case or on failed.
    Loading words belong under pending(name). A blank or missing value is no proof that a request is running, and an answer that lacks the item would leave the words on screen for good.
    """
    scope = [ref.component("studio"), ref.component("downstream_app")]
}

style.Rule("ui_refusal_words") {
    today = "partly_enforced"
    category = "consistency"
    title = "A refusal arrives in words"
    statement = "A refusal reaches the person with its code, its reason and words from the lexicon, and no host drops the code or the reason."
    description = "Every refusal, action and object stage in an app's model has a lexicon label. A stage is an enum property that a lifecycle governs or that is named stage, status or state."
    scope = [ref.component("studio"), ref.component("downstream_app")]
}

style.Rule("ui_no_shadow_model") {
    today = "partly_enforced"
    category = "consistency"
    title = "A screen holds no second model"
    statement = "Screens and their feeds hold no person ids, business thresholds or stage lists of their own, and the model's grants decide who may do what."
    scope = [ref.component("studio"), ref.component("downstream_app")]
}

style.Rule("ui_feed_state") {
    today = "partly_enforced"
    category = "liveness"
    title = "A live feed admits when it is not live"
    statement = "A person sees when a live feed is offline, behind or revoked, and never reads an old answer as a current one."
    scope = [ref.component("studio"), ref.component("downstream_app")]
}

style.Rule("ui_derived_flow") {
    today = "review_only"
    category = "consistency"
    title = "Process drawings come from the model"
    statement = "The nodes, order, movers and stops of a process drawing derive from the model's objects, actions and events."
    description = "Who moves a step comes from grants, and what can stop it comes from refusals. A part with no recorded events is drawn as unmeasured, never as zero or healthy."
    scope = [ref.component("studio"), ref.component("downstream_app")]
}

impl.Bind(ref.constraint("platform_facts")) {
    verified_by = [impl.symbol("specExemptions", file = "apps/studio/scripts/check-screen-states.ts")]
}

impl.Bind(ref.constraint("warm_up_reads")) {
    verified_by = [impl.symbol("specExemptions", file = "apps/studio/scripts/check-screen-states.ts")]
    unverified = [impl.Gap { reason = "The list is by name. Nothing proves that a listed read is never drawn." }]
}

impl.Bind(ref.invariant("ui_request_totality")) {
    verified_by = [
        impl.symbol("readRequests", file = "apps/studio/scripts/contract-reader.ts", purpose = "Reads each request and the states that its view draws.")
        impl.file("apps/studio/scripts/check-screen-states.ts", purpose = "Refuses a new read or write whose view never draws its loading, pending or failed state.")
        impl.file("apps/studio/screen-states.budget.json", purpose = "Holds today's violations. The check refuses growth and refuses a number that is too high.")
    ]
    unverified = [
        impl.Gap { reason = "The violations in the budget are still on screens." }
        impl.Gap { reason = "The check reads structure. It cannot tell whether the words are clear, and it trusts a component that receives the state as an argument." }
        impl.Gap { reason = "Nothing finds loading words that stand where no request is running, for example when the answer lacks the item. That needs the compiler's view of each branch." }
        impl.Gap { reason = "Empty, stale and late answers have no check. A wait shown only through a local flag counts as missing." }
        impl.Gap { reason = "The contract reader is written for this check and follows Exact 2 and 3 syntax. It is not the Exact compiler's parser. A state or a list written in a form it does not know can be missed. A test of is Idle, and a chain of choices that names the resting state first, can be read wrongly in both directions, so write those as a match. It does not read sections such as @loading, @error and @footer, names set by let inside a view, Exact 3 fragment sections and members files, or scripts in subfolders." }
    ]
}

impl.Bind(ref.invariant("ui_refusal_words")) {
    verified_by = [
        impl.symbol("readModel", file = "apps/studio/scripts/check-screen-states.ts", purpose = "Lists each refusal, action and stage of the compiled model that has no lexicon label.")
        impl.symbol("scriptFindings", file = "apps/studio/scripts/check-screen-states.ts", purpose = "Finds a failed answer that a host throws or returns without reading it.")
        impl.symbol("contractFindings", file = "apps/studio/scripts/check-screen-states.ts", purpose = "Finds an alert that gets a reason or status and an empty code.")
    ]
    unverified = [
        impl.Gap { reason = "Unlabelled names and dropped codes remain in the budget. Studio still keeps some refusal words in TypeScript." }
        impl.Gap { reason = "The check sees a dropped answer only when an if tests a negated ok. A choice inside one line and an early return for the good answer are not found. It does not follow a code through a catch block or a second function, and it accepts any use of the answer as reading it." }
    ]
}

impl.Bind(ref.invariant("ui_no_shadow_model")) {
    verified_by = [
        impl.symbol("scriptFindings", file = "apps/studio/scripts/check-screen-states.ts", purpose = "Finds person ids, copied stage lists and number limits on model fields in feeds.")
        impl.symbol("contractFindings", file = "apps/studio/scripts/check-screen-states.ts", purpose = "Finds the same in screens.")
    ]
    unverified = [
        impl.Gap { reason = "A person id is found by its user, person or agent prefix. A plain name, a role test and a limit held in a constant are not found. The checks know a set of common forms in screens and feeds, so the same mistake written in another form can be missed." }
        impl.Gap { reason = "A stage list is found when it repeats three or more values of one stage. In a screen the values may be spread over one match or one if chain. Shorter lists, comparisons spread over nested or separate conditions, and chains of comparisons in TypeScript are not found." }
        impl.Gap { reason = "The engine decides every action. No check compares a hidden or disabled button with the model." }
    ]
}

impl.Bind(ref.invariant("ui_feed_state")) {
    verified_by = [
        impl.file("apps/studio/scripts/check-screen-states.ts", purpose = "A feed is a read, so its loading and failed states are checked.")
        impl.file("apps/studio/test/studio-live-intent.test.ts", purpose = "The feed reports offline, behind and revoked as separate states.")
    ]
    unverified = [impl.Gap { reason = "No check makes a screen draw behind or revoked." }]
}

impl.Bind(ref.invariant("ui_derived_flow")) {
    unverified = [
        impl.Gap { reason = "Studio draws lifecycles from the declared states and transitions. Only its layout and links are checked, by check-flow-graph.ts." }
        impl.Gap { reason = "No check compares a drawn process with the model, so a hand-written step list passes." }
        impl.Gap { reason = "No check makes a drawing mark the parts that have no recorded events." }
    ]
}
