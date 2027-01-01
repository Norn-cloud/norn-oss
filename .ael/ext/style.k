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

schema BigOBound[slug: str](ael.Constraint):
    id = slug
    subtype = "big_o_bound"
    category = "resource"
    current_complexity: str
    target_complexity: str
    scale_axes: [str]
    scaling_criterion: str
    workload_fixture: str
    proof_shield: str
    verifier: str = ""
    status: "target" | "measured" | "verified"

    check:
        len(current_complexity) > 0, "A Big-O bound must record current complexity"
        len(target_complexity) > 0, "A Big-O bound must declare target complexity"
        len(scale_axes) > 0, "A Big-O bound must declare its scaling axes"
        len(scaling_criterion) > 0, "A Big-O bound must declare its scaling criterion"
        len(workload_fixture) > 0, "A Big-O bound must name its workload fixture"
        len(proof_shield) > 0, "A Big-O bound must name its proof or scaling gate"
        status != "verified" or len(verifier) > 0, "A verified Big-O bound must name its verifier"

schema PerfRoofline[slug: str](ael.Constraint):
    id = slug
    subtype = "perf_roofline"
    category = "resource"
    kpi_group: "latency" | "throughput" | "memory" | "storage" | "network_bandwidth" | "bundle_size" | "ui_render" | "ci_speed"
    gate: "exact" | "ratio" | "same_cpu_ratio" | "abs_max" | "observe" | "external"
    tolerance: float
    baseline_rev: str
    baseline_num: float
    unit: str
    target_value: str
    physical_floor: str
    report_path: str
    direction: "lower_is_better" | "higher_is_better"
    expected_refused: bool = False
    external_source: str = ""
    disposable_repr: str
    proof_shield: str
    verifier: str = ""
    status: "target" | "measured" | "verified"

    check:
        len(unit) > 0, "A roofline target must declare its unit"
        len(target_value) > 0, "A roofline target must declare a target value"
        len(physical_floor) > 0, "A roofline target must state its physical floor"
        len(proof_shield) > 0, "A roofline target must state its zero-regression proof shield"
        tolerance >= 0.0, "Tolerance must be non-negative"
        gate != "external" or len(external_source) > 0, "An external roofline target must name its external source"
        gate == "external" or len(report_path) > 0, "A report-backed roofline target must declare its report_path"
        status != "verified" or len(verifier) > 0, "A verified roofline target must name its verifier"

schema LoopClosure[slug: str](ael.Constraint):
    id = slug
    subtype = "loop_closure"
    category = "policy"
    loops: [str]
    target_properties: [str]
    sealed_witness: str
    verus_obligation: str
    spock_obligation: str
    negative_controls: [str]
    wave: "wave_1" | "wave_2" | "wave_3"
    verifier: str = ""
    status: "target" | "in_progress" | "verified"

    check:
        len(loops) > 0, "A loop closure must name the loops it closes"
        len(target_properties) > 0, "A loop closure must declare its required target properties"
        len(sealed_witness) > 0, "A loop closure must name its compile-time sealed witness"
        len(negative_controls) > 0, "A loop closure must name its negative controls"
        status != "verified" or len(verifier) > 0, "A verified loop closure must name its verifier"
