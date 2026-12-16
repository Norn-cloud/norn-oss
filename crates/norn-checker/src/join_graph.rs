#![doc = " Multi-hop join-path synthesizer over [`EffectiveCatalog`] and brownfield link graphs."]
#![doc = ""]
#![doc = " Synthesizes shortest, fan-out-safe join paths between object types or tables"]
#![doc = " while enforcing three soundness invariants:"]
#![doc = ""]
#![doc = " 1. **Forward-only many-to-one traversal.** Standard path synthesis follows only"]
#![doc = "    forward fan-out-free edges (`ManyToOne` / `OneToOne`), refusing `OneToMany`,"]
#![doc = "    `ManyToMany`, and reverse hops that would multiply rows across unrelated"]
#![doc = "    foreign-key roles."]
#![doc = " 2. **PK-anchored shared-hub bridge detection.** When two fact or entity types"]
#![doc = "    have no direct fan-out-free path between them, the synthesizer can discover"]
#![doc = "    a shared hub reachable by both sides via forward fan-out-free paths, but"]
#![doc = "    only when the hub declares a primary key so callers can pre-aggregate at"]
#![doc = "    the hub grain before joining."]
#![doc = " 3. **Explicit multi-role disambiguation.** Whenever multiple links connect the"]
#![doc = "    same `(from, to)` pair without a declared default role or caller-provided"]
#![doc = "    role override (or when multiple distinct shortest paths tie), synthesis"]
#![doc = "    fails closed with a structured ambiguity error."]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use norn_ir::{LinkCardinality, Multiplicity};

use crate::entity_instance::EffectiveCatalog;

#[doc = " Default maximum hop depth for shortest-path synthesis."]
pub const DEFAULT_MAX_JOIN_HOPS: usize = 16;

#[doc = " Directional cardinality of a directed link or foreign-key edge."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JoinEdgeCardinality {
    #[doc = " Many source rows map to at most one target row (safe forward FK -> PK hop)."]
    ManyToOne,
    #[doc = " At most one source row maps to at most one target row (safe forward hop)."]
    OneToOne,
    #[doc = " One source row maps to many target rows (fan-out hop)."]
    OneToMany,
    #[doc = " Many source rows map to many target rows (fan-out hop)."]
    ManyToMany,
}

impl JoinEdgeCardinality {
    #[doc = " Convert a declared `EntityIR` v2 [`LinkCardinality`] into a join-edge"]
    #[doc = " cardinality for the forward link direction."]
    #[must_use]
    pub const fn from_link_cardinality(cardinality: LinkCardinality) -> Self {
        match (cardinality.from, cardinality.to) {
            (Multiplicity::Many, Multiplicity::One) => Self::ManyToOne,
            (Multiplicity::One, Multiplicity::One) => Self::OneToOne,
            (Multiplicity::One, Multiplicity::Many) => Self::OneToMany,
            (Multiplicity::Many, Multiplicity::Many) => Self::ManyToMany,
        }
    }

    #[doc = " Whether traversing this edge in the forward direction preserves row grain"]
    #[doc = " without multiplying source rows."]
    #[must_use]
    pub const fn is_fan_out_free(self) -> bool {
        matches!(self, Self::ManyToOne | Self::OneToOne)
    }

    #[doc = " Human-readable cardinality label."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ManyToOne => "many-to-one",
            Self::OneToOne => "one-to-one",
            Self::OneToMany => "one-to-many",
            Self::ManyToMany => "many-to-many",
        }
    }
}

#[doc = " One node (object type or brownfield table) in a [`JoinGraph`]."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinNode {
    #[doc = " Canonical object-type or table name."]
    pub name: String,
    #[doc = " Declared primary-key properties or columns, in tuple order."]
    pub primary_key: Vec<String>,
}

impl JoinNode {
    #[doc = " Create a node with a declared primary key."]
    #[must_use]
    pub fn new(name: impl Into<String>, primary_key: Vec<String>) -> Self {
        Self {
            name: name.into(),
            primary_key,
        }
    }

    #[doc = " Whether this node declares a non-empty primary key that can anchor a"]
    #[doc = " shared-hub bridge."]
    #[must_use]
    pub fn has_declared_pk(&self) -> bool {
        !self.primary_key.is_empty()
    }
}

#[doc = " One directed link or foreign-key edge in a [`JoinGraph`]."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinEdge {
    #[doc = " Source object type or table."]
    pub from: String,
    #[doc = " Target object type or table."]
    pub to: String,
    #[doc = " Forward role identifier (link id or FK role name)."]
    pub role: String,
    #[doc = " Multiplicity in the forward `from -> to` direction."]
    pub cardinality: JoinEdgeCardinality,
    #[doc = " Whether every source instance is required to have a target (inner-join safe)."]
    pub required: bool,
    #[doc = " Optional local FK column names on `from` (for brownfield SQL synthesis)."]
    pub from_columns: Vec<String>,
    #[doc = " Optional referenced PK column names on `to` (for brownfield SQL synthesis)."]
    pub to_columns: Vec<String>,
    #[doc = " Whether this edge is the declared default role between `(from, to)`."]
    pub is_default_role: bool,
}

impl JoinEdge {
    #[doc = " Construct a forward many-to-one edge with no explicit column metadata."]
    #[must_use]
    pub fn many_to_one(
        from: impl Into<String>,
        to: impl Into<String>,
        role: impl Into<String>,
    ) -> Self {
        Self {
            from: from.into(),
            to: to.into(),
            role: role.into(),
            cardinality: JoinEdgeCardinality::ManyToOne,
            required: false,
            from_columns: Vec::new(),
            to_columns: Vec::new(),
            is_default_role: false,
        }
    }

    #[doc = " Attach local and target join columns (brownfield FK -> PK metadata)."]
    #[must_use]
    pub fn with_columns(mut self, from_columns: Vec<String>, to_columns: Vec<String>) -> Self {
        self.from_columns = from_columns;
        self.to_columns = to_columns;
        self
    }

    #[doc = " Override the edge cardinality."]
    #[must_use]
    pub const fn with_cardinality(mut self, cardinality: JoinEdgeCardinality) -> Self {
        self.cardinality = cardinality;
        self
    }

