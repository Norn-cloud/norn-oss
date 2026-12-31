import ael

schema Law[slug: str](ael.Invariant):
    id = slug
    subtype = "norn_law"
    number: int
    today: "enforced" | "partly_enforced" | "review_only"

    check:
        number >= 1 and number <= 7, "Norn has seven laws"

schema Rule[slug: str](ael.Invariant):
    id = slug
    subtype = "style_rule"
    today: "enforced" | "partly_enforced" | "review_only"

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

schema ScreenExemption[slug: str](ael.Constraint):
    id = slug
    subtype = "screen_exemption"
    category = "policy"
    bindings: [str]

    check:
        len(bindings) > 0, "A screen exemption must name its bindings"
