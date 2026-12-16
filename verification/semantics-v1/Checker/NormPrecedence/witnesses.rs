pub(crate) type WitnessNorm = (u8, u8, bool, &'static [bool]);

pub(crate) struct WitnessResolution {
    pub(crate) context: usize,
    pub(crate) survivors: &'static [usize],
    pub(crate) obligations: &'static [usize],
    pub(crate) conflicts: usize,
    pub(crate) defeats: &'static [(usize, usize)],
}

pub(crate) struct Witness {
    pub(crate) mutant: &'static str,
    pub(crate) norms: &'static [WitnessNorm],
    pub(crate) edges: &'static [(usize, usize)],
    pub(crate) reach: &'static [&'static [bool]],
    pub(crate) contexts: usize,
    pub(crate) resolution: Option<WitnessResolution>,
    pub(crate) expected: bool,
}

const ON: &[bool] = &[true];
const T: bool = true;
const F: bool = false;

const RESOLVED: &[WitnessNorm] = &[(2, 3, false, ON), (1, 3, false, ON), (0, 3, false, ON)];
const RESOLVED_EDGES: &[(usize, usize)] = &[(1, 0), (0, 2)];
const RESOLVED_REACH: &[&[bool]] = &[&[F, F, T], &[T, F, T], &[F, F, F]];

const fn resolution(
    survivors: &'static [usize],
    obligations: &'static [usize],
    conflicts: usize,
    defeats: &'static [(usize, usize)],
) -> WitnessResolution {
    WitnessResolution {
        context: 0,
        survivors,
        obligations,
        conflicts,
        defeats,
    }
}

pub(crate) const WITNESSES: &[Witness] = &[
    Witness {
        mutant: "layer-edge-points-up",
        norms: &[(0, 3, false, ON), (0, 1, false, ON)],
        edges: &[(0, 1)],
        reach: &[&[F, T], &[F, F]],
        contexts: 1,
        resolution: None,
        expected: false,
    },
    Witness {
        mutant: "protected-target-allowed",
        norms: &[(0, 3, false, ON), (0, 3, true, ON)],
        edges: &[(0, 1)],
        reach: &[&[F, T], &[F, F]],
        contexts: 1,
        resolution: None,
        expected: false,
    },
    Witness {
        mutant: "cycle-admitted",
        norms: &[(0, 3, false, ON), (0, 3, false, ON)],
        edges: &[(0, 1), (1, 0)],
        reach: &[&[T, T], &[T, T]],
        contexts: 1,
        resolution: None,
        expected: false,
    },
    Witness {
        mutant: "closure-transitivity-unchecked",
        norms: &[(0, 3, false, ON), (0, 3, false, ON), (2, 3, false, ON)],
        edges: &[(0, 1), (1, 0)],
        reach: &[&[F, T, T], &[T, F, T], &[F, F, F]],
        contexts: 1,
        resolution: None,
        expected: false,
    },
    Witness {
        mutant: "closure-justification-unchecked",
        norms: &[(2, 3, false, ON), (0, 3, false, ON)],
        edges: &[],
        reach: &[&[F, T], &[F, F]],
        contexts: 1,
        resolution: None,
        expected: false,
    },
    Witness {
        mutant: "cross-layer-clash-admitted",
        norms: &[(2, 1, false, ON), (1, 3, false, ON)],
        edges: &[(0, 1)],
        reach: &[&[F, T], &[F, F]],
        contexts: 1,
        resolution: None,
        expected: false,
    },
    Witness {
        mutant: "unordered-clash-admitted",
        norms: &[(2, 3, false, ON), (1, 3, false, ON)],
        edges: &[],
        reach: &[&[F, F], &[F, F]],
        contexts: 1,
        resolution: None,
        expected: false,
    },
    Witness {
        mutant: "co-activity-ignored",
        norms: &[(2, 3, false, &[true, false]), (1, 3, false, &[false, true])],
        edges: &[],
        reach: &[&[F, F], &[F, F]],
        contexts: 2,
        resolution: None,
        expected: true,
    },
    Witness {
        mutant: "defeat-ignores-opposition",
        norms: RESOLVED,
        edges: RESOLVED_EDGES,
        reach: RESOLVED_REACH,
        contexts: 1,
        resolution: Some(resolution(&[1, 2], &[2], 0, &[(1, 0)])),
        expected: true,
    },
    Witness {
        mutant: "survivors-unchecked",
        norms: RESOLVED,
        edges: RESOLVED_EDGES,
        reach: RESOLVED_REACH,
        contexts: 1,
        resolution: Some(resolution(&[0, 1, 2], &[2], 0, &[])),
        expected: false,
    },
    Witness {
        mutant: "obligation-grade-unchecked",
        norms: RESOLVED,
        edges: RESOLVED_EDGES,
        reach: RESOLVED_REACH,
        contexts: 1,
        resolution: Some(resolution(&[1, 2], &[1, 2], 0, &[(1, 0)])),
        expected: false,
    },
    Witness {
        mutant: "conflicts-ignored",
        norms: RESOLVED,
        edges: RESOLVED_EDGES,
        reach: RESOLVED_REACH,
        contexts: 1,
        resolution: Some(resolution(&[1, 2], &[2], 1, &[(1, 0)])),
        expected: false,
    },
    Witness {
        mutant: "defeat-priority-unchecked",
        norms: RESOLVED,
        edges: RESOLVED_EDGES,
        reach: RESOLVED_REACH,
        contexts: 1,
        resolution: Some(resolution(&[1, 2], &[2], 0, &[(1, 0), (2, 0)])),
        expected: false,
    },
    Witness {
        mutant: "defeats-incomplete",
        norms: RESOLVED,
        edges: RESOLVED_EDGES,
        reach: RESOLVED_REACH,
        contexts: 1,
        resolution: Some(resolution(&[1, 2], &[2], 0, &[])),
        expected: false,
    },
];
