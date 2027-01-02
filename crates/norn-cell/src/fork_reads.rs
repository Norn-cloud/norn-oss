use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[cfg(feature = "native")]
use crate::engine::SqlValueRef;
use crate::engine::{SqlEngine, SqlValue};
use crate::error::CellError;
use crate::read::HostReader;
use crate::type_heads::Touches;

const EDGES: &str = "fork:edges";

#[doc = "`pub const EVERY_SOURCE: &str`"]
pub const EVERY_SOURCE: &str = "*";
#[doc = "`pub const UNCOVERED: &str`"]
pub const UNCOVERED: &str = "fork.uncovered";

#[derive(Debug, Default)]
#[doc = "`pub struct TypeNames(BTreeMap<String, BTreeSet<String>>)`"]
pub struct TypeNames(BTreeMap<String, BTreeSet<String>>);

impl TypeNames {
    #[must_use]
    #[doc = "`pub fn without(mut self, roots: &BTreeSet<&str>) -> Self`"]
    pub fn without(mut self, roots: &BTreeSet<&str>) -> Self {
        for found in self.0.values_mut() {
            found.retain(|root| !roots.contains(root.as_str()));
        }
        self
    }
}

#[derive(Debug)]
struct Watch {
    names: Arc<TypeNames>,
    planned: Option<BTreeSet<String>>,
    read: BTreeSet<String>,
    uncovered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc = "`pub struct Watched`"]
pub struct Watched {
    #[doc = "`pub read: BTreeSet<String>`"]
    pub read: BTreeSet<String>,
    #[doc = "`pub uncovered: bool`"]
    pub uncovered: bool,
}

thread_local! {
    static WATCH: RefCell<Option<Watch>> = const { RefCell::new(None) };
}

#[doc = "`pub fn active() -> bool`"]
pub fn active() -> bool {
    WATCH.with_borrow(Option::is_some)
}

struct Previous(Option<Watch>);

impl Drop for Previous {
    fn drop(&mut self) {
        WATCH.set(self.0.take());
    }
}

#[doc = "`pub fn watching<T>(names: Arc<TypeNames>, planned: Option<BTreeSet<String>>, work: impl FnOnce() -> T) -> (T, Watched)`"]
pub fn watching<T>(
    names: Arc<TypeNames>,
    planned: Option<BTreeSet<String>>,
    work: impl FnOnce() -> T,
) -> (T, Watched) {
    let _previous = Previous(WATCH.replace(Some(Watch {
        names,
        planned,
        read: BTreeSet::new(),
        uncovered: false,
    })));
    let done = work();
    let seen = WATCH.with_borrow(|watch| {
        watch.as_ref().map_or_else(
            || Watched {
                read: BTreeSet::new(),
                uncovered: true,
            },
            |watch| Watched {
                read: watch.read.clone(),
                uncovered: watch.uncovered,
            },
        )
    });
    (done, seen)
}

impl Watch {
    fn saw(&mut self, name: &str) {
        let Some(roots) = self.names.0.get(name) else {
            return;
        };
        for root in roots {
            if self
                .planned
                .as_ref()
                .is_some_and(|planned| !planned.contains(root))
            {
                self.uncovered = true;
                eprintln!("DIAG uncovered name={name} root={root} planned={:?}", self.planned);
            }
            if !self.read.contains(root) {
                self.read.insert(root.clone());
            }
        }
    }

    fn saw_statement(&mut self, sql: &str) {
        for quote in ['"', '\''] {
            for quoted in sql.split(quote).skip(1).step_by(2) {
                self.saw(quoted);
            }
        }
    }

    fn saw_text(&mut self, text: &str) {
        self.saw(text);
        if text.starts_with('[')
            && let Ok(listed) = serde_json::from_str::<Vec<String>>(text)
        {
            for name in listed {
                self.saw(&name);
            }
        }
    }
}

fn note_texts<'t>(sql: &str, texts: impl Iterator<Item = &'t str>) -> Result<(), CellError> {
    WATCH.with_borrow_mut(|watch| {
        let Some(watch) = watch.as_mut() else {
            return Ok(());
        };
        let before = watch.uncovered;
        watch.saw_statement(sql);
        texts.for_each(|text| watch.saw_text(text));
        if watch.uncovered && !before { eprintln!("DIAG sql={sql} at {}", std::backtrace::Backtrace::force_capture()); }
        covered(watch)
    })
}

