//! Transactional catalog for hosts that supply their own OLTP SQLite.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use redb::{
    Database, ReadTransaction, ReadableDatabase as _, ReadableTable, TableDefinition,
    WriteTransaction,
};
use serde::Deserialize;

use super::Outcome;
use super::{Edge, Segment, engine_error};

pub(in super::super) const FILE_NAME: &str = "catalog.redb";
const META: TableDefinition<'static, &str, &str> = TableDefinition::new("meta");
type SegmentKey<'a> = (&'a str, &'a str, u64);
type SegmentValue<'a> = (&'a str, &'a str);
type EdgeKey<'a> = (&'a str, &'a str, &'a str, &'a str);
type EdgeValue = (bool, u64);
const SEGMENTS: TableDefinition<'static, SegmentKey<'_>, SegmentValue<'_>> =
    TableDefinition::new("segment");
const EDGES: TableDefinition<'static, EdgeKey<'_>, EdgeValue> = TableDefinition::new("edge");
const MIGRATED: &str = ":catalog.version";

fn db<T, E: std::fmt::Display>(outcome: Result<T, E>) -> Outcome<T> {
    outcome.map_err(|error| engine_error(error.to_string()))
}

pub(in super::super) enum CatalogTx<'a> {
    Read(&'a ReadTransaction),
    Write {
        tx: &'a WriteTransaction,
        #[cfg(feature = "fault-injection")]
        refuse_file: &'a Path,
    },
}

impl CatalogTx<'_> {
    fn writer(&self) -> Outcome<&WriteTransaction> {
        match self {
            Self::Read(_) => Err(engine_error("cannot write in a read transaction")),
            Self::Write { tx, .. } => Ok(tx),
        }
    }
}

macro_rules! read_table {
    ($tx:expr, $table:expr, $read:ident $(, $arg:expr)*) => {
        match $tx {
            CatalogTx::Read(tx) => $read(&db(tx.open_table($table))? $(, $arg)*),
            CatalogTx::Write { tx, .. } => $read(&db(tx.open_table($table))? $(, $arg)*),
        }
    };
}

pub(in super::super) struct Catalog {
    db: Database,
    #[cfg(feature = "fault-injection")]
    refuse_file: PathBuf,
}

impl Catalog {
    pub(in super::super) fn open(path: &Path) -> Outcome<Self> {
        let mut catalog = Self {
            db: db(Database::create(path))?,
            #[cfg(feature = "fault-injection")]
            refuse_file: path.with_file_name(".refuse-meta"),
        };
        catalog.write(|tx| {
            let writer = tx.writer()?;
            drop(db(writer.open_table(META))?);
            drop(db(writer.open_table(SEGMENTS))?);
            drop(db(writer.open_table(EDGES))?);
            if get(tx, MIGRATED)?.is_none() {
                migrate(tx, &path.with_file_name("catalog.json"))?;
                set(tx, MIGRATED, "1")?;
            }
            Ok(())
        })?;
        Ok(catalog)
    }

