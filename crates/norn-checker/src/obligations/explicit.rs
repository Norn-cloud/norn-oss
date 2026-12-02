pub(crate) mod expr;
pub(crate) mod linear;

use std::collections::{BTreeMap, VecDeque};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub max_steps: u64,
    pub max_states: usize,
    pub max_depth: usize,
    pub max_memory_bytes: u64,
}

impl Budget {
    pub const ADMISSION: Self = Self {
        max_steps: 262_144,
        max_states: 16_384,
        max_depth: 16_384,
        max_memory_bytes: 8 * 1024 * 1024,
    };

    #[must_use]
    pub fn to_json(self) -> serde_json::Value {
        serde_json::json!({
            "maxSteps": self.max_steps,
            "maxStates": self.max_states,
            "maxDepth": self.max_depth,
            "maxMemoryBytes": self.max_memory_bytes,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Halt {
    Budget(String),
    Error(String),
}

#[derive(Debug)]
pub struct Meter {
    steps: u64,
    limit: u64,
}

impl Meter {
    pub fn step(&mut self) -> Result<(), Halt> {
        self.steps = self.steps.saturating_add(1);
        if self.steps > self.limit {
            return Err(Halt::Budget(format!(
                "step budget of {} exhausted",
                self.limit
            )));
        }
        Ok(())
    }
}

pub trait System {
    type State: Clone + Ord;
    type Label: Clone;
    fn initial(&self) -> Result<Vec<Self::State>, Halt>;
    fn successors(
        &self,
        state: &Self::State,
        meter: &mut Meter,
        out: &mut Vec<(Self::Label, Self::State)>,
    ) -> Result<(), Halt>;
    fn state_bytes(&self) -> u64;
}

#[derive(Debug, Clone)]
pub struct Explored<S, L> {
    pub state: S,
    pub parent: Option<(usize, L)>,
    pub depth: usize,
    pub edges: Option<Vec<(L, usize)>>,
}

#[derive(Debug, Clone)]
pub struct Graph<S, L> {
    pub nodes: Vec<Explored<S, L>>,
    pub steps: u64,
    pub halted: Option<String>,
}

impl<S: Clone, L: Clone> Graph<S, L> {
    #[must_use]
    pub const fn complete(&self) -> bool {
        self.halted.is_none()
    }

    #[must_use]
    pub fn trace(&self, index: usize) -> Vec<(Option<L>, S)> {
        let mut path = Vec::new();
        let mut at = Some(index);
        while let Some(current) = at {
            let Some(node) = self.nodes.get(current) else {
                break;
            };
            path.push((
                node.parent.as_ref().map(|(_, l)| l.clone()),
                node.state.clone(),
            ));
            at = node.parent.as_ref().map(|(parent, _)| *parent);
            if path.len() > self.nodes.len() {
                break;
            }
        }
        path.reverse();
        path
    }
}

pub fn explore<T: System>(system: &T, budget: &Budget) -> Result<Graph<T::State, T::Label>, Halt> {
    let mut graph = Graph {
        nodes: Vec::new(),
        steps: 0,
        halted: None,
    };
    let mut index: BTreeMap<T::State, usize> = BTreeMap::new();
    let mut queue = VecDeque::new();
    let per_state = system.state_bytes().saturating_add(64);
    let admit = |graph: &Graph<T::State, T::Label>| -> Result<(), Halt> {
        if graph.nodes.len() >= budget.max_states {
            return Err(Halt::Budget(format!(
                "state budget of {} exhausted",
                budget.max_states
            )));
        }
        let count = u64::try_from(graph.nodes.len().saturating_add(1)).unwrap_or(u64::MAX);
        if count.saturating_mul(per_state) > budget.max_memory_bytes {
            return Err(Halt::Budget(format!(
                "memory budget of {} bytes exhausted",
                budget.max_memory_bytes
            )));
        }
        Ok(())
    };
    for state in system.initial()? {
        if index.contains_key(&state) {
            continue;
        }
        if let Err(halt) = admit(&graph) {
            return halted(graph, halt);
        }
        let id = graph.nodes.len();
        index.insert(state.clone(), id);
        graph.nodes.push(Explored {
            state,
            parent: None,
            depth: 0,
            edges: None,
        });
        queue.push_back(id);
    }
    let mut meter = Meter {
        steps: 0,
        limit: budget.max_steps,
    };
    let mut out = Vec::new();
    while let Some(at) = queue.pop_front() {
        let Some(node) = graph.nodes.get(at) else {
            return Err(Halt::Error("explored index".into()));
        };
        if node.depth >= budget.max_depth {
            graph.steps = meter.steps;
            return halted(
                graph,
                Halt::Budget(format!("depth budget of {} exhausted", budget.max_depth)),
            );
        }
        let (state, depth) = (node.state.clone(), node.depth.saturating_add(1));
        out.clear();
        if let Err(halt) = system.successors(&state, &mut meter, &mut out) {
            graph.steps = meter.steps.min(budget.max_steps);
            return halted(graph, halt);
        }
        let mut edges = Vec::with_capacity(out.len());
        for (label, next) in out.drain(..) {
            let target = if let Some(found) = index.get(&next) {
                *found
            } else {
                if let Err(halt) = admit(&graph) {
                    graph.steps = meter.steps;
                    return halted(graph, halt);
                }
                let id = graph.nodes.len();
                index.insert(next.clone(), id);
                graph.nodes.push(Explored {
                    state: next,
                    parent: Some((at, label.clone())),
                    depth,
                    edges: None,
                });
                queue.push_back(id);
                id
            };
            edges.push((label, target));
        }
        if let Some(node) = graph.nodes.get_mut(at) {
            node.edges = Some(edges);
        }
    }
    graph.steps = meter.steps;
    Ok(graph)
}

fn halted<S, L>(mut graph: Graph<S, L>, halt: Halt) -> Result<Graph<S, L>, Halt> {
    match halt {
        Halt::Budget(reason) => {
            graph.halted = Some(reason);
            Ok(graph)
        }
        Halt::Error(reason) => Err(Halt::Error(reason)),
    }
}

#[cfg(test)]
mod tests {
    use super::{Budget, Halt, Meter, System, explore};

    struct Counter {
        limit: u32,
    }

    impl System for Counter {
        type State = u32;
        type Label = u32;

        fn initial(&self) -> Result<Vec<u32>, Halt> {
            Ok(vec![0])
        }

        fn successors(
            &self,
            state: &u32,
            meter: &mut Meter,
            out: &mut Vec<(u32, u32)>,
        ) -> Result<(), Halt> {
            for step in [1, 2] {
                meter.step()?;
                let next = state.saturating_add(step);
                if next <= self.limit {
                    out.push((step, next));
                }
            }
            Ok(())
        }

        fn state_bytes(&self) -> u64 {
            4
        }
    }

    #[test]
    fn explores_every_reachable_state_with_shortest_traces() {
        let explored = explore(&Counter { limit: 10 }, &Budget::ADMISSION).expect("explored");
        assert!(explored.complete());
        assert_eq!(explored.nodes.len(), 11);
        let ten = explored
            .nodes
            .iter()
            .position(|node| node.state == 10)
            .expect("reached");
        let trace = explored.trace(ten);
        assert_eq!(
            trace.len(),
            6,
            "five steps of two: breadth-first is shortest"
        );
        assert_eq!(trace.first().map(|(_, state)| *state), Some(0));
        assert_eq!(explored.steps, 22);
    }

    #[test]
    fn every_exhausted_budget_halts_and_never_passes() {
        let system = Counter { limit: 1_000 };
        let budgets = [
            Budget {
                max_steps: 10,
                ..Budget::ADMISSION
            },
            Budget {
                max_states: 10,
                ..Budget::ADMISSION
            },
            Budget {
                max_depth: 3,
                ..Budget::ADMISSION
            },
            Budget {
                max_memory_bytes: 400,
                ..Budget::ADMISSION
            },
        ];
        for budget in budgets {
            let explored = explore(&system, &budget).expect("a budget is not an error");
            assert!(!explored.complete(), "{budget:?}");
            assert!(explored.nodes.len() < 1_001);
        }
        assert_eq!(
            explore(&system, &budgets[0]).expect("halted").halted,
            explore(&system, &budgets[0]).expect("halted").halted,
            "deterministic"
        );
    }
}
