use std::io::Read as _;
use std::path::{Path, PathBuf};

use transparency_sha2::{Digest as _, Sha256};

use super::super::hex;
use super::{Outcome, engine_error, refusal};

fn io<T>(value: std::io::Result<T>) -> Outcome<T> {
    value.map_err(|error| engine_error(error.to_string()))
}

/// One mirror segment: the rows of one sync batch of one table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Segment {
    /// Its order among the table's segments of its world.
    pub seq: u64,
    /// Its object.
    pub path: PathBuf,
    /// Its digest.
    pub sha256: String,
}

/// One mirrored link edge (METRIC-GRAIN-LINK-1): its state after its last change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Edge {
    /// The source object.
    pub source: String,
    /// The target object.
    pub target: String,
    /// Whether the edge is live.
    pub live: bool,
    /// The commit of its last change.
    pub commit: u64,
}

#[cfg(feature = "native")]
mod sqlite_store {
    use std::path::{Path, PathBuf};

    use rusqlite::{Connection, OptionalExtension as _, Transaction, params};

    use super::{Edge, Outcome, Segment, engine_error};

    /// Catalog filename inside each tenant directory.
    pub(in super::super) const FILE_NAME: &str = "catalog.sqlite3";

    /// Transaction handle passed to catalog read and write closures.
    pub(in super::super) type CatalogTx<'a> = Transaction<'a>;

    fn sql<T>(value: rusqlite::Result<T>) -> Outcome<T> {
        value.map_err(|error| engine_error(error.to_string()))
    }

    /// A tenant's catalog.
    pub(in super::super) struct Catalog {
        conn: Connection,
    }

    const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS segment (
  tbl TEXT NOT NULL, world TEXT NOT NULL, seq INTEGER NOT NULL,
  path TEXT NOT NULL, sha256 TEXT NOT NULL, PRIMARY KEY (tbl, world, seq));
CREATE TABLE IF NOT EXISTS edge (
  link TEXT NOT NULL, world TEXT NOT NULL, source TEXT NOT NULL, target TEXT NOT NULL,
  live INTEGER NOT NULL, commit_seq INTEGER NOT NULL, PRIMARY KEY (link, world, source, target));
";

    impl Catalog {
        /// Open (creating) the catalog at `path`: WAL, every commit synced.
        pub(in super::super) fn open(path: &Path) -> Outcome<Self> {
            let conn = sql(Connection::open(path))?;
            sql(conn.execute_batch(
                "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;",
            ))?;
            sql(conn.execute_batch(SCHEMA))?;
            Ok(Self { conn })
        }

        /// One read of `key`.
        pub(in super::super) fn meta(&self, key: &str) -> Outcome<Option<String>> {
            get_conn(&self.conn, key)
        }

        /// Run `f` in one write transaction: everything it writes commits
        /// together, or nothing does.
        pub(in super::super) fn write<T>(
            &mut self,
            f: impl FnOnce(&CatalogTx<'_>) -> Outcome<T>,
        ) -> Outcome<T> {
            let tx = sql(self
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate))?;
            let value = f(&tx)?;
            sql(tx.commit())?;
            Ok(value)
        }

        /// Run `f` in one read transaction: every read it makes sees one
        /// committed state of the catalog (N7).
        pub(in super::super) fn read<T>(
            &mut self,
            f: impl FnOnce(&CatalogTx<'_>) -> Outcome<T>,
        ) -> Outcome<T> {
            let tx = sql(self
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Deferred))?;
            let value = f(&tx)?;
            sql(tx.commit())?;
            Ok(value)
        }

        /// The segments of `table` in `world`, in order.
        pub(in super::super) fn segments(&self, table: &str, world: &str) -> Outcome<Vec<Segment>> {
            segments_conn(&self.conn, table, world)
        }

        /// The edges of `link` in `world`.
        pub(in super::super) fn edges(&self, link: &str, world: &str) -> Outcome<Vec<Edge>> {
            edges_conn(&self.conn, link, world)
        }
    }

