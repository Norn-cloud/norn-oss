//! Resume handlers, exception raising, and decision-row emission split out of
//! [`super::lower_flow`].

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::expr::{Binding, CompareOp, Expr, ExprError, LogicalOp, Scope};
use super::expr_type::{ResolvedBinding, resolve_binding};
use super::flow_source_map::{FLOW_MAX_ROWS, RetryPolicy, SourceLocation, Step, retry_delay};
use super::lower_flow::{
    AwaitTask, FlowLowering, Frame, LowerBreak, Path, ResumeTask, RetryTask, format_whole_f64,
    snake_case_tag,
};
use super::value_schema::{ValueSchema, merge_schemas};

pub(super) struct EmitRow<'a> {
    pub(super) path: &'a Path,
    pub(super) to: &'a str,
    pub(super) commands: Vec<Expr>,
    pub(super) timers: Vec<Expr>,
    pub(super) what: &'a str,
    pub(super) at: Option<&'a SourceLocation>,
    pub(super) explicit_slots: Option<Expr>,
    pub(super) extra_owners: &'a [String],
}

pub(super) struct ResumePath<'a> {
    pub(super) state: &'a str,
    pub(super) event: &'a str,
    pub(super) extra_guards: Vec<Expr>,
    pub(super) names: &'a BTreeSet<String>,
    pub(super) source_map_context: Vec<String>,
    pub(super) source_map_owners: Vec<String>,
}

fn run_key_expr() -> Expr {
    Expr::input("slice", vec!["run".to_owned(), "run_id".to_owned()])
}

fn dot_path_expr(dotted: &str) -> Expr {
    let mut parts = dotted.split('.');
    let root = parts.next().unwrap_or("").to_owned();
    let path = parts.map(str::to_owned).collect();
    Expr::input(root, path)
}

