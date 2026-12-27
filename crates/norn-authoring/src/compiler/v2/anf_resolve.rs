use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{BinOp, Block, Literal, Op, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use tsrs_ast::{Kind, Node};
use tsrs_core::P;

use super::money::Money;
use super::{Binding, Core, LexicalScope, Lowered, constant, lit, unbounded};
use crate::compiler::types::CompileError;
use crate::compiler::v2::core_ty;
use crate::compiler::v2::lambda::{Step, step};
use crate::compiler::v2::syntax::{Namespace, Scope, is_member_id};

const MAX_SOURCES: usize = 8;
const MAX_CASES: usize = 8;
const SETTLED: &str = "settled";
const REVIEW: &str = "review";
const MISSING: &str = "missing";
const CONFLICT: &str = "conflict";
const CURRENCY_MISMATCH: &str = "currency_mismatch";
const MISSING_MODES: &str = ".onMissing takes \"useNext\" or \"review\"";
const CONFLICT_MODES: &str =
    ".onConflict takes \"review\", or \"preferHighest\" with the reason the highest source may win";

pub(super) struct Link {
    name: &'static str,
    args: &'static [P<Node>],
    at: P<Node>,
}

#[derive(Clone, Copy)]
struct Source {
    name: &'static str,
    value: ValueId,
    optional: bool,
}

struct Priced {
    amount: Source,
    currency: Source,
    ty: CoreType,
}

#[derive(Clone, Copy)]
enum Verdict {
    Use(Source, Option<&'static str>),
    Review(&'static str),
}

struct Case {
    present: Vec<Source>,
    when: P<Node>,
    verdict: Verdict,
}

struct Policy {
    cases: Vec<Case>,
    order: Vec<Source>,
    review_missing: bool,
    highest_reason: Option<&'static str>,
}

#[derive(Clone, Copy)]
enum Field {
    Value { empty: ValueId },
    Source,
    Outcome,
    Reason,
}

struct Plan {
    policy: Policy,
    inner: CoreType,
    field: Field,
    out: CoreType,
    at: P<Node>,
    depth: usize,
}

impl Verdict {
    fn reason(self) -> Option<&'static str> {
        match self {
            Self::Use(_, reason) => reason,
            Self::Review(reason) => Some(reason),
        }
    }
}

impl Policy {
    fn reason_bytes(&self, currencies: bool, at: P<Node>) -> Result<u32, CompileError> {
        let longest = self
            .cases
            .iter()
            .filter_map(|case| case.verdict.reason())
            .chain(self.highest_reason)
            .chain([MISSING, CONFLICT])
            .chain(currencies.then_some(CURRENCY_MISMATCH))
            .map(str::len)
            .max()
            .unwrap_or_default();
        u32::try_from(longest).map_err(|error| unbounded(at, &error.to_string()))
    }
}

impl Core<'_> {
    pub(super) fn chain(&self, input: P<Node>) -> Option<(P<Node>, Vec<Link>)> {
        let mut links = Vec::new();
        let mut node = Scope::unwrap(input);
        loop {
            if let Some((Namespace::Norn, "resolve", call)) = self.scope.builder_call(node) {
                links.reverse();
                return Some((call, links));
            }
            if node.kind() != Kind::CallExpression {
                return None;
            }
            let call = node.as_call_expression();
            let callee = Scope::unwrap(call.expression());
            if callee.kind() != Kind::PropertyAccessExpression {
                return None;
            }
            let access = callee.as_property_access_expression();
            links.push(Link {
                name: access.name().text(),
                args: call.arguments().nodes(),
                at: access.name(),
            });
            node = Scope::unwrap(access.expression());
        }
    }

    pub(super) fn resolution(
        &mut self,
        node: P<Node>,
        depth: usize,
    ) -> Result<Option<Lowered>, CompileError> {
        let access = node.as_property_access_expression();
        let receiver = Scope::unwrap(access.expression());
        let local = if receiver.kind() == Kind::Identifier {
            self.env.lexical.local(receiver)
        } else {
            None
        };
        let Some((root, links)) = self.chain(local.unwrap_or(receiver)) else {
            return Ok(None);
        };
        if !matches!(self.env.lexical, LexicalScope::Decision(_)) {
            return Err(refused(
                node,
                "Norn.resolve settles values inside the decide of an action",
            ));
        }
        let field = access.name();
        let lowered = if local.is_some() {
            self.guarded(receiver, |core| core.resolve(field, root, &links, depth))
        } else {
            self.resolve(field, root, &links, depth)
        };
        lowered.map(Some)
    }

    fn resolve(
        &mut self,
        name: P<Node>,
        root: P<Node>,
        links: &[Link],
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let (sources, inner) = self.sources(root, depth)?;
        let policy = self.policy(root, &sources, links)?;
        let priced = self.priced(&sources, root)?;
        let mismatch = if priced.is_empty() {
            None
        } else {
            Some(self.mismatch(&priced, name)?.0)
        };
        let (field, out) = match name.text() {
            "value" => {
                let (empty, out) =
                    self.bind(optional(inner.clone()), constant(Literal::None), name)?;
                (Field::Value { empty }, out)
            }
            "source" => {
                let values = sources
                    .iter()
                    .map(|source| source.name.to_owned())
                    .collect();
                (Field::Source, optional(CoreType::Enum { values }))
            }
            "outcome" => {
                let values = BTreeSet::from([SETTLED.to_owned(), REVIEW.to_owned()]);
                (Field::Outcome, CoreType::Enum { values })
            }
            "reason" => {
                let max_bytes = policy.reason_bytes(mismatch.is_some(), name)?;
                (Field::Reason, optional(CoreType::Text { max_bytes }))
            }
            "disagreed" => {
                return self.unless(
                    mismatch,
                    CoreType::Bool,
                    name,
                    |core| core.flag(true, name),
                    |core| core.disagreed(&policy.order, &inner, name),
                );
            }
            other => {
                return Err(refused(
                    name,
                    format!(
                        "a resolution has value, source, outcome, reason and disagreed, not {other}"
                    ),
                ));
            }
        };
        let plan = Plan {
            policy,
            inner,
            field,
            out,
            at: name,
            depth,
        };
        self.unless(
            mismatch,
            plan.out.clone(),
            name,
            |core| core.settle(&plan, Verdict::Review(CURRENCY_MISMATCH)),
            |core| core.cases(&plan, &plan.policy.cases),
        )
    }

    fn unless(
        &mut self,
        mismatch: Option<ValueId>,
        ty: CoreType,
        at: P<Node>,
        then: impl FnOnce(&mut Self) -> Result<Lowered, CompileError>,
        otherwise: impl FnOnce(&mut Self) -> Result<Lowered, CompileError>,
    ) -> Result<Lowered, CompileError> {
        match mismatch {
            Some(cond) => self.choose((cond, ty), at, then, otherwise),
            None => otherwise(self),
        }
    }

    fn priced(&mut self, sources: &[Source], root: P<Node>) -> Result<Vec<Priced>, CompileError> {
        if !sources
            .iter()
            .any(|source| self.amounts.contains_key(&source.value))
        {
            return Ok(Vec::new());
        }
        let mut paths = Vec::new();
        for source in sources {
            let Some(Money::In(path)) = self.amounts.get(&source.value) else {
                return Err(refused(
                    root,
                    format!(
                        "the currency of candidate {:?} is unknown; read every candidate directly from a property with a currencySource",
                        source.name
                    ),
                ));
            };
            paths.push(path.clone());
        }
        if paths.windows(2).all(|pair| pair.first() == pair.last()) {
            return Ok(Vec::new());
        }
        let mut priced: Vec<Priced> = Vec::new();
        for (&amount, path) in sources.iter().zip(&paths) {
            let hops = path.hops.iter().map(|hop| hop.0.as_str());
            let segments: Vec<&str> = hops.chain([path.property.0.as_str()]).collect();
            let (value, ty) = self.read(&path.alias, &segments, root, false)?;
            let (optional, ty) = match ty {
                CoreType::Option { inner } => (true, *inner),
                required => (false, required),
            };
            let shared = priced.iter().all(|other| comparable(&other.ty, &ty));
            if !(shared && comparable(&ty, &ty)) {
                return Err(refused(
                    root,
                    format!(
                        "the currency of candidate {:?} cannot equal the currency of the other candidates; use T.currency() or enums that share a code",
                        amount.name
                    ),
                ));
            }
            let currency = Source {
                name: amount.name,
                value,
                optional,
            };
            priced.push(Priced {
                amount,
                currency,
                ty,
            });
        }
        Ok(priced)
    }

    fn mismatch(&mut self, priced: &[Priced], at: P<Node>) -> Result<Lowered, CompileError> {
        let Some((first, rest)) = priced.split_first() else {
            return self.flag(false, at);
        };
        let present = self.present(first.amount, at)?;
        self.choose(
            (present, CoreType::Bool),
            at,
            |core| core.unmatched(first, rest, at),
            |core| core.mismatch(rest, at),
        )
    }

    fn unmatched(
        &mut self,
        first: &Priced,
        rest: &[Priced],
        at: P<Node>,
    ) -> Result<Lowered, CompileError> {
        let known = self.present(first.currency, at)?;
        self.choose(
            (known, CoreType::Bool),
            at,
            |core| {
                let (held, _) = core.take(first.currency, &first.ty, at)?;
                let mut any = core.flag(false, at)?;
                for other in rest {
                    let present = core.present(other.amount, at)?;
                    let (differs, _) = core.choose(
                        (present, CoreType::Bool),
                        at,
                        |core| core.unlike(held, other, at),
                        |core| core.flag(false, at),
                    )?;
                    any = core.test(BinOp::Or, any.0, differs, at)?;
                }
                Ok(any)
            },
            |core| core.flag(true, at),
        )
    }

    fn unlike(
        &mut self,
        held: ValueId,
        other: &Priced,
        at: P<Node>,
    ) -> Result<Lowered, CompileError> {
        let known = self.present(other.currency, at)?;
        self.choose(
            (known, CoreType::Bool),
            at,
            |core| {
                let (code, _) = core.take(other.currency, &other.ty, at)?;
                core.test(BinOp::Ne, held, code, at)
            },
            |core| core.flag(true, at),
        )
    }

    fn sources(
        &mut self,
        root: P<Node>,
        depth: usize,
    ) -> Result<(Vec<Source>, CoreType), CompileError> {
        let &[candidates] = root.as_call_expression().arguments().nodes() else {
            return Err(refused(
                root,
                "Norn.resolve({ source: value, ... }) takes one object of named candidates",
            ));
        };
        let entries = self.scope.entries(candidates)?;
        if !(2..=MAX_SOURCES).contains(&entries.len()) {
            return Err(refused(
                candidates,
                format!("a resolution compares 2 to {MAX_SOURCES} named candidates"),
            ));
        }
        let mut sources = Vec::new();
        let mut shared: Option<CoreType> = None;
        for (name, node, prop) in entries {
            if !is_member_id(name) {
                return Err(refused(
                    prop,
                    format!("source {name:?} must be a snake_case name"),
                ));
            }
            let (value, ty) = self.lower(node, depth)?;
            let (optional, inner) = match ty {
                CoreType::Option { inner } => (true, *inner),
                required => (false, required),
            };
            let joined = agreed(shared.as_ref().unwrap_or(&inner), &inner).ok_or_else(|| {
                refused(
                    prop,
                    format!(
                        "candidate {name:?} must be a scalar with the same type, scale and unit as the other candidates"
                    ),
                )
            })?;
            shared = Some(joined);
            sources.push(Source {
                name,
                value,
                optional,
            });
        }
        let shared = shared.ok_or_else(|| refused(candidates, "name the candidates to compare"))?;
        Ok((sources, shared))
    }

    fn policy(
        &self,
        root: P<Node>,
        sources: &[Source],
        links: &[Link],
    ) -> Result<Policy, CompileError> {
        let mut links = links.iter().peekable();
        let mut cases = Vec::new();
        while let Some(link) = links.next_if(|link| link.name == "when") {
            if cases.len() >= MAX_CASES {
                return Err(refused(
                    link.at,
                    format!("a resolution has at most {MAX_CASES} .when(...) cases"),
                ));
            }
            cases.push(self.case(sources, link)?);
        }
        let Some(first) = links.next_if(|link| link.name == "prefer") else {
            return Err(refused(
                links.peek().map_or(root, |link| link.at),
                "state the fallback order with .prefer(first).fallback(next) after any .when(...) cases",
            ));
        };
        let mut order = vec![self.ranked(sources, first)?];
        while let Some(link) = links.next_if(|link| link.name == "fallback") {
            let source = self.ranked(sources, link)?;
            distinct(&order, source, link.at)?;
            order.push(source);
        }
        if let Some(unused) = sources.iter().find(|source| !listed(&order, source.name)) {
            return Err(refused(
                root,
                format!(
                    "source {:?} is declared but never ranked; add it with .prefer(...) or .fallback(...)",
                    unused.name
                ),
            ));
        }
        let review_missing = match links.next_if(|link| link.name == "onMissing") {
            Some(link) => self.on_missing(link)?,
            None => false,
        };
        let Some(link) = links.next_if(|link| link.name == "onConflict") else {
            return Err(refused(
                links.peek().map_or(root, |link| link.at),
                "finish the resolution with .onConflict(\"review\") or .onConflict(\"preferHighest\", reason)",
            ));
        };
        let highest_reason = self.on_conflict(link)?;
        if let Some(extra) = links.next() {
            return Err(refused(
                extra.at,
                format!(".{} cannot follow .onConflict(...)", extra.name),
            ));
        }
        Ok(Policy {
            cases,
            order,
            review_missing,
            highest_reason,
        })
    }

    fn case(&self, sources: &[Source], link: &Link) -> Result<Case, CompileError> {
        let &[names, when, verdict] = link.args else {
            return Err(refused(
                link.at,
                ".when(sources, predicate, winner) takes the present sources, a predicate and a listed source or Norn.review(reason)",
            ));
        };
        let nodes = if self.scope.deref(names).kind() == Kind::ArrayLiteralExpression {
            self.scope.list(names)?
        } else {
            vec![names]
        };
        let mut present = Vec::new();
        for node in nodes {
            let source = self.declared(sources, node)?;
            distinct(&present, source, node)?;
            present.push(source);
        }
        if present.is_empty() {
            return Err(refused(
                names,
                "list at least one source that must be present",
            ));
        }
        let review = self.scope.builder_call(verdict);
        let verdict = if let Some((Namespace::Norn, "review", call)) = review {
            let &[reason] = call.as_call_expression().arguments().nodes() else {
                return Err(refused(call, "Norn.review(reason) takes one reason"));
            };
            Verdict::Review(self.review_reason(reason)?)
        } else {
            let winner = self.declared(sources, verdict)?;
            if !listed(&present, winner.name) {
                return Err(refused(
                    verdict,
                    format!(
                        "winner {:?} is not one of the sources this case requires to be present",
                        winner.name
                    ),
                ));
            }
            Verdict::Use(winner, None)
        };
        Ok(Case {
            present,
            when,
            verdict,
        })
    }

    fn declared(&self, sources: &[Source], node: P<Node>) -> Result<Source, CompileError> {
        let name = self.scope.string(node)?;
        sources
            .iter()
            .find(|source| source.name == name)
            .copied()
            .ok_or_else(|| refused(node, format!("{name:?} is not a declared source")))
    }

    fn ranked(&self, sources: &[Source], link: &Link) -> Result<Source, CompileError> {
        let &[source] = link.args else {
            return Err(refused(
                link.at,
                format!(".{} takes exactly one source", link.name),
            ));
        };
        self.declared(sources, source)
    }

    fn on_missing(&self, link: &Link) -> Result<bool, CompileError> {
        let &[mode] = link.args else {
            return Err(refused(link.at, MISSING_MODES));
        };
        match self.scope.string(mode)? {
            "useNext" => Ok(false),
            "review" => Ok(true),
            _ => Err(refused(mode, MISSING_MODES)),
        }
    }

    fn on_conflict(&self, link: &Link) -> Result<Option<&'static str>, CompileError> {
        let Some((&mode, rest)) = link.args.split_first() else {
            return Err(refused(link.at, CONFLICT_MODES));
        };
        match (self.scope.string(mode)?, rest) {
            ("review", []) => Ok(None),
            ("preferHighest", &[reason]) => self.reason(reason).map(Some),
            _ => Err(refused(link.at, CONFLICT_MODES)),
        }
    }

    fn review_reason(&self, node: P<Node>) -> Result<&'static str, CompileError> {
        let reason = self.reason(node)?;
        if [MISSING, CONFLICT, CURRENCY_MISMATCH].contains(&reason) {
            return Err(refused(
                node,
                format!("{reason:?} is a built-in reason; state a reason of your own"),
            ));
        }
        Ok(reason)
    }

    fn reason(&self, node: P<Node>) -> Result<&'static str, CompileError> {
        let reason = self.scope.string(node)?;
        if reason.trim().is_empty() {
            return Err(refused(node, "state a reason that is not blank"));
        }
        Ok(reason)
    }

    fn cases(&mut self, plan: &Plan, cases: &[Case]) -> Result<Lowered, CompileError> {
        let Some((case, rest)) = cases.split_first() else {
            return self.prefer(plan, &plan.policy.order);
        };
        let at = plan.at;
        let present = self.all_present(&case.present, at)?;
        let (matched, _) = self.choose(
            (present, CoreType::Bool),
            at,
            |core| core.predicate(plan, case),
            |core| core.flag(false, at),
        )?;
        self.choose(
            (matched, plan.out.clone()),
            at,
            |core| core.settle(plan, case.verdict),
            |core| core.cases(plan, rest),
        )
    }

    fn predicate(&mut self, plan: &Plan, case: &Case) -> Result<Lowered, CompileError> {
        let node = Scope::unwrap(case.when);
        if node.kind() == Kind::ArrowFunction && node.parameters().is_empty() {
            return self.callback(&step::<0>(node)?, [], plan.depth);
        }
        let step = step::<1>(node)?;
        let mut present = BTreeMap::new();
        for &source in &case.present {
            present.insert(source.name, self.take(source, &plan.inner, node)?);
        }
        self.callback(&step, [Binding::Present(present)], plan.depth)
    }

    fn callback<const N: usize>(
        &mut self,
        step: &Step<N>,
        args: [Binding; N],
        depth: usize,
    ) -> Result<Lowered, CompileError> {
        let (block, ty) = self.list_step(step, args, depth, Self::lower)?;
        lit::boolean(&ty, step.result)?;
        self.lets.extend(block.lets);
        Ok((block.result, ty))
    }

    fn prefer(&mut self, plan: &Plan, order: &[Source]) -> Result<Lowered, CompileError> {
        let Some((&first, rest)) = order.split_first() else {
            return self.settle(plan, Verdict::Review(MISSING));
        };
        let present = self.present(first, plan.at)?;
        self.choose(
            (present, plan.out.clone()),
            plan.at,
            |core| core.highest(plan, first, rest),
            |core| {
                if plan.policy.review_missing {
                    core.settle(plan, Verdict::Review(MISSING))
                } else {
                    core.prefer(plan, rest)
                }
            },
        )
    }

    fn highest(
        &mut self,
        plan: &Plan,
        first: Source,
        rest: &[Source],
    ) -> Result<Lowered, CompileError> {
        let agreed = Verdict::Use(first, None);
        if rest.is_empty() {
            return self.settle(plan, agreed);
        }
        let (conflict, _) = self.conflict(first, rest, &plan.inner, plan.at)?;
        let verdict = match plan.policy.highest_reason {
            Some(reason) => Verdict::Use(first, Some(reason)),
            None => Verdict::Review(CONFLICT),
        };
        self.choose(
            (conflict, plan.out.clone()),
            plan.at,
            |core| core.settle(plan, verdict),
            |core| core.settle(plan, agreed),
        )
    }

    fn settle(&mut self, plan: &Plan, verdict: Verdict) -> Result<Lowered, CompileError> {
        let literal = match (plan.field, verdict) {
            (Field::Value { .. }, Verdict::Use(source, _)) => {
                return Ok((source.value, plan.out.clone()));
            }
            (Field::Value { empty }, Verdict::Review(_)) => return Ok((empty, plan.out.clone())),
            (Field::Source, Verdict::Use(source, _)) => Literal::Enum(source.name.to_owned()),
            (Field::Outcome, Verdict::Use(..)) => Literal::Enum(SETTLED.to_owned()),
            (Field::Outcome, Verdict::Review(_)) => Literal::Enum(REVIEW.to_owned()),
            (Field::Reason, Verdict::Use(_, Some(reason)) | Verdict::Review(reason)) => {
                Literal::Text(reason.to_owned())
            }
            (Field::Source, Verdict::Review(_)) | (Field::Reason, Verdict::Use(_, None)) => {
                return self.bind(plan.out.clone(), constant(Literal::None), plan.at);
            }
        };
        let ty = core_ty::unwrap_option(&plan.out).clone();
        self.bind(ty, constant(literal), plan.at)
    }

    fn disagreed(
        &mut self,
        order: &[Source],
        inner: &CoreType,
        at: P<Node>,
    ) -> Result<Lowered, CompileError> {
        let Some((&first, rest)) = order.split_first().filter(|(_, rest)| !rest.is_empty()) else {
            return self.flag(false, at);
        };
        let present = self.present(first, at)?;
        self.choose(
            (present, CoreType::Bool),
            at,
            |core| core.conflict(first, rest, inner, at),
            |core| core.disagreed(rest, inner, at),
        )
    }

    fn conflict(
        &mut self,
        first: Source,
        rest: &[Source],
        inner: &CoreType,
        at: P<Node>,
    ) -> Result<Lowered, CompileError> {
        let (highest, _) = self.take(first, inner, at)?;
        let mut any = self.flag(false, at)?;
        for &other in rest {
            let present = self.present(other, at)?;
            let (differs, _) = self.choose(
                (present, CoreType::Bool),
                at,
                |core| {
                    let (lower, _) = core.take(other, inner, at)?;
                    core.test(BinOp::Ne, highest, lower, at)
                },
                |core| core.flag(false, at),
            )?;
            any = self.test(BinOp::Or, any.0, differs, at)?;
        }
        Ok(any)
    }

    fn all_present(&mut self, sources: &[Source], at: P<Node>) -> Result<ValueId, CompileError> {
        let mut all: Option<ValueId> = None;
        for &source in sources {
            let rhs = self.present(source, at)?;
            all = Some(match all {
                Some(lhs) => self.test(BinOp::And, lhs, rhs, at)?.0,
                None => rhs,
            });
        }
        all.ok_or_else(|| refused(at, "list at least one source that must be present"))
    }

    fn present(&mut self, source: Source, at: P<Node>) -> Result<ValueId, CompileError> {
        if !source.optional {
            return Ok(self.flag(true, at)?.0);
        }
        let op = Op::Un {
            fun: UnOp::IsSome,
            arg: source.value,
        };
        Ok(self.bind(CoreType::Bool, op, at)?.0)
    }

    fn take(
        &mut self,
        source: Source,
        inner: &CoreType,
        at: P<Node>,
    ) -> Result<Lowered, CompileError> {
        if !source.optional {
            return Ok((source.value, inner.clone()));
        }
        let op = Op::Unwrap {
            value: source.value,
        };
        self.bind(inner.clone(), op, at)
    }

    fn test(
        &mut self,
        fun: BinOp,
        lhs: ValueId,
        rhs: ValueId,
        at: P<Node>,
    ) -> Result<Lowered, CompileError> {
        self.bind(CoreType::Bool, Op::Bin { fun, lhs, rhs }, at)
    }

    fn flag(&mut self, value: bool, at: P<Node>) -> Result<Lowered, CompileError> {
        self.bind(CoreType::Bool, constant(Literal::Bool(value)), at)
    }

    fn choose(
        &mut self,
        (cond, ty): Lowered,
        at: P<Node>,
        then: impl FnOnce(&mut Self) -> Result<Lowered, CompileError>,
        otherwise: impl FnOnce(&mut Self) -> Result<Lowered, CompileError>,
    ) -> Result<Lowered, CompileError> {
        let then = self.scoped(then)?;
        let otherwise = self.scoped(otherwise)?;
        self.bind(
            ty,
            Op::If {
                cond,
                then,
                otherwise,
            },
            at,
        )
    }

    fn scoped(
        &mut self,
        build: impl FnOnce(&mut Self) -> Result<Lowered, CompileError>,
    ) -> Result<Block, CompileError> {
        let outer = std::mem::take(&mut self.lets);
        let lowered = build(self);
        let lets = std::mem::replace(&mut self.lets, outer);
        let (result, _) = lowered?;
        Ok(Block { lets, result })
    }
}