    fn segments_conn(conn: &Connection, table: &str, world: &str) -> Outcome<Vec<Segment>> {
        let mut statement = sql(conn.prepare(
            "SELECT seq, path, sha256 FROM segment WHERE tbl = ?1 AND world = ?2 ORDER BY seq",
        ))?;
        let rows = sql(statement.query_map(params![table, world], |row| {
            Ok(Segment {
                seq: row
                    .get::<_, i64>(0)
                    .map(|seq| u64::try_from(seq).unwrap_or(0))?,
                path: PathBuf::from(row.get::<_, String>(1)?),
                sha256: row.get(2)?,
            })
        }))?;
        sql(rows.collect())
    }

    fn edges_conn(conn: &Connection, link: &str, world: &str) -> Outcome<Vec<Edge>> {
        let mut statement = sql(conn.prepare(
            "SELECT source, target, live, commit_seq FROM edge WHERE link = ?1 AND world = ?2 ORDER BY source, target",
        ))?;
        let rows = sql(statement.query_map(params![link, world], |row| {
            Ok(Edge {
                source: row.get(0)?,
                target: row.get(1)?,
                live: row.get::<_, i64>(2)? != 0,
                commit: u64::try_from(row.get::<_, i64>(3)?).unwrap_or(0),
            })
        }))?;
        sql(rows.collect())
    }

    fn get_conn(conn: &Connection, key: &str) -> Outcome<Option<String>> {
        sql(conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional())
    }

    /// The segments of `table` in `world`, in order.
    pub(in super::super) fn segments(
        tx: &CatalogTx<'_>,
        table: &str,
        world: &str,
    ) -> Outcome<Vec<Segment>> {
        segments_conn(tx, table, world)
    }

    /// Remove every segment of `table` in `world` within a write transaction.
    pub(in super::super) fn clear_segments(
        tx: &CatalogTx<'_>,
        table: &str,
        world: &str,
    ) -> Outcome<()> {
        sql(tx.execute(
            "DELETE FROM segment WHERE tbl = ?1 AND world = ?2",
            params![table, world],
        ))
        .map(drop)
    }

    /// Whether any record names the object at `path`: a segment, or a record
    /// (a dataset's or a landing's files) whose value holds its path.
    pub(in super::super) fn named(tx: &CatalogTx<'_>, path: &Path) -> Outcome<bool> {
        let count: i64 = sql(tx.query_row(
            "SELECT (SELECT count(*) FROM segment WHERE path = ?1) \
             + (SELECT count(*) FROM meta WHERE instr(value, ?1) > 0)",
            [path.to_string_lossy()],
            |row| row.get(0),
        ))?;
        Ok(count > 0)
    }

    /// `key`'s value in `tx`.
    pub(in super::super) fn get(tx: &CatalogTx<'_>, key: &str) -> Outcome<Option<String>> {
        get_conn(tx, key)
    }

    /// Set `key` within a write transaction.
    pub(in super::super) fn set(tx: &CatalogTx<'_>, key: &str, value: &str) -> Outcome<()> {
        sql(tx.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![key, value],
        ))
        .map(drop)
    }

    /// Clear every mirror record (segments, edges, frontiers, pins).
    pub(in super::super) fn clear_mirror(tx: &CatalogTx<'_>) -> Outcome<()> {
        sql(tx.execute_batch(
            "DELETE FROM segment; DELETE FROM edge; \
             DELETE FROM meta WHERE key LIKE 'frontier:%' OR key LIKE 'pin:%' OR key LIKE 'schema:%' \
             OR key = 'model_pin' OR key = 'links';",
        ))
    }

    /// Record one segment within a write transaction.
    pub(in super::super) fn add_segment(
        tx: &CatalogTx<'_>,
        table: &str,
        world: &str,
        segment: &Segment,
    ) -> Outcome<()> {
        sql(tx.execute(
            "INSERT INTO segment (tbl, world, seq, path, sha256) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                table,
                world,
                i64::try_from(segment.seq).map_err(|_e| engine_error("a segment number"))?,
                segment.path.to_string_lossy(),
                segment.sha256
            ],
        ))
        .map(drop)
    }

    /// The next segment number of `table` in `world`.
    pub(in super::super) fn next_segment(
        tx: &CatalogTx<'_>,
        table: &str,
        world: &str,
    ) -> Outcome<u64> {
        let last: Option<i64> = sql(tx.query_row(
            "SELECT max(seq) FROM segment WHERE tbl = ?1 AND world = ?2",
            params![table, world],
            |row| row.get(0),
        ))?;
        Ok(last
            .and_then(|seq| u64::try_from(seq).ok())
            .map_or(1, |seq| seq.saturating_add(1)))
    }

    /// Upsert one edge within a write transaction.
    pub(in super::super) fn put_edge(
        tx: &CatalogTx<'_>,
        link: &str,
        world: &str,
        edge: &Edge,
    ) -> Outcome<()> {
        sql(tx.execute(
            "INSERT OR REPLACE INTO edge (link, world, source, target, live, commit_seq) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                link,
                world,
                edge.source,
                edge.target,
                i64::from(edge.live),
                i64::try_from(edge.commit).map_err(|_e| engine_error("an edge commit"))?
            ],
        ))
        .map(drop)
    }
}