impl FlowLowering<'_> {
    pub(super) fn expand_flow_expr(expr: &Expr, scope: &Scope) -> Result<Expr, ExprError> {
        match expr {
            Expr::Input { name, path } => {
                if name == "slice" || name == "event" {
                    return Ok(expr.clone());
                }
                let (resolved, _) = resolve_binding(scope.get(name), name, path)?;
                match resolved {
                    ResolvedBinding::Path { segments } => {
                        let (first, rest) = segments.split_first().ok_or_else(|| {
                            ExprError::new("NORN-FLOW-EXPRESSION", "empty flow binding path")
                        })?;
                        Ok(Expr::input(first.clone(), rest.to_vec()))
                    }
                    ResolvedBinding::Inline {
                        expr: inner,
                        scope: inner_scope,
                    } => Self::expand_flow_expr(&inner, &inner_scope),
                }
            }
            Expr::Literal(_) | Expr::Bound { .. } => Ok(expr.clone()),
            Expr::Not(inner) => Ok(Expr::not(Self::expand_flow_expr(inner, scope)?)),
            Expr::Binary { op, left, right } => Ok(Expr::binary(
                *op,
                Self::expand_flow_expr(left, scope)?,
                Self::expand_flow_expr(right, scope)?,
            )),
            Expr::Compare { op, left, right } => Ok(Expr::compare(
                *op,
                Self::expand_flow_expr(left, scope)?,
                Self::expand_flow_expr(right, scope)?,
            )),
            Expr::Logical { op, left, right } => Ok(Expr::Logical {
                op: *op,
                left: Box::new(Self::expand_flow_expr(left, scope)?),
                right: Box::new(Self::expand_flow_expr(right, scope)?),
            }),
            Expr::Conditional { condition, yes, no } => Ok(Expr::conditional(
                Self::expand_flow_expr(condition, scope)?,
                Self::expand_flow_expr(yes, scope)?,
                Self::expand_flow_expr(no, scope)?,
            )),
            Expr::Coalesce { value, fallback } => Ok(Expr::coalesce(
                Self::expand_flow_expr(value, scope)?,
                Self::expand_flow_expr(fallback, scope)?,
            )),
            Expr::Call { func, args } => {
                let mut out = Vec::with_capacity(args.len());
                for arg in args {
                    out.push(Self::expand_flow_expr(arg, scope)?);
                }
                Ok(Expr::call(*func, out))
            }
            Expr::Closure {
                func,
                list,
                binder,
                body,
            } => Ok(Expr::Closure {
                func: *func,
                list: Box::new(Self::expand_flow_expr(list, scope)?),
                binder: *binder,
                body: Box::new(Self::expand_flow_expr(body, scope)?),
            }),
            Expr::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(Self::expand_flow_expr(item, scope)?);
                }
                Ok(Expr::List(out))
            }
            Expr::Record(fields) => {
                let mut out = Vec::with_capacity(fields.len());
                for (k, v) in fields {
                    out.push((k.clone(), Self::expand_flow_expr(v, scope)?));
                }
                Ok(Expr::Record(out))
            }
        }
    }

    pub(super) fn resume_sleep(
        &mut self,
        step: &str,
        state: &str,
        names: &BTreeSet<String>,
        source_map_context: Vec<String>,
        owners: Vec<String>,
        next: Vec<Frame>,
    ) -> Result<(), LowerBreak> {
        let key = run_key_expr();
        let timer_key = Self::step_key(&Expr::input("event", vec!["runId".to_owned()]), step);
        let path = self.resumed(ResumePath {
            state,
            event: "timer",
            extra_guards: vec![
                Expr::compare(
                    CompareOp::Eq,
                    Expr::input("event", vec!["runId".to_owned()]),
                    key,
                ),
                Expr::compare(
                    CompareOp::Eq,
                    Expr::input("event", vec!["step".to_owned()]),
                    Expr::lit(Value::String(step.to_owned())),
                ),
                Expr::compare(
                    CompareOp::Eq,
                    Expr::input("event", vec!["attempt".to_owned()]),
                    Expr::lit(Value::Number(0.into())),
                ),
                Expr::compare(
                    CompareOp::Eq,
                    Expr::input("event", vec!["timerId".to_owned()]),
                    timer_key,
                ),
            ],
            names,
            source_map_context,
            source_map_owners: owners,
        });
        self.proceed(path, next)
    }

    pub(super) fn awaiting(&mut self, task: &AwaitTask) -> Result<(), LowerBreak> {
        let state = Self::awaiting_state(&task.node, task.attempt, task.policy.as_ref());
        let on_step = Expr::compare(
            CompareOp::Eq,
            Expr::input("event", vec!["step".to_owned()]),
            Expr::lit(Value::String(task.node.step.clone())),
        );
        let on_run = Expr::compare(
            CompareOp::Eq,
            Expr::input("event", vec!["runId".to_owned()]),
            run_key_expr(),
        );
        let on_attempt = Expr::compare(
            CompareOp::Eq,
            Expr::input("event", vec!["attempt".to_owned()]),
            Expr::lit(Value::Number(i64::from(task.attempt).into())),
        );
        let mut ok_path = self.resumed(ResumePath {
            state: &state,
            event: "result",
            extra_guards: vec![on_run.clone(), on_step.clone(), on_attempt.clone()],
            names: &task.names,
            source_map_context: task.source_map_context.clone(),
            source_map_owners: task.owners.clone(),
        });
        if let Some(bind) = &task.node.bind {
            ok_path.scope.insert(
                bind.clone(),
                Binding::Zen {
                    limits: None,
                    zen: format!("event.results.{}", task.node.step),
                    schema: task.node.func.output.clone(),
                },
            );
        }
        self.proceed(ok_path, task.next.clone())?;
        if task.node.func.errors.is_empty() {
            return Ok(());
        }
        let will_retry = task
            .policy
            .as_ref()
            .and_then(|p| p.recurs)
            .is_some_and(|recurs| task.attempt <= recurs);
        if will_retry && let Some(pol) = task.policy.as_ref() {
            return self.awaiting_retry(task, &state, pol, &[on_run, on_step, on_attempt]);
        }
        self.awaiting_fail(task, &state, &[on_run, on_step, on_attempt])
    }

    fn awaiting_retry(
        &mut self,
        task: &AwaitTask,
        state: &str,
        pol: &RetryPolicy,
        base_guards: &[Expr],
    ) -> Result<(), LowerBreak> {
        let next_attempt = task.attempt.saturating_add(1);
        let retrying = Self::retrying_state(&task.node, next_attempt);
        let delay_str = format_whole_f64(retry_delay(pol, task.attempt));
        let delay_i64 = delay_str.parse::<i64>().unwrap_or(0);
        for decl in &task.node.func.errors {
            let mut extra_guards = base_guards.to_vec();
            extra_guards.push(Expr::compare(
                CompareOp::Eq,
                Expr::input("event", vec!["failure".to_owned(), "_tag".to_owned()]),
                Expr::lit(Value::String(decl.tag.clone())),
            ));
            let fail_path = self.resumed(ResumePath {
                state,
                event: "failure",
                extra_guards,
                names: &task.names,
                source_map_context: task.source_map_context.clone(),
                source_map_owners: task.owners.clone(),
            });
            let timer = Expr::Record(vec![
                (
                    "kind".to_owned(),
                    Expr::lit(Value::String("timer".to_owned())),
                ),
                ("runId".to_owned(), fail_path.key.clone()),
                (
                    "step".to_owned(),
                    Expr::lit(Value::String(task.node.step.clone())),
                ),
                (
                    "attempt".to_owned(),
                    Expr::lit(Value::Number(i64::from(next_attempt).into())),
                ),
                (
                    "timerId".to_owned(),
                    Self::retry_timer_key(&fail_path.key, &task.node.step, next_attempt),
                ),
                (
                    "afterMillis".to_owned(),
                    Expr::lit(Value::Number(delay_i64.into())),
                ),
            ]);
            self.emit(EmitRow {
                path: &fail_path,
                to: &retrying,
                commands: Vec::new(),
                timers: vec![timer],
                what: &format!("retry {} after attempt {}", task.node.step, task.attempt),
                at: task.node.at(),
                explicit_slots: None,
                extra_owners: &[],
            })?;
        }
        self.enqueue_state(
            &retrying,
            task.node.at(),
            ResumeTask::Retrying(Box::new(RetryTask {
                node: task.node.clone(),
                next: task.next.clone(),
                policy: pol.clone(),
                names: task.names.clone(),
                next_attempt,
                retrying: retrying.clone(),
                source_map_context: task.source_map_context.clone(),
                owners: task.owners.clone(),
            })),
        );
        Ok(())
    }

    fn awaiting_fail(
        &mut self,
        task: &AwaitTask,
        state: &str,
        base_guards: &[Expr],
    ) -> Result<(), LowerBreak> {
        for decl in &task.node.func.errors {
            let mut extra_guards = base_guards.to_vec();
            extra_guards.push(Expr::compare(
                CompareOp::Eq,
                Expr::input("event", vec!["failure".to_owned(), "_tag".to_owned()]),
                Expr::lit(Value::String(decl.tag.clone())),
            ));
            let fail_path = self.resumed(ResumePath {
                state,
                event: "failure",
                extra_guards,
                names: &task.names,
                source_map_context: task.source_map_context.clone(),
                source_map_owners: task.owners.clone(),
            });
            let failure = Binding::Zen {
                limits: None,
                zen: "event.failure".to_owned(),
                schema: ValueSchema::object(Self::failure_record(decl)),
            };
            self.raise(fail_path, &task.next, &decl.tag, failure, task.node.at())?;
        }
        Ok(())
    }

    pub(super) fn retrying_resume(&mut self, task: &RetryTask) -> Result<(), LowerBreak> {
        let key = run_key_expr();
        let timer_key = Self::retry_timer_key(
            &Expr::input("event", vec!["runId".to_owned()]),
            &task.node.step,
            task.next_attempt,
        );
        let path = self.resumed(ResumePath {
            state: &task.retrying,
            event: "timer",
            extra_guards: vec![
                Expr::compare(
                    CompareOp::Eq,
                    Expr::input("event", vec!["runId".to_owned()]),
                    key,
                ),
                Expr::compare(
                    CompareOp::Eq,
                    Expr::input("event", vec!["step".to_owned()]),
                    Expr::lit(Value::String(task.node.step.clone())),
                ),
                Expr::compare(
                    CompareOp::Eq,
                    Expr::input("event", vec!["attempt".to_owned()]),
                    Expr::lit(Value::Number(i64::from(task.next_attempt).into())),
                ),
                Expr::compare(
                    CompareOp::Eq,
                    Expr::input("event", vec!["timerId".to_owned()]),
                    timer_key,
                ),
            ],
            names: &task.names,
            source_map_context: task.source_map_context.clone(),
            source_map_owners: task.owners.clone(),
        });
        let stored = match Self::expand_flow_expr(&task.node.input, &path.scope) {
            Ok(s) => s,
            Err(err) => {
                self.report(&err.code, err.message, task.node.at());
                Expr::lit(Value::Null)
            }
        };
        let cmd = Self::perform_command(&path.key, &task.node, task.next_attempt, stored);
        let next_state = Self::awaiting_state(&task.node, task.next_attempt, Some(&task.policy));
        self.emit(EmitRow {
            path: &path,
            to: &next_state,
            commands: vec![cmd],
            timers: Vec::new(),
            what: &format!("perform {} again", task.node.func.id),
            at: task.node.at(),
            explicit_slots: None,
            extra_owners: &task.owners,
        })?;
        self.enqueue_state(
            &next_state,
            task.node.at(),
            ResumeTask::Awaiting(Box::new(AwaitTask {
                node: task.node.clone(),
                next: task.next.clone(),
                policy: Some(task.policy.clone()),
                names: task.names.clone(),
                attempt: task.next_attempt,
                source_map_context: task.source_map_context.clone(),
                owners: task.owners.clone(),
            })),
        );
        Ok(())
    }

    pub(super) fn raise(
        &mut self,
        path: Path,
        cont: &[Frame],
        tag: &str,
        failure: Binding,
        at: Option<&SourceLocation>,
    ) -> Result<(), LowerBreak> {
        for idx in (0..cont.len()).rev() {
            let Some(Frame::Catch {
                tag: catch_tag,
                as_name,
                handler,
                node_source_map_id,
                source_map_context,
            }) = cont.get(idx)
            else {
                continue;
            };
            if catch_tag != tag {
                continue;
            }
            let below = cont.get(..idx).unwrap_or(&[]);
            let mut scope = Self::scope_at(below, &path.scope);
            let kept_names: BTreeSet<String> = scope.keys().cloned().collect();
            if let Some(name) = as_name {
                scope.insert(name.clone(), failure);
            }
            let next_ctx = Self::with_source_map(source_map_context, node_source_map_id.as_deref());
            let mut next_cont = below.to_vec();
            next_cont.push(Frame::Rest {
                steps: handler.clone(),
                index: 0,
                outer: kept_names,
                source_map_context: source_map_context.clone(),
            });
            let next_path = Path {
                scope,
                source_map_context: next_ctx,
                ..path
            };
            return self.proceed(next_path, next_cont);
        }
        let state = format!("failed_{}", snake_case_tag(tag));
        let value = match &failure {
            Binding::Zen {
                zen,
                schema: ValueSchema::Object(record),
                ..
            } => Expr::Record(
                record
                    .property_order
                    .iter()
                    .map(|name| (name.clone(), dot_path_expr(&format!("{zen}.{name}"))))
                    .collect(),
            ),
            Binding::Zen { zen, .. } => dot_path_expr(zen),
            Binding::Inline { inline, scope, .. } => match Self::expand_flow_expr(inline, scope) {
                Ok(r) => r,
                Err(err) => {
                    self.report(&err.code, err.message, at);
                    return Ok(());
                }
            },
        };
        let merged = self.merge_optional_schema(
            self.uncaught.clone(),
            match &failure {
                Binding::Zen { schema, .. } => Self::retained_binding(schema),
                Binding::Inline { schema, .. } => schema.clone(),
            },
            at,
            "uncaught failure",
        )?;
        self.uncaught = Some(merged);
        self.emit(EmitRow {
            path: &path,
            to: &state,
            commands: Vec::new(),
            timers: Vec::new(),
            what: &format!("fail {tag}"),
            at,
            explicit_slots: Some(Expr::Record(vec![("failure".to_owned(), value)])),
            extra_owners: &[],
        })?;
        self.terminal.insert(state);
        Ok(())
    }

    fn scope_at(below: &[Frame], scope: &Scope) -> Scope {
        let Some(Frame::Rest {
            steps,
            index,
            outer,
            ..
        }) = below.last()
        else {
            return scope.clone();
        };
        let before = steps.get(..*index).unwrap_or(&[]);
        scope
            .iter()
            .filter(|(name, _)| outer.contains(*name) || Self::declared_in(before, name))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    fn declared_in(steps: &[Step], name: &str) -> bool {
        steps.iter().any(|s| match s {
            Step::Perform(p) => p.bind.as_deref() == Some(name),
            Step::Retry { perform, .. } => perform.bind.as_deref() == Some(name),
            Step::Compose { name: cname, .. } => cname == name,
            Step::All { steps: inner, .. } => Self::declared_in(inner, name),
            Step::Sleep { .. }
            | Step::Route { .. }
            | Step::CatchTag { .. }
            | Step::Fail { .. }
            | Step::Succeed { .. }
            | Step::Value { .. } => false,
        })
    }

    pub(super) fn bindings_in(steps: &[Step], outer: &BTreeSet<String>) -> BTreeSet<String> {
        let mut out = outer.clone();
        for step in steps {
            match step {
                Step::Perform(p) => {
                    if let Some(b) = &p.bind {
                        out.insert(b.clone());
                    }
                }
                Step::Retry { perform, .. } => {
                    if let Some(b) = &perform.bind {
                        out.insert(b.clone());
                    }
                }
                Step::Compose { name, .. } => {
                    out.insert(name.clone());
                }
                Step::All { steps: inner, .. } => {
                    let sub = Self::bindings_in(inner, &BTreeSet::new());
                    out.extend(sub);
                }
                Step::Sleep { .. }
                | Step::Route { .. }
                | Step::CatchTag { .. }
                | Step::Fail { .. }
                | Step::Succeed { .. }
                | Step::Value { .. } => {}
            }
        }
        out
    }

    pub(super) fn merge_optional_schema(
        &mut self,
        current: Option<ValueSchema>,
        next: ValueSchema,
        at: Option<&SourceLocation>,
        what: &str,
    ) -> Result<ValueSchema, LowerBreak> {
        self.budget.assert_schema(&next)?;
        let Some(curr) = current else {
            return Ok(next);
        };
        self.budget.assert_schema(&curr)?;
        match merge_schemas(&curr, &next, "$") {
            Ok(merged) => {
                self.budget.assert_schema(&merged)?;
                Ok(merged)
            }
            Err(msg) => {
                self.report(
                    "NORN-FLOW-RESULT",
                    format!("every {what} must share one closed shape: {msg}"),
                    at,
                );
                Ok(curr)
            }
        }
    }

    pub(super) fn resumed(&self, spec: ResumePath<'_>) -> Path {
        let mut scope = BTreeMap::new();
        for name in spec.names {
            if let Some(schema) = self.binding_schemas.get(name) {
                scope.insert(
                    name.clone(),
                    Binding::Zen {
                        limits: None,
                        zen: format!("slice.run.slots.bindings.{name}"),
                        schema: schema.clone(),
                    },
                );
            }
        }
        let mut guards = vec![
            Expr::compare(
                CompareOp::Eq,
                Expr::input("slice", vec!["run".to_owned(), "status".to_owned()]),
                Expr::lit(Value::String(spec.state.to_owned())),
            ),
            Expr::compare(
                CompareOp::Eq,
                Expr::input("event", vec!["kind".to_owned()]),
                Expr::lit(Value::String(spec.event.to_owned())),
            ),
        ];
        guards.extend(spec.extra_guards);
        Path {
            from: spec.state.to_owned(),
            event: spec.event.to_owned(),
            guards,
            scope,
            facts: Vec::new(),
            key: run_key_expr(),
            source_map_context: spec.source_map_context,
            source_map_owners: spec.source_map_owners,
        }
    }

    pub(super) fn enqueue_state(
        &mut self,
        state: &str,
        at: Option<&SourceLocation>,
        task: ResumeTask,
    ) {
        if !self.states.contains_key(state) {
            self.states_order.push(state.to_owned());
            self.states.insert(state.to_owned(), at.cloned());
        }
        if self.registered.insert(state.to_owned()) {
            self.queue.push_back(task);
        }
    }

    pub(super) fn emit(&mut self, row: EmitRow<'_>) -> Result<(), LowerBreak> {
        if self.rows.len() >= FLOW_MAX_ROWS {
            self.report(
                "NORN-FLOW-UNBOUNDED",
                format!("the flow lowers to more than {FLOW_MAX_ROWS} decision rows"),
                row.at,
            );
            return Err(LowerBreak::Bound);
        }
        if !self.states.contains_key(row.to) {
            self.states_order.push(row.to.to_owned());
            self.states.insert(row.to.to_owned(), row.at.cloned());
        }
        let mapped_ids = self.link_state_source_map(row.path, row.extra_owners, row.to);
        self.record_transition(&row.path.from, row.to);
        let mut facts = row.path.facts.clone();
        let stored = match row.explicit_slots {
            Some(s) => Some(s),
            None => self.build_slots(row.path)?,
        };
        if let Some(slot_val) = stored {
            facts.push(Expr::Record(vec![
                ("op".to_owned(), Expr::lit(Value::String("set".to_owned()))),
                (
                    "objectType".to_owned(),
                    Expr::lit(Value::String(self.run_type.clone())),
                ),
                ("key".to_owned(), row.path.key.clone()),
                (
                    "property".to_owned(),
                    Expr::lit(Value::String("slots".to_owned())),
                ),
                ("value".to_owned(), slot_val),
            ]));
        }
        facts.push(Expr::Record(vec![
            (
                "op".to_owned(),
                Expr::lit(Value::String("transition".to_owned())),
            ),
            (
                "objectType".to_owned(),
                Expr::lit(Value::String(self.run_type.clone())),
            ),
            ("key".to_owned(), row.path.key.clone()),
            (
                "lifecycle".to_owned(),
                Expr::lit(Value::String("status".to_owned())),
            ),
            (
                "transition".to_owned(),
                Expr::lit(Value::String(format!("to_{}", row.to))),
            ),
        ]));
        let base = format!("{}/{}", row.path.from, row.path.event);
        let n = self
            .row_counts
            .get(&base)
            .copied()
            .unwrap_or(0)
            .saturating_add(1);
        self.row_counts.insert(base.clone(), n);
        let row_id = format!("{base}/{n}");
        for id in &mapped_ids {
            if let Some(links) = self.source_map_links.get_mut(id) {
                links.rows.insert(row_id.clone());
            }
        }
        let guard = row
            .path
            .guards
            .iter()
            .cloned()
            .reduce(|acc, next| Expr::Logical {
                op: LogicalOp::And,
                left: Box::new(acc),
                right: Box::new(next),
            })
            .unwrap_or_else(|| Expr::lit(Value::Bool(true)));
        let description = format!(
            "{} on {}: {} → {}",
            row.path.from, row.path.event, row.what, row.to
        );
        let row_val = Value::String(format!("{row_id}:{description}"));
        self.budget.add_output(&row_val)?;
        self.rows.push(super::lower_flow::Row {
            id: row_id,
            guard,
            facts,
            commands: row.commands,
            timers: row.timers,
            description,
            at: row.at.cloned(),
        });
        Ok(())
    }

    fn link_state_source_map(
        &mut self,
        path: &Path,
        extra_owners: &[String],
        to: &str,
    ) -> BTreeSet<String> {
        let mut mapped_ids = BTreeSet::new();
        for id in path
            .source_map_context
            .iter()
            .chain(path.source_map_owners.iter())
            .chain(extra_owners.iter())
        {
            mapped_ids.insert(id.clone());
        }
        for id in &mapped_ids {
            if let Some(links) = self.source_map_links.get_mut(id) {
                links.states.insert(to.to_owned());
            }
        }
        mapped_ids
    }

    fn record_transition(&mut self, from: &str, to: &str) {
        if !self.transitions.contains_key(to) {
            self.transitions_order.push(to.to_owned());
            self.transitions.insert(to.to_owned(), Vec::new());
        }
        if let Some(sources) = self.transitions.get_mut(to)
            && !sources.iter().any(|s| s == from)
        {
            sources.push(from.to_owned());
        }
    }

    fn build_slots(&mut self, path: &Path) -> Result<Option<Expr>, LowerBreak> {
        let fresh = path.scope.iter().any(|(name, binding)| match binding {
            Binding::Zen { zen, .. } => *zen != format!("slice.run.slots.bindings.{name}"),
            Binding::Inline { .. } => true,
        });
        if !fresh {
            return Ok(None);
        }
        let mut ordered_names: Vec<&str> = Vec::with_capacity(path.scope.len());
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for name in &self.binding_order {
            if let Some((key, _)) = path.scope.get_key_value(name)
                && seen.insert(key.as_str())
            {
                ordered_names.push(key.as_str());
            }
        }
        for name in path.scope.keys() {
            if seen.insert(name.as_str()) {
                ordered_names.push(name.as_str());
            }
        }
        let mut fields = Vec::with_capacity(ordered_names.len());
        for name in ordered_names {
            let Some(binding) = path.scope.get(name) else {
                continue;
            };
            let val = match binding {
                Binding::Zen { zen, .. } => dot_path_expr(zen),
                Binding::Inline { inline, scope, .. } => {
                    match Self::expand_flow_expr(inline, scope) {
                        Ok(r) => r,
                        Err(err) => {
                            self.report(&err.code, err.message, self.def.at.as_ref());
                            Expr::lit(Value::Null)
                        }
                    }
                }
            };
            self.budget.add_output(&Value::String(name.to_owned()))?;
            fields.push((name.to_owned(), val));
        }
        Ok(Some(Expr::Record(vec![(
            "bindings".to_owned(),
            Expr::Record(fields),
        )])))
    }

    pub(super) fn with_source_map(current: &[String], id: Option<&str>) -> Vec<String> {
        let mut out = current.to_vec();
        if let Some(id) = id
            && !out.iter().any(|existing| existing == id)
        {
            out.push(id.to_owned());
        }
        out
    }
}