#[doc = "`pub fn note(sql: &str, params: &[SqlValue]) -> Result<(), CellError>`\n\n# Errors\n\n`Result<(), CellError>`"]
pub fn note(sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
    note_texts(
        sql,
        params.iter().filter_map(|param| match param {
            SqlValue::Text(text) => Some(text.as_str()),
            SqlValue::Null | SqlValue::Integer(_) | SqlValue::Real(_) | SqlValue::Blob(_) => None,
        }),
    )
}

#[cfg(feature = "native")]
pub(crate) fn note_ref(sql: &str, params: &[SqlValueRef<'_>]) -> Result<(), CellError> {
    note_texts(
        sql,
        params.iter().filter_map(|param| match param {
            SqlValueRef::Text(text) => Some(*text),
            SqlValueRef::Null
            | SqlValueRef::Integer(_)
            | SqlValueRef::Real(_)
            | SqlValueRef::Blob(_) => None,
        }),
    )
}

fn covered(watch: &Watch) -> Result<(), CellError> {
    if watch.uncovered {
        Err(CellError::ComputeRefused(UNCOVERED))
    } else {
        Ok(())
    }
}

pub(crate) fn keep_edges<E: SqlEngine>(engine: &E, touches: &Touches) -> Result<(), CellError> {
    let sources = WATCH.with_borrow(|watch| {
        watch.as_ref().map_or_else(
            || Ok(BTreeSet::from([EVERY_SOURCE.to_owned()])),
            |watch| covered(watch).map(|()| watch.read.clone()),
        )
    })?;
    let edges = touches.keys().flat_map(|target| {
        sources
            .iter()
            .map(move |source| (target.clone(), source.clone()))
    });
    crate::promotion::add_to_set(engine, EDGES, edges)
}

impl<E: SqlEngine> HostReader<'_, E> {
    #[doc = "`pub fn type_names(&self) -> Result<TypeNames, CellError>`\n\n# Errors\n\n`Result<TypeNames, CellError>`"]
    pub fn type_names(&self) -> Result<TypeNames, CellError> {
        let model = self.model();
        let mut names = TypeNames::default();
        let mut add = |name: &str, root: &str| {
            names
                .0
                .entry(name.to_owned())
                .or_default()
                .insert(root.to_owned());
        };
        for kind in model.object_types() {
            let kind = kind.name.as_str();
            let root = self.root_type(kind)?;
            add(kind, root);
            for table in model.tables(kind)? {
                add(&table.table, root);
            }
            for link in &model.schema().link_tables {
                if [&link.source, &link.target]
                    .into_iter()
                    .any(|end| model.is_a(kind, end.as_str()))
                {
                    add(&link.table, root);
                }
            }
            for shared in model.interfaces() {
                let shared = shared.name.as_str();
                if model.is_a(kind, shared) {
                    add(shared, root);
                }
            }
        }
        Ok(names)
    }

    #[must_use]
    #[doc = "`pub fn fork_base(&self) -> Option<u64>`"]
    pub fn fork_base(&self) -> Option<u64> {
        self.liveness.fork.map(|pin| pin.base.commits)
    }

    #[must_use]
    #[doc = "`pub fn storage_root_of(&self, object_type: &str) -> Option<&str>`"]
    pub fn storage_root_of(&self, object_type: &str) -> Option<&str> {
        self.root_type(object_type).ok()
    }

    #[must_use]
    #[doc = "`pub fn linked_types(&self, object_type: &str) -> BTreeSet<String>`"]
    pub fn linked_types(&self, object_type: &str) -> BTreeSet<String> {
        let model = self.model();
        let under = |end: &str| -> BTreeSet<String> {
            model
                .object_types()
                .map(|kind| kind.name.as_str())
                .filter(|kind| model.is_a(kind, end))
                .map(str::to_owned)
                .collect()
        };
        let mut linked: BTreeSet<String> = BTreeSet::from([object_type.to_owned()]);
        for link in &model.schema().link_tables {
            let (source, target) = (link.source.as_str(), link.target.as_str());
            if under(object_type)
                .iter()
                .any(|kind| model.is_a(kind, source) || model.is_a(kind, target))
            {
                linked.extend(under(source));
                linked.extend(under(target));
            }
        }
        linked
    }

    #[doc = "`pub fn fork_edges(&self) -> Result<BTreeSet<(String, String)>, CellError>`\n\n# Errors\n\n`Result<BTreeSet<(String, String)>, CellError>`"]
    pub fn fork_edges(&self) -> Result<BTreeSet<(String, String)>, CellError> {
        self.check_live()?;
        crate::promotion::kept_set(self.conn, EDGES)
    }
}