    pub(in super::super) fn write<T>(
        &mut self,
        f: impl FnOnce(&CatalogTx<'_>) -> Outcome<T>,
    ) -> Outcome<T> {
        let tx = db(self.db.begin_write())?;
        let value = f(&CatalogTx::Write {
            tx: &tx,
            #[cfg(feature = "fault-injection")]
            refuse_file: &self.refuse_file,
        })?;
        db(tx.commit())?;
        Ok(value)
    }

    pub(in super::super) fn read<T>(
        &self,
        f: impl FnOnce(&CatalogTx<'_>) -> Outcome<T>,
    ) -> Outcome<T> {
        let tx = db(self.db.begin_read())?;
        f(&CatalogTx::Read(&tx))
    }

    pub(in super::super) fn meta(&self, key: &str) -> Outcome<Option<String>> {
        self.read(|tx| get(tx, key))
    }

    pub(in super::super) fn segments(&self, table: &str, world: &str) -> Outcome<Vec<Segment>> {
        self.read(|tx| segments(tx, table, world))
    }

    pub(in super::super) fn edges(&self, link: &str, world: &str) -> Outcome<Vec<Edge>> {
        self.read(|tx| {
            let mut out = Vec::new();
            let CatalogTx::Read(read) = tx else {
                return Err(engine_error("expected a read transaction"));
            };
            let data = db(read.open_table(EDGES))?;
            for row in db(data.range((link, world, "", "")..))? {
                let (key, value) = db(row)?;
                let (row_link, row_world, source, target) = key.value();
                if (row_link, row_world) != (link, world) {
                    break;
                }
                let (live, commit) = value.value();
                out.push(Edge {
                    source: source.to_owned(),
                    target: target.to_owned(),
                    live,
                    commit,
                });
            }
            Ok(out)
        })
    }
}

pub(in super::super) fn get(tx: &CatalogTx<'_>, key: &str) -> Outcome<Option<String>> {
    fn lookup(
        table: &impl ReadableTable<&'static str, &'static str>,
        key: &str,
    ) -> Outcome<Option<String>> {
        Ok(db(table.get(key))?.map(|entry| entry.value().to_owned()))
    }
    read_table!(tx, META, lookup, key)
}

pub(in super::super) fn set(tx: &CatalogTx<'_>, key: &str, value: &str) -> Outcome<()> {
    #[cfg(feature = "fault-injection")]
    if let CatalogTx::Write { refuse_file, .. } = tx
        && let Ok(blocked) = std::fs::read_to_string(refuse_file)
        && blocked.lines().any(|line| line == key)
    {
        return Err(engine_error("refused"));
    }
    let mut table = db(tx.writer()?.open_table(META))?;
    let _previous = db(table.insert(key, value))?;
    Ok(())
}

pub(in super::super) fn segments(
    tx: &CatalogTx<'_>,
    table: &str,
    world: &str,
) -> Outcome<Vec<Segment>> {
    fn list(
        data: &impl ReadableTable<SegmentKey<'static>, SegmentValue<'static>>,
        table: &str,
        world: &str,
    ) -> Outcome<Vec<Segment>> {
        db(data.range((table, world, 0)..=(table, world, u64::MAX)))?
            .map(|entry| {
                let (key, value) = db(entry)?;
                let (_, _, seq) = key.value();
                let (path, sha256) = value.value();
                Ok(Segment {
                    seq,
                    path: PathBuf::from(path),
                    sha256: sha256.to_owned(),
                })
            })
            .collect()
    }
    read_table!(tx, SEGMENTS, list, table, world)
}

pub(in super::super) fn next_segment(tx: &CatalogTx<'_>, table: &str, world: &str) -> Outcome<u64> {
    fn next(
        data: &impl ReadableTable<SegmentKey<'static>, SegmentValue<'static>>,
        table: &str,
        world: &str,
    ) -> Outcome<u64> {
        let last = db(data.range((table, world, 0)..=(table, world, u64::MAX)))?
            .next_back()
            .transpose()
            .map_err(|error| engine_error(error.to_string()))?;
        Ok(last.map_or(1, |(key, _)| key.value().2.saturating_add(1)))
    }
    read_table!(tx, SEGMENTS, next, table, world)
}

pub(in super::super) fn add_segment(
    tx: &CatalogTx<'_>,
    table: &str,
    world: &str,
    segment: &Segment,
) -> Outcome<()> {
    let mut segments = db(tx.writer()?.open_table(SEGMENTS))?;
    let key = (table, world, segment.seq);
    let path = segment.path.to_string_lossy();
    if db(segments.insert(key, (path.as_ref(), segment.sha256.as_str())))?.is_some() {
        return Err(engine_error("duplicate segment sequence"));
    }
    Ok(())
}

pub(in super::super) fn clear_segments(
    tx: &CatalogTx<'_>,
    table: &str,
    world: &str,
) -> Outcome<()> {
    db(db(tx.writer()?.open_table(SEGMENTS))?
        .retain_in((table, world, 0)..=(table, world, u64::MAX), |_, _| false))
}

pub(in super::super) fn clear_mirror(tx: &CatalogTx<'_>) -> Outcome<()> {
    let writer = tx.writer()?;
    let _segments = db(writer.delete_table(SEGMENTS))?;
    let _edges = db(writer.delete_table(EDGES))?;
    drop(db(writer.open_table(SEGMENTS))?);
    drop(db(writer.open_table(EDGES))?);
    db(db(writer.open_table(META))?.retain(|key, _| {
        !(key.starts_with("frontier:")
            || key.starts_with("pin:")
            || key.starts_with("schema:")
            || key == "model_pin"
            || key == "links")
    }))
}

pub(in super::super) fn put_edge(
    tx: &CatalogTx<'_>,
    link: &str,
    world: &str,
    edge: &Edge,
) -> Outcome<()> {
    let mut table = db(tx.writer()?.open_table(EDGES))?;
    let _previous = db(table.insert(
        (link, world, edge.source.as_str(), edge.target.as_str()),
        (edge.live, edge.commit),
    ))?;
    Ok(())
}

pub(in super::super) fn named(tx: &CatalogTx<'_>, path: &Path) -> Outcome<bool> {
    fn segment_exists(
        data: &impl ReadableTable<SegmentKey<'static>, SegmentValue<'static>>,
        path: &str,
    ) -> Outcome<bool> {
        for entry in db(data.iter())? {
            if db(entry)?.1.value().0 == path {
                return Ok(true);
            }
        }
        Ok(false)
    }
    fn meta_exists(
        data: &impl ReadableTable<&'static str, &'static str>,
        path: &str,
    ) -> Outcome<bool> {
        for entry in db(data.iter())? {
            // norn-guard: allow-perf-antipattern — substring match on a single catalog JSON record
            if db(entry)?.1.value().contains(path) {
                return Ok(true);
            }
        }
        Ok(false)
    }
    let path = path.to_string_lossy();
    if read_table!(tx, SEGMENTS, segment_exists, &path)? {
        return Ok(true);
    }
    read_table!(tx, META, meta_exists, &path)
}

#[derive(Deserialize)]
struct LegacySegment {
    path: PathBuf,
    sha256: String,
}

#[derive(Deserialize)]
struct LegacyEdge {
    live: bool,
    commit: u64,
}

type LegacySegments = BTreeMap<String, BTreeMap<String, BTreeMap<u64, LegacySegment>>>;
type LegacyEdges =
    BTreeMap<String, BTreeMap<String, BTreeMap<String, BTreeMap<String, LegacyEdge>>>>;

#[derive(Deserialize)]
struct LegacyCatalog {
    meta: BTreeMap<String, String>,
    segments: LegacySegments,
    edges: LegacyEdges,
}

fn migrate(tx: &CatalogTx<'_>, path: &Path) -> Outcome<()> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(engine_error(error.to_string())),
    };
    let legacy: LegacyCatalog = db(serde_json::from_reader(std::io::BufReader::new(file)))?;
    for (key, value) in legacy.meta {
        set(tx, &key, &value)?;
    }
    for (table, worlds) in legacy.segments {
        for (world, rows) in worlds {
            for (seq, segment) in rows {
                add_segment(
                    tx,
                    &table,
                    &world,
                    &Segment {
                        seq,
                        path: segment.path,
                        sha256: segment.sha256,
                    },
                )?;
            }
        }
    }
    for (link, worlds) in legacy.edges {
        for (world, sources) in worlds {
            for (source, targets) in sources {
                for (target, edge) in targets {
                    put_edge(
                        tx,
                        &link,
                        &world,
                        &Edge {
                            source: source.clone(),
                            target,
                            live: edge.live,
                            commit: edge.commit,
                        },
                    )?;
                }
            }
        }
    }
    Ok(())
}