    #[doc = " Mark whether this edge is required (non-null / total)."]
    #[must_use]
    pub const fn with_required(mut self, required: bool) -> Self {
        self.required = required;
        self
    }

    #[doc = " Mark this edge as the declared default role for its `(from, to)` pair."]
    #[must_use]
    pub const fn with_default_role(mut self, is_default: bool) -> Self {
        self.is_default_role = is_default;
        self
    }
}

#[doc = " One resolved forward hop in a synthesized [`JoinPath`]."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct JoinStep {
    #[doc = " Source node for this hop."]
    pub from: String,
    #[doc = " Target node for this hop."]
    pub to: String,
    #[doc = " Forward role traversed."]
    pub role: String,
    #[doc = " Cardinality of this hop (always fan-out-free in direct paths)."]
    pub cardinality: JoinEdgeCardinality,
    #[doc = " Whether this hop is required (`INNER JOIN` eligible when true, `LEFT JOIN` otherwise)."]
    pub required: bool,
    #[doc = " Local FK columns when supplied."]
    pub from_columns: Vec<String>,
    #[doc = " Target PK columns when supplied."]
    pub to_columns: Vec<String>,
}

impl JoinStep {
    fn from_edge(edge: &JoinEdge) -> Self {
        Self {
            from: edge.from.clone(),
            to: edge.to.clone(),
            role: edge.role.clone(),
            cardinality: edge.cardinality,
            required: edge.required,
            from_columns: edge.from_columns.clone(),
            to_columns: edge.to_columns.clone(),
        }
    }
}

#[doc = " A shortest, forward-only, fan-out-free join path from `source` to `target`."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinPath {
    #[doc = " Starting object type or table."]
    pub source: String,
    #[doc = " Destination object type or table."]
    pub target: String,
    #[doc = " Ordered forward fan-out-free hops from `source` to `target`."]
    pub steps: Vec<JoinStep>,
    #[doc = " True when every hop along the path is required (no silent row drops on inner join)."]
    pub all_required: bool,
}

impl JoinPath {
    #[doc = " Number of hops in this join path."]
    #[must_use]
    pub fn hop_count(&self) -> usize {
        self.steps.len()
    }

    #[doc = " Ordered role names along this path."]
    #[must_use]
    pub fn roles(&self) -> Vec<&str> {
        self.steps.iter().map(|step| step.role.as_str()).collect()
    }
}

#[doc = " A PK-anchored shared-hub bridge connecting two entities that have no direct"]
#[doc = " forward fan-out-free path between them (`left ->* hub <-* right`)."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedHubBridge {
    #[doc = " The shared hub node reachable by both `left` and `right`."]
    pub hub: String,
    #[doc = " The hub's declared primary key anchoring the bridge grain."]
    pub hub_primary_key: Vec<String>,
    #[doc = " Forward fan-out-free path from `left` to `hub`."]
    pub left_path: JoinPath,
    #[doc = " Forward fan-out-free path from `right` to `hub`."]
    pub right_path: JoinPath,
    #[doc = " Sum of hops on `left_path` and `right_path`."]
    pub total_hops: usize,
    #[doc = " Always true when bridging two N-sides: both legs must pre-aggregate at"]
    #[doc = " `hub_primary_key` before joining to avoid a chasm trap."]
    pub requires_pre_aggregation: bool,
}

#[doc = " Outcome of [`JoinGraph::synthesize_or_bridge`]."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinResolution {
    #[doc = " Direct forward fan-out-free path `source ->* target`."]
    Direct(JoinPath),
    #[doc = " Two-leg PK-anchored bridge `source ->* hub <-* target`."]
    SharedHubBridge(Box<SharedHubBridge>),
}

#[doc = " Controls path synthesis, role disambiguation, and shared-hub bridging."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinPathOptions {
    #[doc = " Maximum hop depth per forward path search."]
    pub max_hops: usize,
    #[doc = " Explicit `(from, to) -> role` overrides that disambiguate multi-role links."]
    pub role_overrides: BTreeMap<(String, String), String>,
    #[doc = " Whether [`JoinGraph::synthesize_or_bridge`] may fall back to a PK-anchored"]
    #[doc = " shared-hub bridge when no direct forward path exists."]
    pub allow_shared_hub_bridge: bool,
}

impl Default for JoinPathOptions {
    fn default() -> Self {
        Self {
            max_hops: DEFAULT_MAX_JOIN_HOPS,
            role_overrides: BTreeMap::new(),
            allow_shared_hub_bridge: true,
        }
    }
}

impl JoinPathOptions {
    #[doc = " Add an explicit role disambiguation override for the `(from, to)` node pair."]
    #[must_use]
    pub fn with_role_override(
        mut self,
        from: impl Into<String>,
        to: impl Into<String>,
        role: impl Into<String>,
    ) -> Self {
        self.role_overrides
            .insert((from.into(), to.into()), role.into());
        self
    }

    #[doc = " Set the maximum hop count allowed per forward traversal."]
    #[must_use]
    pub const fn with_max_hops(mut self, max_hops: usize) -> Self {
        self.max_hops = max_hops;
        self
    }

    #[doc = " Configure whether shared-hub bridge fallback is permitted."]
    #[must_use]
    pub const fn with_shared_hub_bridge(mut self, allow: bool) -> Self {
        self.allow_shared_hub_bridge = allow;
        self
    }
}