#[cfg(any(not(feature = "native"), test))]
mod file_store {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::io::Write as _;
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Serialize};

    use super::{Edge, Outcome, Segment, create_new, engine_error, sync_dir, unique_suffix};

    /// Catalog filename inside each tenant directory when built without `native`.
    pub(in super::super) const FILE_NAME: &str = "catalog.json";

    #[derive(Debug, Clone, Serialize, Deserialize)]
    struct StoredSegment {
        path: PathBuf,
        sha256: String,
    }

    #[derive(Debug, Clone, Serialize, Deserialize)]
    struct StoredEdge {
        live: bool,
        commit: u64,
    }

    type SegmentTable = BTreeMap<String, BTreeMap<String, BTreeMap<u64, StoredSegment>>>;
    type EdgeTable =
        BTreeMap<String, BTreeMap<String, BTreeMap<String, BTreeMap<String, StoredEdge>>>>;

    #[derive(Debug, Clone, Default, Serialize, Deserialize)]
    struct State {
        meta: BTreeMap<String, String>,
        segments: SegmentTable,
        edges: EdgeTable,
    }

    enum TxInner<'a> {
        Read(&'a State),
        Write(RefCell<State>),
    }

    /// Transaction handle over the crash-safe file-backed catalog.
    pub(in super::super) struct CatalogTx<'a> {
        inner: TxInner<'a>,
    }

    impl CatalogTx<'_> {
        fn with_read<T>(&self, f: impl FnOnce(&State) -> Outcome<T>) -> Outcome<T> {
            match &self.inner {
                TxInner::Read(state) => f(state),
                TxInner::Write(cell) => {
                    let guard = cell
                        .try_borrow()
                        .map_err(|_busy| engine_error("catalog transaction busy"))?;
                    f(&guard)
                }
            }
        }

        fn with_write<T>(&self, f: impl FnOnce(&mut State) -> Outcome<T>) -> Outcome<T> {
            match &self.inner {
                TxInner::Read(_) => Err(engine_error("cannot write in a read transaction")),
                TxInner::Write(cell) => {
                    let mut guard = cell
                        .try_borrow_mut()
                        .map_err(|_busy| engine_error("catalog transaction busy"))?;
                    f(&mut guard)
                }
            }
        }
    }

    fn persist(path: &Path, state: &State) -> Outcome<()> {
        let parent = path
            .parent()
            .ok_or_else(|| engine_error("catalog path has no parent directory"))?;
        let text = serde_json::to_string(state).map_err(|error| engine_error(error.to_string()))?;
        let temp = parent.join(format!(".catalog.{}.tmp", unique_suffix()));
        let mut file = create_new(&temp)?;
        let written = file
            .write_all(text.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = written {
            let _removed = std::fs::remove_file(&temp);
            return Err(engine_error(error.to_string()));
        }
        if let Err(error) = std::fs::rename(&temp, path) {
            let _removed = std::fs::remove_file(&temp);
            return Err(engine_error(error.to_string()));
        }
        sync_dir(parent)
    }

    /// A tenant's crash-safe file-backed catalog.
    pub(in super::super) struct Catalog {
        path: PathBuf,
        state: State,
    }

    impl Catalog {
        /// Open (creating) the catalog at `path`: atomic synced JSON commits.
        pub(in super::super) fn open(path: &Path) -> Outcome<Self> {
            let state = match std::fs::read_to_string(path) {
                Ok(text) => {
                    serde_json::from_str(&text).map_err(|error| engine_error(error.to_string()))?
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let empty = State::default();
                    persist(path, &empty)?;
                    empty
                }
                Err(error) => return Err(engine_error(error.to_string())),
            };
            Ok(Self {
                path: path.to_path_buf(),
                state,
            })
        }

        /// One read of `key`.
        #[allow(
            clippy::unnecessary_wraps,
            reason = "matches sqlite_store::Catalog fallible signature"
        )]
        pub(in super::super) fn meta(&self, key: &str) -> Outcome<Option<String>> {
            Ok(self.state.meta.get(key).cloned())
        }

        /// Run `f` in one write transaction: everything it writes commits
        /// atomically on disk, or nothing does.
        pub(in super::super) fn write<T>(
            &mut self,
            f: impl FnOnce(&CatalogTx<'_>) -> Outcome<T>,
        ) -> Outcome<T> {
            let tx = CatalogTx {
                inner: TxInner::Write(RefCell::new(self.state.clone())),
            };
            let value = f(&tx)?;
            let next = match tx.inner {
                TxInner::Write(cell) => cell.into_inner(),
                TxInner::Read(_) => return Err(engine_error("write transaction missing state")),
            };
            persist(&self.path, &next)?;
            self.state = next;
            Ok(value)
        }

        /// Run `f` in one read transaction over one committed catalog snapshot.
        pub(in super::super) fn read<T>(
            &mut self,
            f: impl FnOnce(&CatalogTx<'_>) -> Outcome<T>,
        ) -> Outcome<T> {
            let tx = CatalogTx {
                inner: TxInner::Read(&self.state),
            };
            f(&tx)
        }

        /// The segments of `table` in `world`, in order.
        #[allow(
            clippy::unnecessary_wraps,
            reason = "matches sqlite_store::Catalog fallible signature"
        )]
        pub(in super::super) fn segments(&self, table: &str, world: &str) -> Outcome<Vec<Segment>> {
            Ok(segments_of(&self.state, table, world))
        }

        /// The edges of `link` in `world`.
        #[allow(
            clippy::unnecessary_wraps,
            reason = "matches sqlite_store::Catalog fallible signature"
        )]
        pub(in super::super) fn edges(&self, link: &str, world: &str) -> Outcome<Vec<Edge>> {
            Ok(edges_of(&self.state, link, world))
        }
    }

    fn segments_of(state: &State, table: &str, world: &str) -> Vec<Segment> {
        state
            .segments
            .get(table)
            .and_then(|worlds| worlds.get(world))
            .map_or_default(|seqs| {
                seqs.iter()
                    .map(|(seq, stored)| Segment {
                        seq: *seq,
                        path: stored.path.clone(),
                        sha256: stored.sha256.clone(),
                    })
                    .collect()
            })
    }

    fn edges_of(state: &State, link: &str, world: &str) -> Vec<Edge> {
        let Some(sources) = state.edges.get(link).and_then(|worlds| worlds.get(world)) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (source, targets) in sources {
            for (target, stored) in targets {
                out.push(Edge {
                    source: source.clone(),
                    target: target.clone(),
                    live: stored.live,
                    commit: stored.commit,
                });
            }
        }
        out
    }

    /// The segments of `table` in `world`, in order.
    pub(in super::super) fn segments(
        tx: &CatalogTx<'_>,
        table: &str,
        world: &str,
    ) -> Outcome<Vec<Segment>> {
        tx.with_read(|state| Ok(segments_of(state, table, world)))
    }

    /// Remove every segment of `table` in `world` within a write transaction.
    pub(in super::super) fn clear_segments(
        tx: &CatalogTx<'_>,
        table: &str,
        world: &str,
    ) -> Outcome<()> {
        tx.with_write(|state| {
            if let Some(worlds) = state.segments.get_mut(table) {
                let _removed = worlds.remove(world);
                if worlds.is_empty() {
                    let _removed = state.segments.remove(table);
                }
            }
            Ok(())
        })
    }

    /// Whether any record names the object at `path`: a segment, or a record
    /// (a dataset's or a landing's files) whose value holds its path.
    pub(in super::super) fn named(tx: &CatalogTx<'_>, path: &Path) -> Outcome<bool> {
        let needle = path.to_string_lossy();
        tx.with_read(|state| {
            let in_segments = state.segments.values().any(|worlds| {
                worlds.values().any(|seqs| {
                    seqs.values()
                        .any(|segment| segment.path.to_string_lossy() == needle)
                })
            });
            let in_meta = state
                .meta
                .values()
                .any(|value| value.contains(needle.as_ref()));
            Ok(in_segments || in_meta)
        })
    }

    /// `key`'s value in `tx`.
    pub(in super::super) fn get(tx: &CatalogTx<'_>, key: &str) -> Outcome<Option<String>> {
        tx.with_read(|state| Ok(state.meta.get(key).cloned()))
    }

    /// Set `key` within a write transaction.
    pub(in super::super) fn set(tx: &CatalogTx<'_>, key: &str, value: &str) -> Outcome<()> {
        tx.with_write(|state| {
            let _prev = state.meta.insert(key.to_owned(), value.to_owned());
            Ok(())
        })
    }

    /// Clear every mirror record (segments, edges, frontiers, pins).
    pub(in super::super) fn clear_mirror(tx: &CatalogTx<'_>) -> Outcome<()> {
        tx.with_write(|state| {
            state.segments.clear();
            state.edges.clear();
            state.meta.retain(|key, _| {
                !(key.starts_with("frontier:")
                    || key.starts_with("pin:")
                    || key.starts_with("schema:")
                    || key == "model_pin"
                    || key == "links")
            });
            Ok(())
        })
    }

    /// Record one segment within a write transaction.
    pub(in super::super) fn add_segment(
        tx: &CatalogTx<'_>,
        table: &str,
        world: &str,
        segment: &Segment,
    ) -> Outcome<()> {
        tx.with_write(|state| {
            let seqs = state
                .segments
                .entry(table.to_owned())
                .or_default()
                .entry(world.to_owned())
                .or_default();
            if seqs.contains_key(&segment.seq) {
                return Err(engine_error("duplicate segment sequence"));
            }
            let _inserted = seqs.insert(
                segment.seq,
                StoredSegment {
                    path: segment.path.clone(),
                    sha256: segment.sha256.clone(),
                },
            );
            Ok(())
        })
    }

    /// The next segment number of `table` in `world`.
    pub(in super::super) fn next_segment(
        tx: &CatalogTx<'_>,
        table: &str,
        world: &str,
    ) -> Outcome<u64> {
        tx.with_read(|state| {
            let last = state
                .segments
                .get(table)
                .and_then(|worlds| worlds.get(world))
                .and_then(|seqs| seqs.keys().next_back().copied());
            Ok(last.map_or(1, |seq| seq.saturating_add(1)))
        })
    }

    /// Upsert one edge within a write transaction.
    pub(in super::super) fn put_edge(
        tx: &CatalogTx<'_>,
        link: &str,
        world: &str,
        edge: &Edge,
    ) -> Outcome<()> {
        tx.with_write(|state| {
            let _prev = state
                .edges
                .entry(link.to_owned())
                .or_default()
                .entry(world.to_owned())
                .or_default()
                .entry(edge.source.clone())
                .or_default()
                .insert(
                    edge.target.clone(),
                    StoredEdge {
                        live: edge.live,
                        commit: edge.commit,
                    },
                );
            Ok(())
        })
    }
}

