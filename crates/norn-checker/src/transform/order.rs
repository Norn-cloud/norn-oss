//! Bounded ordering and reachability of relational plan nodes.
use super::{BTreeMap, Diagnostic, ViewNode, codes, finding, pointer_token, valid_name};
fn node_inputs(node: &ViewNode) -> Vec<&str> {
    match node {
        ViewNode::Scan(_) => Vec::new(),
        ViewNode::Filter(n) => vec![&n.input],
        ViewNode::Project(n) => vec![&n.input],
        ViewNode::Join(n) => vec![&n.left, &n.right],
        ViewNode::Aggregate(n) => vec![&n.input],
        ViewNode::Window(n) => vec![&n.input],
        ViewNode::Union(n) => n.inputs.iter().map(String::as_str).collect(),
        ViewNode::Dedupe(n) => vec![&n.input],
    }
}

/// Evaluation order: every node after its inputs. Unknown references,
/// cycles, unreachable nodes and an unknown output refuse.
pub(super) fn topological(
    plan: &norn_ir::RelationalPlan,
    out: &mut Vec<Diagnostic>,
) -> Option<Vec<String>> {
    let before = out.len();
    if plan.nodes.is_empty() || plan.nodes.len() > 256 {
        out.push(finding(
            codes::INVALID_PLAN,
            "a relational plan has 1 to 256 nodes",
            "/payload/calc/nodes",
        ));
        return None;
    }
    for (id, node) in &plan.nodes {
        if !valid_name(id) {
            out.push(finding(
                codes::INVALID_PLAN,
                format!("node id {id:?} must be a lower-case identifier"),
                format!("/payload/calc/nodes/{}", pointer_token(id)),
            ));
        }
        for input in node_inputs(node) {
            if !plan.nodes.contains_key(input) {
                out.push(finding(
                    codes::INVALID_PLAN,
                    format!("node {id:?} reads unknown node {input:?}"),
                    format!("/payload/calc/nodes/{}", pointer_token(id)),
                ));
            }
        }
    }
    if !plan.nodes.contains_key(&plan.output) {
        out.push(finding(
            codes::INVALID_PLAN,
            format!("output node {:?} is not declared", plan.output),
            "/payload/calc/output",
        ));
    }
    if out.len() > before {
        return None;
    }
    let mut order = Vec::new();
    let mut state: BTreeMap<&str, bool> = BTreeMap::new();
    let mut stack: Vec<(&str, bool)> = vec![(plan.output.as_str(), false)];
    while let Some((id, expanded)) = stack.pop() {
        if expanded {
            state.insert(id, true);
            order.push(id.to_owned());
            continue;
        }
        match state.get(id) {
            Some(true) => continue,
            Some(false) => {
                out.push(finding(
                    codes::INVALID_PLAN,
                    format!("node {id:?} is part of a cycle"),
                    format!("/payload/calc/nodes/{}", pointer_token(id)),
                ));
                return None;
            }
            None => {}
        }
        state.insert(id, false);
        stack.push((id, true));
        let inputs = plan.nodes.get(id).map_or_default(node_inputs);
        for input in inputs.into_iter().rev() {
            match state.get(input) {
                Some(true) => {}
                Some(false) => {
                    out.push(finding(
                        codes::INVALID_PLAN,
                        format!("node {input:?} is part of a cycle"),
                        format!("/payload/calc/nodes/{}", pointer_token(input)),
                    ));
                    return None;
                }
                None => stack.push((input, false)),
            }
        }
    }
    for id in plan.nodes.keys() {
        if !state.contains_key(id.as_str()) {
            out.push(finding(
                codes::INVALID_PLAN,
                format!("node {id:?} does not contribute to the output"),
                format!("/payload/calc/nodes/{}", pointer_token(id)),
            ));
        }
    }
    (out.len() == before).then_some(order)
}