#[doc = " Structured fail-closed diagnostics for join-path synthesis."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinPathError {
    #[doc = " Either the source or target node is absent from the join graph."]
    UnknownNode {
        #[doc = " Missing node name."]
        node: String,
    },
    #[doc = " A caller-supplied role override does not match any fan-out-free edge"]
    #[doc = " between `(from, to)`."]
    UnknownRoleOverride {
        #[doc = " Source node."]
        from: String,
        #[doc = " Target node."]
        to: String,
        #[doc = " Requested role name."]
        role: String,
        #[doc = " Valid fan-out-free roles between `(from, to)`."]
        available_roles: Vec<String>,
    },
    #[doc = " Multiple fan-out-free links connect `(from, to)` with no declared default"]
    #[doc = " role and no caller-supplied override."]
    AmbiguousMultiRole {
        #[doc = " Source node."]
        from: String,
        #[doc = " Target node."]
        to: String,
        #[doc = " Candidate roles that require explicit disambiguation."]
        candidate_roles: Vec<String>,
    },
    #[doc = " Multiple distinct shortest paths of equal hop count connect `source` to `target`."]
    AmbiguousPaths {
        #[doc = " Source node."]
        source: String,
        #[doc = " Target node."]
        target: String,
        #[doc = " Human-readable role-chain descriptions of the tied shortest paths."]
        candidate_paths: Vec<String>,
    },
    #[doc = " A connection exists only by traversing a `OneToMany`/`ManyToMany` or"]
    #[doc = " reverse edge, which would cause fan-out row multiplication."]
    FanOutBlocked {
        #[doc = " Source node."]
        source: String,
        #[doc = " Target node."]
        target: String,
        #[doc = " Roles or reverse edges that were blocked to prevent fan-out."]
        blocked_edges: Vec<String>,
    },
    #[doc = " Candidate shared hubs connect `left` and `right`, but none declare a"]
    #[doc = " primary key to anchor pre-aggregation grain."]
    UnanchoredSharedHub {
        #[doc = " Left node."]
        left: String,
        #[doc = " Right node."]
        right: String,
        #[doc = " Shared hubs lacking a declared primary key."]
        hubs_without_pk: Vec<String>,
    },
    #[doc = " Multiple PK-anchored shared hubs tie at the same minimal total hop count."]
    AmbiguousSharedHub {
        #[doc = " Left node."]
        left: String,
        #[doc = " Right node."]
        right: String,
        #[doc = " Tied hub names."]
        candidate_hubs: Vec<String>,
    },
    #[doc = " No path exists within the configured hop bound."]
    Unreachable {
        #[doc = " Source node."]
        source: String,
        #[doc = " Target node."]
        target: String,
    },
}

impl fmt::Display for JoinPathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownNode { node } => write!(f, "unknown join-graph node `{node}`"),
            Self::UnknownRoleOverride {
                from,
                to,
                role,
                available_roles,
            } => write!(
                f,
                "role override `{role}` does not match any fan-out-free link from `{from}` to `{to}` (available: {})",
                available_roles.join(", ")
            ),
            Self::AmbiguousMultiRole {
                from,
                to,
                candidate_roles,
            } => write!(
                f,
                "ambiguous multi-role link from `{from}` to `{to}`: choose one of [{}] or declare a default role",
                candidate_roles.join(", ")
            ),
            Self::AmbiguousPaths {
                source,
                target,
                candidate_paths,
            } => write!(
                f,
                "ambiguous shortest join paths from `{source}` to `{target}`: {}",
                candidate_paths.join(" | ")
            ),
            Self::FanOutBlocked {
                source,
                target,
                blocked_edges,
            } => write!(
                f,
                "forward fan-out-free path from `{source}` to `{target}` does not exist; blocked fan-out/reverse hops: {}",
                blocked_edges.join(", ")
            ),
            Self::UnanchoredSharedHub {
                left,
                right,
                hubs_without_pk,
            } => write!(
                f,
                "shared hub bridge between `{left}` and `{right}` refused: candidate hub(s) [{}] lack a declared primary key",
                hubs_without_pk.join(", ")
            ),
            Self::AmbiguousSharedHub {
                left,
                right,
                candidate_hubs,
            } => write!(
                f,
                "ambiguous shared hub bridge between `{left}` and `{right}`: tied hubs [{}]",
                candidate_hubs.join(", ")
            ),
            Self::Unreachable { source, target } => {
                write!(f, "no join path exists from `{source}` to `{target}`")
            }
        }
    }
}

impl std::error::Error for JoinPathError {}

impl JoinPathError {
    const fn is_ambiguity(&self) -> bool {
        match self {
            Self::AmbiguousMultiRole { .. }
            | Self::AmbiguousPaths { .. }
            | Self::UnknownRoleOverride { .. } => true,
            Self::UnknownNode { .. }
            | Self::FanOutBlocked { .. }
            | Self::UnanchoredSharedHub { .. }
            | Self::AmbiguousSharedHub { .. }
            | Self::Unreachable { .. } => false,
        }
    }

    const fn is_hard_direct_error(&self) -> bool {
        match self {
            Self::UnknownNode { .. }
            | Self::UnknownRoleOverride { .. }
            | Self::AmbiguousMultiRole { .. }
            | Self::AmbiguousPaths { .. } => true,
            Self::FanOutBlocked { .. }
            | Self::UnanchoredSharedHub { .. }
            | Self::AmbiguousSharedHub { .. }
            | Self::Unreachable { .. } => false,
        }
    }
}

#[doc = " Directed entity/table link graph used for fan-out-safe join synthesis."]
#[derive(Debug, Clone, Default)]
pub struct JoinGraph {
    nodes: BTreeMap<String, JoinNode>,
    edges: Vec<JoinEdge>,
    outgoing: BTreeMap<String, Vec<usize>>,
    incoming: BTreeMap<String, Vec<usize>>,
}

struct ForwardSafeDag<'a> {
    dist: BTreeMap<&'a str, usize>,
    preds: BTreeMap<&'a str, Vec<&'a str>>,
}

impl JoinGraph {
    #[doc = " Create an empty join graph."]
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[doc = " Build a join graph from an admitted [`EffectiveCatalog`]."]
    #[doc = ""]
    #[doc = " Extracts each available object type, its primary key (first declared"]
    #[doc = " identity key, if any), and its forward effective links (expanding"]
    #[doc = " interface or supertype targets to concrete admitted types)."]
    #[must_use]
    pub fn from_effective_catalog(catalog: &EffectiveCatalog) -> Self {
        let mut graph = Self::new();
        for name in catalog.object_type_names() {
            let primary_key = catalog
                .object_type_named(name)
                .and_then(Result::ok)
                .and_then(|effective| effective.keys.first())
                .map_or_else(Vec::new, |key| {
                    key.components
                        .iter()
                        .map(|prop| prop.as_str().to_owned())
                        .collect()
                });
            graph.add_node(JoinNode::new(name, primary_key));
        }

        for name in catalog.object_type_names() {
            let Some(links) = catalog.links_for_object_type(name) else {
                continue;
            };
            for link in links {
                let cardinality = JoinEdgeCardinality::from_link_cardinality(link.cardinality);
                let targets = catalog
                    .target_types(link.target.as_str())
                    .filter(|set| !set.is_empty())
                    .unwrap_or_else(|| BTreeSet::from([link.target.as_str().to_owned()]));
                for target in targets {
                    if !graph.nodes.contains_key(&target) {
                        graph.add_node(JoinNode::new(target.clone(), Vec::new()));
                    }
                    graph.add_edge(
                        JoinEdge::many_to_one(name, target, link.id.as_str())
                            .with_cardinality(cardinality)
                            .with_required(link.cardinality.required),
                    );
                }
            }
        }
        graph
    }