#[cfg(feature = "native")]
pub(super) use sqlite_store::{
    Catalog, CatalogTx, FILE_NAME, add_segment, clear_mirror, clear_segments, get, named,
    next_segment, put_edge, segments, set,
};

#[cfg(not(feature = "native"))]
pub(super) use file_store::{
    Catalog, CatalogTx, FILE_NAME, add_segment, clear_mirror, clear_segments, get, named,
    next_segment, put_edge, segments, set,
};

/// A frontier record as a number (absent: 0).
pub(super) fn frontier(tx: &CatalogTx<'_>, world: &str) -> Outcome<u64> {
    Ok(get(tx, &format!("frontier:{world}"))?
        .and_then(|value| value.parse().ok())
        .unwrap_or(0))
}

/// Remove every object in `objects` no record names: what a reset
/// unnamed, and what a crash or a refused publish left installed. Run only
/// after the commit that unnamed them, and while the tenant is held, so no
/// object being installed is swept; the number removed.
pub(super) fn sweep(tx: &CatalogTx<'_>, objects: &Path) -> Outcome<usize> {
    let Ok(entries) = std::fs::read_dir(objects) else {
        return Ok(0);
    };
    let mut removed = 0_usize;
    for entry in entries {
        let path = io(entry)?.path();
        let object = path
            .extension()
            .is_some_and(|extension| extension == "parquet" || extension == "vortex");
        if object && !named(tx, &path)? {
            io(std::fs::remove_file(&path))?;
            removed = removed.saturating_add(1);
        }
    }
    Ok(removed)
}