fn optional(inner: CoreType) -> CoreType {
    CoreType::Option {
        inner: Box::new(inner),
    }
}

fn listed(sources: &[Source], name: &str) -> bool {
    sources.iter().any(|source| source.name == name)
}

fn distinct(sources: &[Source], next: Source, at: P<Node>) -> Result<(), CompileError> {
    if listed(sources, next.name) {
        return Err(refused(
            at,
            format!("source {:?} is listed twice", next.name),
        ));
    }
    Ok(())
}

fn comparable(lhs: &CoreType, rhs: &CoreType) -> bool {
    match (lhs, rhs) {
        (CoreType::Enum { values: a }, CoreType::Enum { values: b }) => !a.is_disjoint(b),
        (CoreType::Currency, CoreType::Currency)
        | (CoreType::Text { .. }, CoreType::Text { .. }) => true,
        _ => false,
    }
}

fn agreed(lhs: &CoreType, rhs: &CoreType) -> Option<CoreType> {
    let same = match (lhs, rhs) {
        (CoreType::Int(_), CoreType::Int(_)) | (CoreType::Text { .. }, CoreType::Text { .. }) => {
            true
        }
        (CoreType::Decimal(_), CoreType::Decimal(_))
        | (CoreType::Quantity(_), CoreType::Quantity(_)) => {
            core_ty::numeric(lhs) == core_ty::numeric(rhs)
        }
        (
            CoreType::Bool
            | CoreType::Currency
            | CoreType::Enum { .. }
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration,
            _,
        ) => lhs == rhs,
        _ => false,
    };
    same.then(|| core_ty::join(lhs, rhs)).flatten()
}

pub(super) fn refused(at: P<Node>, message: impl Into<String>) -> CompileError {
    CompileError::new("NORN-V2-RESOLVE", message, at)
}