    #[doc = " Insert or replace a node in the join graph."]
    pub fn add_node(&mut self, node: JoinNode) {
        self.nodes.insert(node.name.clone(), node);
    }

    #[doc = " Add a directed edge to the join graph, creating placeholder nodes (with"]
    #[doc = " empty PKs) if either endpoint is not yet registered."]
    pub fn add_edge(&mut self, edge: JoinEdge) {
        if !self.nodes.contains_key(&edge.from) {
            self.nodes.insert(
                edge.from.clone(),
                JoinNode::new(edge.from.clone(), Vec::new()),
            );
        }
        if !self.nodes.contains_key(&edge.to) {
            self.nodes
                .insert(edge.to.clone(), JoinNode::new(edge.to.clone(), Vec::new()));
        }
        let idx = self.edges.len();
        self.outgoing
            .entry(edge.from.clone())
            .or_default()
            .push(idx);
        self.incoming.entry(edge.to.clone()).or_default().push(idx);
        self.edges.push(edge);
    }

    #[doc = " Declare one role as the default between `(from, to)`, clearing any"]
    #[doc = " previous default flag on edges connecting the same pair. Returns `true`"]
    #[doc = " if a matching edge was found."]
    pub fn set_default_role(&mut self, from: &str, to: &str, role: &str) -> bool {
        let mut matched = false;
        for edge in &mut self.edges {
            if edge.from == from && edge.to == to {
                if edge.role == role {
                    edge.is_default_role = true;
                    matched = true;
                } else {
                    edge.is_default_role = false;
                }
            }
        }
        matched
    }

    #[doc = " Look up a node by name."]
    #[must_use]
    pub fn node(&self, name: &str) -> Option<&JoinNode> {
        self.nodes.get(name)
    }

    #[doc = " All registered edges in insertion order."]
    #[must_use]
    pub fn edges(&self) -> &[JoinEdge] {
        &self.edges
    }

    #[doc = " Synthesize the unique shortest forward-only fan-out-free path from"]
    #[doc = " `source` to `target`."]
    #[doc = ""]
    #[doc = " Fails closed on unknown nodes, multi-role ambiguity without a default"]
    #[doc = " role or override, tied shortest paths, or paths that require fan-out /"]
    #[doc = " reverse hops."]
    pub fn synthesize_join_path(
        &self,
        source: &str,
        target: &str,
        options: &JoinPathOptions,
    ) -> Result<JoinPath, JoinPathError> {
        self.ensure_node(source)?;
        self.ensure_node(target)?;
        if source == target {
            return Ok(JoinPath {
                source: source.to_owned(),
                target: target.to_owned(),
                steps: Vec::new(),
                all_required: true,
            });
        }

        let dist_to_target = self.reverse_safe_reachable(target, options.max_hops);
        let Some(&shortest) = dist_to_target.get(source) else {
            let blocked = self.find_blocked_fan_out_path(source, target, options.max_hops);
            if !blocked.is_empty() {
                return Err(JoinPathError::FanOutBlocked {
                    source: source.to_owned(),
                    target: target.to_owned(),
                    blocked_edges: blocked,
                });
            }
            return Err(JoinPathError::Unreachable {
                source: source.to_owned(),
                target: target.to_owned(),
            });
        };

        let mut frontier: BTreeMap<String, Vec<Vec<JoinStep>>> = BTreeMap::new();
        frontier.insert(source.to_owned(), vec![Vec::new()]);

        for depth in 0..shortest {
            let next_depth = depth.saturating_add(1);
            let mut next_frontier = self.expand_frontier_level(
                &frontier,
                &dist_to_target,
                shortest,
                next_depth,
                options,
            )?;

            if let Some(target_paths) = next_frontier.remove(target) {
                return finalize_target_paths(source, target, target_paths);
            }

            if next_frontier.is_empty() {
                break;
            }
            frontier = next_frontier;
        }

        Err(JoinPathError::Unreachable {
            source: source.to_owned(),
            target: target.to_owned(),
        })
    }

    fn expand_frontier_level(
        &self,
        frontier: &BTreeMap<String, Vec<Vec<JoinStep>>>,
        dist_to_target: &BTreeMap<String, usize>,
        shortest: usize,
        next_depth: usize,
        options: &JoinPathOptions,
    ) -> Result<BTreeMap<String, Vec<Vec<JoinStep>>>, JoinPathError> {
        let mut next_frontier: BTreeMap<String, Vec<Vec<JoinStep>>> = BTreeMap::new();
        for (current, paths) in frontier {
            let grouped = self.safe_outgoing_grouped(current);
            for (neighbor, edges_to_neighbor) in grouped {
                let on_shortest_dag = dist_to_target
                    .get(&neighbor)
                    .and_then(|&rem| next_depth.checked_add(rem))
                    == Some(shortest);
                if !on_shortest_dag {
                    continue;
                }
                let chosen = select_role(
                    current,
                    &neighbor,
                    &edges_to_neighbor,
                    &options.role_overrides,
                )?;
                let step = JoinStep::from_edge(chosen);

                let entry = next_frontier.entry(neighbor).or_default();
                for prefix in paths {
                    if entry.len() >= 4 {
                        break;
                    }
                    let mut candidate = prefix.clone();
                    candidate.push(step.clone());
                    if !entry.contains(&candidate) {
                        entry.push(candidate);
                    }
                }
            }
        }
        Ok(next_frontier)
    }