/// Generate a unique 64-character lowercase hex suffix backed by OS entropy.
pub(super) fn unique_suffix() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher as _, Hasher as _};
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut hasher = Sha256::new();
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(seq.to_le_bytes());
    for _ in 0..4 {
        hasher.update(RandomState::new().build_hasher().finish().to_le_bytes());
    }
    hex(&hasher.finalize())
}

/// Create a fresh private directory under `parent` with a unique `prefix`-prefixed name.
pub(super) fn create_private_temp_dir(parent: &Path, prefix: &str) -> Outcome<PathBuf> {
    for _ in 0..16 {
        let candidate = parent.join(format!("{prefix}{}", unique_suffix()));
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                private_dir(&candidate)?;
                return Ok(candidate);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(engine_error(error.to_string())),
        }
    }
    Err(engine_error("could not allocate a unique directory"))
}

/// A private staging directory removed automatically when dropped.
pub(super) struct ScopedDir(PathBuf);

impl ScopedDir {
    /// Allocate a fresh scoped staging directory inside `parent`.
    pub(super) fn new_in(parent: &Path, prefix: &str) -> Outcome<Self> {
        create_private_temp_dir(parent, prefix).map(Self)
    }

    /// The directory path.
    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScopedDir {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

/// MANIFEST-02: create `dir` if missing and make it this process's alone.
pub(super) fn private_dir(dir: &Path) -> Outcome<()> {
    io(std::fs::create_dir_all(dir))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        io(std::fs::set_permissions(
            dir,
            std::fs::Permissions::from_mode(0o700),
        ))?;
    }
    Ok(())
}

/// MANIFEST-02: create `path`, which must not exist, for this process alone.
pub(super) fn create_new(path: &Path) -> Outcome<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    io(options.open(path))
}