    #[doc = " Detect all PK-anchored shared-hub bridges (`left ->* hub <-* right`)"]
    #[doc = " where both `left` and `right` reach `hub` via forward fan-out-free paths"]
    #[doc = " and `hub` declares a primary key."]
    #[doc = ""]
    #[doc = " Bridges are sorted deterministically by `(total_hops, hub)`. If candidate"]
    #[doc = " hubs exist but none declare a primary key, returns"]
    #[doc = " [`JoinPathError::UnanchoredSharedHub`]."]
    pub fn detect_shared_hub_bridges(
        &self,
        left: &str,
        right: &str,
        options: &JoinPathOptions,
    ) -> Result<Vec<SharedHubBridge>, JoinPathError> {
        self.ensure_node(left)?;
        self.ensure_node(right)?;
        if left == right {
            return Ok(Vec::new());
        }

        let left_dag = self.forward_safe_dag(left, options.max_hops);
        let right_dag = self.forward_safe_dag(right, options.max_hops);

        let mut bridges = Vec::new();
        let mut unanchored_hubs = Vec::new();
        let mut first_ambiguity: Option<JoinPathError> = None;

        for &hub in left_dag.dist.keys() {
            if !right_dag.dist.contains_key(hub) {
                continue;
            }
            if hub == left || hub == right {
                continue;
            }
            let Some(hub_node) = self.nodes.get(hub) else {
                continue;
            };
            if !hub_node.has_declared_pk() {
                unanchored_hubs.push(hub.to_owned());
                continue;
            }
            let left_path = match self.synthesize_from_forward_dag(left, hub, &left_dag, options) {
                Ok(path) => path,
                Err(err) => {
                    if err.is_ambiguity() && first_ambiguity.is_none() {
                        first_ambiguity = Some(err);
                    }
                    continue;
                }
            };
            let right_path = match self.synthesize_from_forward_dag(right, hub, &right_dag, options)
            {
                Ok(path) => path,
                Err(err) => {
                    if err.is_ambiguity() && first_ambiguity.is_none() {
                        first_ambiguity = Some(err);
                    }
                    continue;
                }
            };
            let total_hops = left_path.hop_count().saturating_add(right_path.hop_count());
            bridges.push(SharedHubBridge {
                hub: hub.to_owned(),
                hub_primary_key: hub_node.primary_key.clone(),
                left_path,
                right_path,
                total_hops,
                requires_pre_aggregation: true,
            });
        }

        if bridges.is_empty() {
            if let Some(err) = first_ambiguity {
                return Err(err);
            }
            if !unanchored_hubs.is_empty() {
                unanchored_hubs.sort();
                return Err(JoinPathError::UnanchoredSharedHub {
                    left: left.to_owned(),
                    right: right.to_owned(),
                    hubs_without_pk: unanchored_hubs,
                });
            }
            return Ok(Vec::new());
        }

        bridges.sort_by(|a, b| {
            a.total_hops
                .cmp(&b.total_hops)
                .then_with(|| a.hub.cmp(&b.hub))
        });
        Ok(bridges)
    }

    #[doc = " Resolve a join between `source` and `target` by preferring a direct"]
    #[doc = " forward fan-out-free path and, when allowed, falling back to a unique"]
    #[doc = " minimal-hop PK-anchored [`SharedHubBridge`]."]
    pub fn synthesize_or_bridge(
        &self,
        source: &str,
        target: &str,
        options: &JoinPathOptions,
    ) -> Result<JoinResolution, JoinPathError> {
        match self.synthesize_join_path(source, target, options) {
            Ok(path) => Ok(JoinResolution::Direct(path)),
            Err(err) if err.is_hard_direct_error() => Err(err),
            Err(original_err) => {
                if !options.allow_shared_hub_bridge {
                    return Err(original_err);
                }
                let bridges = self.detect_shared_hub_bridges(source, target, options)?;
                let Some(first) = bridges.first() else {
                    return Err(original_err);
                };
                let min_hops = first.total_hops;
                let tied: Vec<String> = bridges
                    .iter()
                    .take_while(|bridge| bridge.total_hops == min_hops)
                    .map(|bridge| bridge.hub.clone())
                    .collect();
                if tied.len() > 1 {
                    return Err(JoinPathError::AmbiguousSharedHub {
                        left: source.to_owned(),
                        right: target.to_owned(),
                        candidate_hubs: tied,
                    });
                }
                bridges
                    .into_iter()
                    .next()
                    .map_or(Err(original_err), |bridge| {
                        Ok(JoinResolution::SharedHubBridge(Box::new(bridge)))
                    })
            }
        }
    }

    fn ensure_node(&self, name: &str) -> Result<(), JoinPathError> {
        if self.nodes.contains_key(name) {
            Ok(())
        } else {
            Err(JoinPathError::UnknownNode {
                node: name.to_owned(),
            })
        }
    }

    fn safe_outgoing_grouped(&self, from: &str) -> BTreeMap<String, Vec<&JoinEdge>> {
        let mut grouped: BTreeMap<String, Vec<&JoinEdge>> = BTreeMap::new();
        for &idx in self.outgoing.get(from).into_iter().flatten() {
            if let Some(edge) = self.edges.get(idx)
                && edge.cardinality.is_fan_out_free()
            {
                grouped.entry(edge.to.clone()).or_default().push(edge);
            }
        }
        grouped
    }