/// MANIFEST-02: make a written file read-only before it is hashed.
pub(super) fn seal(path: &Path) -> Outcome<()> {
    let failed = |error: std::io::Error| refusal("bulk.unreadable", error.to_string());
    let mut permissions = std::fs::metadata(path).map_err(failed)?.permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(path, permissions).map_err(failed)
}

/// The SHA-256 and length of a file.
pub(super) fn sha256_file(path: &Path) -> std::io::Result<(String, u64)> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 20];
    let mut bytes = 0_u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(buffer.get(..read).unwrap_or_default());
        bytes = bytes.saturating_add(u64::try_from(read).unwrap_or(u64::MAX));
    }
    Ok((hex(&hasher.finalize()), bytes))
}

/// A kept object must hash to its digest before it is read.
pub(super) fn verify_object(path: &Path, sha256: &str) -> Outcome<()> {
    let (digest, _bytes) =
        sha256_file(path).map_err(|error| refusal("bulk.unreadable", error.to_string()))?;
    if digest == sha256 {
        Ok(())
    } else {
        Err(refusal(
            "bulk.digest_mismatch",
            "a kept dataset file is not the one its manifest records",
        ))
    }
}

/// Make the directory entry of everything renamed or linked into `dir` durable.
pub(super) fn sync_dir(dir: &Path) -> Outcome<()> {
    io(std::fs::File::open(dir).and_then(|dir| dir.sync_all()))
}