    fn forward_safe_dag<'a>(&'a self, start: &'a str, max_hops: usize) -> ForwardSafeDag<'a> {
        let mut dist: BTreeMap<&'a str, usize> = BTreeMap::new();
        let mut preds: BTreeMap<&'a str, Vec<&'a str>> = BTreeMap::new();
        let mut queue: VecDeque<(&'a str, usize)> = VecDeque::new();
        let start_key = self
            .nodes
            .get_key_value(start)
            .map_or(start, |(k, _)| k.as_str());
        dist.insert(start_key, 0usize);
        queue.push_back((start_key, 0usize));

        while let Some((node, depth)) = queue.pop_front() {
            if depth >= max_hops {
                continue;
            }
            let next_depth = depth.saturating_add(1);
            for &idx in self.outgoing.get(node).into_iter().flatten() {
                let Some(edge) = self.edges.get(idx) else {
                    continue;
                };
                if !edge.cardinality.is_fan_out_free() {
                    continue;
                }
                let target = edge.to.as_str();
                match dist.get(target).copied() {
                    None => {
                        dist.insert(target, next_depth);
                        preds.entry(target).or_default().push(node);
                        queue.push_back((target, next_depth));
                    }
                    Some(existing) if existing == next_depth => {
                        let list = preds.entry(target).or_default();
                        if !list.contains(&node) {
                            list.push(node);
                        }
                    }
                    Some(_) => {}
                }
            }
        }
        ForwardSafeDag { dist, preds }
    }

    fn synthesize_from_forward_dag(
        &self,
        source: &str,
        target: &str,
        dag: &ForwardSafeDag<'_>,
        options: &JoinPathOptions,
    ) -> Result<JoinPath, JoinPathError> {
        let Some(&shortest) = dag.dist.get(target) else {
            return Err(JoinPathError::Unreachable {
                source: source.to_owned(),
                target: target.to_owned(),
            });
        };
        if shortest == 0 {
            return Ok(JoinPath {
                source: source.to_owned(),
                target: target.to_owned(),
                steps: Vec::new(),
                all_required: true,
            });
        }
        let mut dist_to_target: BTreeMap<String, usize> = BTreeMap::new();
        let mut queue: VecDeque<(&str, usize)> = VecDeque::new();
        dist_to_target.insert(target.to_owned(), 0);
        queue.push_back((target, 0));
        while let Some((node, rem)) = queue.pop_front() {
            let next_rem = rem.saturating_add(1);
            for &pred in dag.preds.get(node).into_iter().flatten() {
                if !dist_to_target.contains_key(pred) {
                    dist_to_target.insert(pred.to_owned(), next_rem);
                    queue.push_back((pred, next_rem));
                }
            }
        }

        let mut frontier: BTreeMap<String, Vec<Vec<JoinStep>>> = BTreeMap::new();
        frontier.insert(source.to_owned(), vec![Vec::new()]);
        for depth in 0..shortest {
            let next_depth = depth.saturating_add(1);
            let mut next_frontier = self.expand_frontier_level(
                &frontier,
                &dist_to_target,
                shortest,
                next_depth,
                options,
            )?;
            if let Some(target_paths) = next_frontier.remove(target) {
                return finalize_target_paths(source, target, target_paths);
            }
            if next_frontier.is_empty() {
                break;
            }
            frontier = next_frontier;
        }
        Err(JoinPathError::Unreachable {
            source: source.to_owned(),
            target: target.to_owned(),
        })
    }

    fn reverse_safe_reachable(&self, target: &str, max_hops: usize) -> BTreeMap<String, usize> {
        let mut dist_to_target = BTreeMap::new();
        let mut queue = VecDeque::new();
        dist_to_target.insert(target.to_owned(), 0usize);
        queue.push_back((target.to_owned(), 0usize));

        while let Some((node, depth)) = queue.pop_front() {
            if depth >= max_hops {
                continue;
            }
            let next_depth = depth.saturating_add(1);
            for &idx in self.incoming.get(&node).into_iter().flatten() {
                if let Some(edge) = self.edges.get(idx)
                    && edge.cardinality.is_fan_out_free()
                    && !dist_to_target.contains_key(&edge.from)
                {
                    dist_to_target.insert(edge.from.clone(), next_depth);
                    queue.push_back((edge.from.clone(), next_depth));
                }
            }
        }
        dist_to_target
    }

    #[doc = " Detect whether `target` is reachable from `source` only by crossing a"]
    #[doc = " fan-out (`1:N` / `M:N`) or reverse edge, returning the blocked hop labels."]
    fn find_blocked_fan_out_path(
        &self,
        source: &str,
        target: &str,
        max_hops: usize,
    ) -> Vec<String> {
        let mut visited = BTreeSet::new();
        let mut queue: VecDeque<(String, Vec<String>, usize)> = VecDeque::new();
        visited.insert(source.to_owned());
        queue.push_back((source.to_owned(), Vec::new(), 0));

        while let Some((current, blocked, depth)) = queue.pop_front() {
            if depth >= max_hops {
                continue;
            }
            let mut incident: Vec<usize> = self
                .outgoing
                .get(&current)
                .into_iter()
                .flatten()
                .chain(self.incoming.get(&current).into_iter().flatten())
                .copied()
                .collect();
            incident.sort_unstable();
            incident.dedup();
            for idx in incident {
                let Some(edge) = self.edges.get(idx) else {
                    continue;
                };
                let candidate = if edge.from == current {
                    let mut next_blocked = blocked.clone();
                    if !edge.cardinality.is_fan_out_free() {
                        next_blocked.push(format!(
                            "{}.{}->{} ({})",
                            edge.from,
                            edge.role,
                            edge.to,
                            edge.cardinality.as_str()
                        ));
                    }
                    Some((edge.to.clone(), next_blocked))
                } else if edge.to == current {
                    let mut next_blocked = blocked.clone();
                    next_blocked.push(format!("reverse({}.{}->{})", edge.from, edge.role, edge.to));
                    Some((edge.from.clone(), next_blocked))
                } else {
                    None
                };

                if let Some((next_node, next_blocked)) = candidate {
                    if next_node == target {
                        return next_blocked;
                    }
                    if visited.insert(next_node.clone()) {
                        queue.push_back((next_node, next_blocked, depth.saturating_add(1)));
                    }
                }
            }
        }
        Vec::new()
    }
}

fn select_role<'a>(
    from: &str,
    to: &str,
    edges: &[&'a JoinEdge],
    overrides: &BTreeMap<(String, String), String>,
) -> Result<&'a JoinEdge, JoinPathError> {
    if let Some(requested_role) = overrides.get(&(from.to_owned(), to.to_owned())) {
        if let Some(found) = edges.iter().find(|edge| edge.role == *requested_role) {
            return Ok(*found);
        }
        let mut available_roles: Vec<String> = edges.iter().map(|e| e.role.clone()).collect();
        available_roles.sort();
        available_roles.dedup();
        return Err(JoinPathError::UnknownRoleOverride {
            from: from.to_owned(),
            to: to.to_owned(),
            role: requested_role.clone(),
            available_roles,
        });
    }

    if let [single] = edges {
        return Ok(*single);
    }

    let defaults: Vec<&JoinEdge> = edges
        .iter()
        .copied()
        .filter(|edge| edge.is_default_role)
        .collect();
    if let [default_edge] = defaults.as_slice() {
        return Ok(*default_edge);
    }

    let mut candidate_roles: Vec<String> = edges.iter().map(|edge| edge.role.clone()).collect();
    candidate_roles.sort();
    candidate_roles.dedup();
    Err(JoinPathError::AmbiguousMultiRole {
        from: from.to_owned(),
        to: to.to_owned(),
        candidate_roles,
    })
}

fn finalize_target_paths(
    source: &str,
    target: &str,
    target_paths: Vec<Vec<JoinStep>>,
) -> Result<JoinPath, JoinPathError> {
    if target_paths.len() > 1 {
        let mut descriptions: Vec<String> = target_paths
            .iter()
            .map(|steps| format_step_chain(source, steps))
            .collect();
        descriptions.sort();
        descriptions.dedup();
        return Err(JoinPathError::AmbiguousPaths {
            source: source.to_owned(),
            target: target.to_owned(),
            candidate_paths: descriptions,
        });
    }
    target_paths.into_iter().next().map_or_else(
        || {
            Err(JoinPathError::Unreachable {
                source: source.to_owned(),
                target: target.to_owned(),
            })
        },
        |steps| {
            let all_required = steps.iter().all(|step| step.required);
            Ok(JoinPath {
                source: source.to_owned(),
                target: target.to_owned(),
                steps,
                all_required,
            })
        },
    )
}