/// Install a finished, synced file as the object of its digest in
/// `objects`: sealed, hashed, then linked without clobbering (an object
/// already there must be the same bytes), and the directory synced. The
/// staged name is removed. Nothing names the object until a catalog commit.
pub(super) fn install(staged: &Path, objects: &Path) -> Outcome<(PathBuf, String, u64)> {
    seal(staged)?;
    let (sha256, bytes) = io(sha256_file(staged))?;
    let target = objects.join(format!("{sha256}.parquet"));
    match std::fs::hard_link(staged, &target) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            verify_object(&target, &sha256)?;
        }
        Err(error) => return Err(engine_error(error.to_string())),
    }
    io(std::fs::remove_file(staged))?;
    sync_dir(objects)?;
    Ok((target, sha256, bytes))
}

/// A path the scan may read: a regular file (never a link) inside `dir`.
pub(super) fn confined(path: &Path, dir: &Path) -> Outcome<PathBuf> {
    let escape = || refusal("analytics.invalid", "a file outside the tenant's objects");
    let metadata = std::fs::symlink_metadata(path).map_err(|_missing| {
        refusal(
            super::DATASET_COLD,
            "the dataset's files are not kept by this engine",
        )
    })?;
    if !metadata.file_type().is_file() {
        return Err(escape());
    }
    let (file, root) = (
        io(std::fs::canonicalize(path))?,
        io(std::fs::canonicalize(dir))?,
    );
    if file.starts_with(&root) {
        Ok(file)
    } else {
        Err(escape())
    }
}

#[cfg(test)]
mod tests {
    use super::{Edge, Segment, engine_error, file_store as fs};

    fn edge(s: &str, t: &str, live: bool, commit: u64) -> Edge {
        Edge {
            source: s.into(),
            target: t.into(),
            live,
            commit,
        }
    }

    #[test]
    fn file_catalog_commits_rolls_back_and_persists_across_reopen() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(fs::FILE_NAME);
        let kept = dir.path().join("kept.parquet");
        let seg = Segment {
            seq: 1,
            path: dir.path().join("a.parquet"),
            sha256: "aa".repeat(32),
        };
        let mut cat = fs::Catalog::open(&path).expect("open");
        cat.write(|tx| {
            assert_eq!(fs::next_segment(tx, "t", "w")?, 1);
            fs::set(tx, "model_pin", "m1")?;
            fs::set(tx, "frontier:w", "5")?;
            fs::set(tx, "files:ds", &format!("{{\"data\":{kept:?}}}"))?;
            fs::add_segment(tx, "t", "w", &seg)?;
            fs::put_edge(tx, "l", "w", &edge("b", "2", true, 5))?;
            fs::put_edge(tx, "l", "w", &edge("a", "1", false, 4))
        })
        .expect("commit");
        let abort = |tx: &fs::CatalogTx<'_>| {
            fs::set(tx, "model_pin", "bad")?;
            Err::<(), _>(engine_error("x"))
        };
        assert!(cat.write(abort).is_err());
        assert!(cat.write(|tx| fs::add_segment(tx, "t", "w", &seg)).is_err());
        let mut cat = fs::Catalog::open(&path).expect("reopen");
        let srcs: Vec<_> = cat
            .edges("l", "w")
            .expect("e")
            .into_iter()
            .map(|e| e.source)
            .collect();
        assert_eq!(cat.meta("model_pin").expect("m").as_deref(), Some("m1"));
        assert_eq!(
            (cat.segments("t", "w").expect("s"), srcs),
            (vec![seg.clone()], vec!["a".into(), "b".into()])
        );
        cat.read(|tx| {
            assert_eq!(fs::get(tx, "frontier:w")?.as_deref(), Some("5"));
            assert_eq!(
                (fs::segments(tx, "t", "w")?, fs::next_segment(tx, "t", "w")?),
                (vec![seg.clone()], 2)
            );
            assert!(fs::named(tx, &seg.path)? && fs::named(tx, &kept)?);
            assert!(!fs::named(tx, &dir.path().join("x.parquet"))?);
            Ok(())
        })
        .expect("read");
        cat.write(|tx| fs::clear_segments(tx, "t", "w"))
            .expect("clear");
        cat.write(fs::clear_mirror).expect("mirror");
        assert!(cat.segments("t", "w").expect("s").is_empty());
        assert!(
            cat.meta("model_pin").expect("m").is_none()
                && cat.meta("files:ds").expect("f").is_some()
        );
    }
}