fn format_step_chain(source: &str, steps: &[JoinStep]) -> String {
    let mut out = source.to_owned();
    for step in steps {
        out.push_str(" --");
        out.push_str(&step.role);
        out.push_str("--> ");
        out.push_str(&step.to);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_instance::{
        EffectiveKey, EffectiveLink, EffectiveObjectType, InvariantPresence, LinkPresence,
    };
    use norn_ir::{KeyName, LinkId, ObjectTypeName, PropertyId};

    fn effective_type(name: &str, pk: &[&str], has_links: bool) -> EffectiveObjectType {
        let keys = if pk.is_empty() {
            Vec::new()
        } else {
            vec![EffectiveKey {
                name: KeyName("primary".to_owned()),
                declared_by: ObjectTypeName(name.to_owned()),
                components: pk.iter().map(|col| PropertyId((*col).to_owned())).collect(),
                normalize: BTreeMap::new(),
                match_policy: None,
                naming_series: None,
            }]
        };
        EffectiveObjectType {
            name: ObjectTypeName(name.to_owned()),
            lineage: vec![ObjectTypeName(name.to_owned())],
            interfaces: Vec::new(),
            properties: Vec::new(),
            owned_collections: Vec::new(),
            keys,
            links: LinkPresence::from_present(has_links),
            invariants: InvariantPresence::from_present(false),
            markings: Vec::new(),
            referenced_property_types: BTreeSet::new(),
            lifecycles: Vec::new(),
        }
    }

    fn effective_link(
        role: &str,
        target: &str,
        from: Multiplicity,
        to: Multiplicity,
        required: bool,
    ) -> EffectiveLink {
        EffectiveLink {
            id: LinkId(role.to_owned()),
            target: ObjectTypeName(target.to_owned()),
            cardinality: LinkCardinality { to, from, required },
            acyclic: false,
            inverse: None,
            properties: Vec::new(),
        }
    }

    fn sample_catalog() -> EffectiveCatalog {
        let mut catalog = EffectiveCatalog::default();
        for (name, pk, links) in [
            (
                "commerce.OrderLine",
                &["id"][..],
                vec![effective_link(
                    "order",
                    "commerce.SalesOrder",
                    Multiplicity::Many,
                    Multiplicity::One,
                    true,
                )],
            ),
            (
                "commerce.SalesOrder",
                &["id"][..],
                vec![effective_link(
                    "customer",
                    "crm.Customer",
                    Multiplicity::Many,
                    Multiplicity::One,
                    true,
                )],
            ),
            (
                "crm.Customer",
                &["id"][..],
                vec![effective_link(
                    "region",
                    "geo.Region",
                    Multiplicity::Many,
                    Multiplicity::One,
                    false,
                )],
            ),
            ("geo.Region", &["code"][..], Vec::new()),
            (
                "finance.Invoice",
                &["id"][..],
                vec![effective_link(
                    "customer",
                    "crm.Customer",
                    Multiplicity::Many,
                    Multiplicity::One,
                    true,
                )],
            ),
        ] {
            let obj = effective_type(name, pk, !links.is_empty());
            catalog.by_name.insert(name.to_owned(), name.to_owned());
            catalog
                .lineages
                .insert(name.to_owned(), vec![ObjectTypeName(name.to_owned())]);
            catalog.links_by_name.insert(name.to_owned(), links);
            catalog.by_artifact.insert(name.to_owned(), Ok(obj));
        }
        catalog
    }

    #[test]
    fn synthesizes_multi_hop_forward_many_to_one_path_from_effective_catalog() {
        let catalog = sample_catalog();
        let graph = JoinGraph::from_effective_catalog(&catalog);

        let path = graph
            .synthesize_join_path(
                "commerce.OrderLine",
                "geo.Region",
                &JoinPathOptions::default(),
            )
            .expect("multi-hop path");

        assert_eq!(path.hop_count(), 3);
        assert_eq!(path.roles(), vec!["order", "customer", "region"]);
        assert!(!path.all_required);
    }

    #[test]
    fn refuses_reverse_and_one_to_many_fan_out_hops() {
        let catalog = sample_catalog();
        let graph = JoinGraph::from_effective_catalog(&catalog);

        let err = graph
            .synthesize_join_path(
                "crm.Customer",
                "commerce.SalesOrder",
                &JoinPathOptions::default(),
            )
            .expect_err("reverse hop must be blocked");
        assert!(matches!(err, JoinPathError::FanOutBlocked { .. }));

        let mut brownfield = JoinGraph::new();
        brownfield.add_node(JoinNode::new("orders", vec!["id".to_owned()]));
        brownfield.add_node(JoinNode::new("order_lines", vec!["id".to_owned()]));
        brownfield.add_edge(
            JoinEdge::many_to_one("orders", "order_lines", "lines")
                .with_cardinality(JoinEdgeCardinality::OneToMany),
        );
        let fan_out_err = brownfield
            .synthesize_join_path("orders", "order_lines", &JoinPathOptions::default())
            .expect_err("1:N edge must be blocked");
        assert!(matches!(fan_out_err, JoinPathError::FanOutBlocked { .. }));
    }

    #[test]
    fn multi_role_ambiguity_fails_closed_until_default_or_override_declared() {
        let mut graph = JoinGraph::new();
        graph.add_node(JoinNode::new("orders", vec!["id".to_owned()]));
        graph.add_node(JoinNode::new("addresses", vec!["id".to_owned()]));
        graph.add_node(JoinNode::new("customers", vec!["id".to_owned()]));
        graph.add_edge(
            JoinEdge::many_to_one("orders", "addresses", "billing_address")
                .with_columns(vec!["billing_address_id".to_owned()], vec!["id".to_owned()]),
        );
        graph.add_edge(
            JoinEdge::many_to_one("orders", "addresses", "shipping_address").with_columns(
                vec!["shipping_address_id".to_owned()],
                vec!["id".to_owned()],
            ),
        );
        graph.add_edge(JoinEdge::many_to_one("orders", "customers", "customer"));

        let customer_path = graph
            .synthesize_join_path("orders", "customers", &JoinPathOptions::default())
            .expect("unrelated path succeeds");
        assert_eq!(customer_path.roles(), vec!["customer"]);

        let err = graph
            .synthesize_join_path("orders", "addresses", &JoinPathOptions::default())
            .expect_err("multi-role ambiguity must fail closed");
        assert_eq!(
            err,
            JoinPathError::AmbiguousMultiRole {
                from: "orders".to_owned(),
                to: "addresses".to_owned(),
                candidate_roles: vec!["billing_address".to_owned(), "shipping_address".to_owned(),],
            }
        );

        let override_opts = JoinPathOptions::default().with_role_override(
            "orders",
            "addresses",
            "shipping_address",
        );
        let overridden = graph
            .synthesize_join_path("orders", "addresses", &override_opts)
            .expect("override resolves");
        assert_eq!(overridden.roles(), vec!["shipping_address"]);

        assert!(graph.set_default_role("orders", "addresses", "billing_address"));
        let defaulted = graph
            .synthesize_join_path("orders", "addresses", &JoinPathOptions::default())
            .expect("default role resolves");
        assert_eq!(defaulted.roles(), vec!["billing_address"]);
    }

    #[test]
    fn detects_pk_anchored_shared_hub_bridge_and_rejects_unanchored_hub() {
        let catalog = sample_catalog();
        let graph = JoinGraph::from_effective_catalog(&catalog);

        let resolution = graph
            .synthesize_or_bridge(
                "commerce.OrderLine",
                "finance.Invoice",
                &JoinPathOptions::default(),
            )
            .expect("PK-anchored bridge");

        let JoinResolution::SharedHubBridge(bridge) = resolution else {
            panic!("expected shared-hub bridge");
        };
        assert_eq!(bridge.hub, "crm.Customer");
        assert_eq!(bridge.hub_primary_key, vec!["id".to_owned()]);
        assert_eq!(bridge.left_path.roles(), vec!["order", "customer"]);
        assert_eq!(bridge.right_path.roles(), vec!["customer"]);
        assert_eq!(bridge.total_hops, 3);
        assert!(bridge.requires_pre_aggregation);

        let mut unanchored = JoinGraph::new();
        unanchored.add_node(JoinNode::new("shipments", vec!["id".to_owned()]));
        unanchored.add_node(JoinNode::new("invoices", vec!["id".to_owned()]));
        unanchored.add_node(JoinNode::new("unkeyed_hub", Vec::new()));
        unanchored.add_edge(JoinEdge::many_to_one("shipments", "unkeyed_hub", "hub"));
        unanchored.add_edge(JoinEdge::many_to_one("invoices", "unkeyed_hub", "hub"));

        let err = unanchored
            .synthesize_or_bridge("shipments", "invoices", &JoinPathOptions::default())
            .expect_err("hub without PK must be rejected");
        assert_eq!(
            err,
            JoinPathError::UnanchoredSharedHub {
                left: "shipments".to_owned(),
                right: "invoices".to_owned(),
                hubs_without_pk: vec!["unkeyed_hub".to_owned()],
            }
        );
    }

    #[test]
    fn equal_length_diamond_paths_fail_closed() {
        let mut graph = JoinGraph::new();
        graph.add_node(JoinNode::new("a", vec!["id".to_owned()]));
        graph.add_node(JoinNode::new("b", vec!["id".to_owned()]));
        graph.add_node(JoinNode::new("c", vec!["id".to_owned()]));
        graph.add_node(JoinNode::new("d", vec!["id".to_owned()]));
        graph.add_edge(JoinEdge::many_to_one("a", "b", "to_b"));
        graph.add_edge(JoinEdge::many_to_one("a", "c", "to_c"));
        graph.add_edge(JoinEdge::many_to_one("b", "d", "b_to_d"));
        graph.add_edge(JoinEdge::many_to_one("c", "d", "c_to_d"));

        let err = graph
            .synthesize_join_path("a", "d", &JoinPathOptions::default())
            .expect_err("diamond ambiguity must fail closed");
        assert!(matches!(err, JoinPathError::AmbiguousPaths { .. }));
    }

    #[test]
    fn longer_multi_role_branch_does_not_block_shorter_unambiguous_path() {
        let mut graph = JoinGraph::new();
        graph.add_node(JoinNode::new("orders", vec!["id".to_owned()]));
        graph.add_node(JoinNode::new("addresses", vec!["id".to_owned()]));
        graph.add_node(JoinNode::new("regions", vec!["code".to_owned()]));
        graph.add_edge(JoinEdge::many_to_one("orders", "regions", "region"));
        graph.add_edge(JoinEdge::many_to_one(
            "orders",
            "addresses",
            "billing_address",
        ));
        graph.add_edge(JoinEdge::many_to_one(
            "orders",
            "addresses",
            "shipping_address",
        ));
        graph.add_edge(JoinEdge::many_to_one("addresses", "regions", "region"));

        let path = graph
            .synthesize_join_path("orders", "regions", &JoinPathOptions::default())
            .expect("shorter unambiguous path must not be blocked by longer multi-role branch");
        assert_eq!(path.hop_count(), 1);
        assert_eq!(path.roles(), vec!["region"]);
    }
}
