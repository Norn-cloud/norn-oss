use crate::compression::{PackDictionary, decode_payload, encode_payload_with_conn};
use crate::engine::{SqlEngine, SqlRow, SqlValue, params, params_ref};
use crate::error::CellError;
use crate::history::{FactSnapshot, unproven_snapshot};
use crate::marking_evidence::EvidenceKey;
use crate::read::{to_i64, to_u64};
use crate::system::{DEFINITION_ACTIVE, DEFINITION_VERSION, MARKING_ADOPTION_META, META, VERSIONS};

#[cfg(not(test))]
const TABLE: &str = "_norn_fact_values";
#[cfg(test)]
pub(crate) const TABLE: &str = "_norn_fact_values";

const STORED: &str = r#""root_type","commit_seq","snapshot","hash","version""#;
const CHARGED: &str =
    r#""root_type","version","commit_seq",octet_length("snapshot")+octet_length("hash")+128"#;

pub(crate) struct SavedVersion {
    pub(crate) root: String,
    pub(crate) commit_seq: i64,
    pub(crate) snapshot: FactSnapshot,
    pub(crate) hash: String,
    pub(crate) version: u64,
}

pub(crate) struct Charged {
    pub(crate) root: String,
    pub(crate) version: u64,
    pub(crate) commit_seq: u64,
    pub(crate) bytes: u64,
}

pub(crate) struct MarkingState {
    pub(crate) object_type: String,
    pub(crate) commit_seq: i64,
    pub(crate) adopted_through: Option<String>,
    pub(crate) current_seq: i64,
}

pub(crate) type SavedRow = (i64, String, i64);

pub(crate) fn save(
    engine: &impl SqlEngine,
    dictionary: &PackDictionary,
    commit_seq: i64,
    snapshot: &FactSnapshot,
) -> Result<String, CellError> {
    let (encoded, hash) = crate::codec::canonical_json_and_hash(snapshot)?;
    let stored = encode_payload_with_conn(engine, &encoded, Some(dictionary))?;
    let version = to_i64(snapshot.version, "snapshot version")?;
    engine.execute_ref(
        &format!(
            r#"INSERT INTO "{TABLE}" ("world","root_type","object_type","id","version","commit_seq","snapshot","hash") VALUES (?1,?2,?3,?4,?5,?6,?7,?8)"#
        ),
        params_ref![
            snapshot.world,
            snapshot.root_type,
            snapshot.object_type,
            snapshot.key,
            version,
            commit_seq,
            stored,
            hash
        ],
    )?;
    Ok(hash)
}

fn stored(engine: &impl SqlEngine, row: &SqlRow) -> Result<SavedVersion, CellError> {
    let (root, commit_seq) = (row.get(0)?, row.get(1)?);
    let encoded = decode_payload(engine, row.get_ref(2)?)?;
    let hash = row.get(3)?;
    let version = to_u64(row.get(4)?, "fact version")?;
    Ok(SavedVersion {
        root,
        commit_seq,
        snapshot: serde_json::from_str(&encoded).map_err(|_err| unproven_snapshot())?,
        hash,
        version,
    })
}

pub(crate) fn find(
    engine: &impl SqlEngine,
    (world, root, key): (&str, &str, &str),
    version: u64,
) -> Result<Option<SavedVersion>, CellError> {
    engine.query_optional(
        &format!(
            r#"SELECT {STORED} FROM "{TABLE}" WHERE "world"=?1 AND "root_type"=?2 AND "id"=?3 AND "version"=?4"#
        ),
        params![world, root, key, to_i64(version, "fact version")?],
        |row| stored(engine, row),
    )
}

pub(crate) fn find_in_any_root<'a, E: SqlEngine>(
    engine: &'a E,
    world: &str,
    key: &str,
    version: u64,
) -> Result<impl Iterator<Item = Result<SavedVersion, CellError>> + use<'a, E>, CellError> {
    let rows = engine.query(
        &format!(r#"SELECT {STORED} FROM "{TABLE}" WHERE "world"=?1 AND "id"=?2 AND "version"=?3"#),
        params![world, key, to_i64(version, "fact version")?],
    )?;
    Ok(rows.into_iter().map(|row| stored(engine, &SqlRow(row))))
}

pub(crate) fn of_commit<'a, E: SqlEngine>(
    engine: &'a E,
    (world, root, key): (&str, Option<&str>, &str),
    commit_seq: u64,
) -> Result<impl ExactSizeIterator<Item = Result<SavedVersion, CellError>> + use<'a, E>, CellError>
{
    let commit_seq = to_i64(commit_seq, "commit seq")?;
    let rows = match root {
        Some(root) => engine.query(
            &format!(
                r#"SELECT {STORED} FROM "{TABLE}" WHERE "world"=?1 AND "commit_seq"=?2 AND "root_type"=?3 AND "id"=?4 ORDER BY "version" LIMIT 4097"#
            ),
            params![world, commit_seq, root, key],
        ),
        None => engine.query(
            &format!(
                r#"SELECT {STORED} FROM "{TABLE}" WHERE "world"=?1 AND "id"=?2 AND "commit_seq"=?3 ORDER BY "version","root_type" LIMIT 4097"#
            ),
            params![world, key, commit_seq],
        ),
    }?;
    Ok(rows.into_iter().map(|row| stored(engine, &SqlRow(row))))
}

pub(crate) fn charged_through<E: SqlEngine>(
    engine: &E,
    (world, root, key): (&str, Option<&str>, &str),
    frontier: i64,
) -> Result<impl Iterator<Item = Result<Charged, CellError>> + use<E>, CellError> {
    let rows = match root {
        Some(root) => engine.query(
            &format!(
                r#"SELECT {CHARGED} FROM "{TABLE}" WHERE "world"=?1 AND "root_type"=?2 AND "id"=?3 AND "commit_seq"<=?4 ORDER BY "commit_seq" DESC,"version" DESC"#
            ),
            params![world, root, key, frontier],
        ),
        None => engine.query(
            &format!(
                r#"SELECT {CHARGED} FROM "{TABLE}" WHERE "world"=?1 AND "id"=?2 AND "commit_seq"<=?3 ORDER BY "commit_seq" DESC,"version" DESC,"root_type" ASC"#
            ),
            params![world, key, frontier],
        ),
    }?;
    Ok(rows.into_iter().map(SqlRow).map(|row| {
        Ok(Charged {
            root: row.get(0)?,
            version: to_u64(row.get(1)?, "fact version")?,
            commit_seq: to_u64(row.get(2)?, "fact commit")?,
            bytes: to_u64(row.get(3)?, "snapshot bytes")?,
        })
    }))
}

pub(crate) fn marking_state(
    engine: &impl SqlEngine,
    (world, root, key): (&str, &str, &str),
    version: i64,
) -> Result<Option<MarkingState>, CellError> {
    engine.query_optional_ref(
        &format!(
            r#"SELECT fv."object_type", fv."commit_seq", (SELECT "value" FROM "{META}" WHERE "key"=?5), COALESCE((SELECT "commit_seq" FROM "_norn_clock" WHERE "id"=1),0) FROM "{TABLE}" AS fv WHERE fv."world"=?1 AND fv."root_type"=?2 AND fv."id"=?3 AND fv."version"=?4"#
        ),
        params_ref![world, root, key, version, MARKING_ADOPTION_META],
        |row| {
            Ok(MarkingState {
                object_type: row.get(0)?,
                commit_seq: row.get(1)?,
                adopted_through: row.get(2)?,
                current_seq: row.get(3)?,
            })
        },
    )
}

pub(crate) fn commitments(
    engine: &impl SqlEngine,
    root: &str,
    key: EvidenceKey<'_>,
) -> Result<Vec<Vec<SqlValue>>, CellError> {
    engine.query(
        &format!(
            r#"SELECT world, object_type, id, version, hash FROM "{TABLE}"
            WHERE world = ?1 AND root_type = ?2 AND object_type = ?3 AND id = ?4
            AND version = ?5 LIMIT 2"#
        ),
        params![key.world, root, key.object_type, key.id, key.version],
    )
}

pub(crate) fn joined([world, root, key, version]: [&str; 4]) -> String {
    format!(
        r#"LEFT JOIN "{TABLE}" AS fv ON fv.world = {world} AND fv.root_type = {root}
            AND fv.id = {key} AND fv.version = {version}"#
    )
}

pub(crate) fn lives_or_lost_a_version(
    engine: &impl SqlEngine,
    (table, world_column): (&str, &str),
    (world, root): (&str, &str),
    other_types: &str,
) -> Result<bool, CellError> {
    Ok(engine
        .query_optional(
            &format!(
                r#"SELECT 1 WHERE EXISTS (SELECT 1 FROM {table} WHERE {world_column}=?1) OR EXISTS (SELECT 1 FROM "{VERSIONS}" AS held WHERE held."world"=?1 AND held."root_type"=?2 AND (SELECT count(*) FROM "{TABLE}" AS kept WHERE kept."world"=held."world" AND kept."root_type"=held."root_type" AND kept."id"=held."id" AND kept."version">=1 AND kept."version"<=held."version" AND kept."object_type" IN (SELECT value FROM json_each(?3))) < held."version")"#
            ),
            params![world, root, other_types],
            |row| row.get::<i64>(0),
        )?
        .is_some())
}

fn held_worlds() -> String {
    format!(
        r#"WITH RECURSIVE held(world) AS (
            SELECT MIN(world) FROM "{VERSIONS}"
            UNION ALL SELECT (SELECT MIN(world) FROM "{VERSIONS}" WHERE world > held.world)
            FROM held WHERE held.world IS NOT NULL)"#
    )
}

pub(crate) fn any_of_type(
    engine: &impl SqlEngine,
    root: &str,
    object_type: &str,
) -> Result<bool, CellError> {
    let held = held_worlds();
    Ok(engine
        .query_optional(
            &format!(
                r#"{held}
                SELECT 1 FROM held CROSS JOIN "{TABLE}" AS fv ON fv.world = held.world
                    AND fv.root_type = ?1
                WHERE fv.object_type = ?2 LIMIT 1"#
            ),
            params![root, object_type],
            |row| row.get::<i64>(0),
        )?
        .is_some())
}

pub(crate) fn worlds(engine: &impl SqlEngine, root: &str) -> Result<Vec<String>, CellError> {
    let held = held_worlds();
    let rows = engine.query(
        &format!(
            r#"{held}
            SELECT held.world FROM held WHERE EXISTS (SELECT 1 FROM "{TABLE}" AS fv
                WHERE fv.world = held.world AND fv.root_type = ?1)"#
        ),
        params![root],
    )?;
    rows.into_iter().map(|row| SqlRow(row).get(0)).collect()
}

pub(crate) fn after<E: SqlEngine>(
    engine: &E,
    (world, root): (&str, &str),
    (commit_seq, key, version): &SavedRow,
    most: usize,
) -> Result<impl Iterator<Item = Result<(String, SavedRow), CellError>> + use<E>, CellError> {
    let rows = engine.query(
        &format!(
            r#"SELECT "object_type", "commit_seq", "id", "version" FROM "{TABLE}"
            WHERE "world" = ?1 AND "root_type" = ?2
                AND ("commit_seq", "id", "version") > (?3, ?4, ?5)
            ORDER BY "commit_seq", "id", "version" LIMIT ?6"#
        ),
        params![
            world,
            root,
            *commit_seq,
            key,
            *version,
            i64::try_from(most).unwrap_or(i64::MAX)
        ],
    )?;
    Ok(rows
        .into_iter()
        .map(SqlRow)
        .map(|row| Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))))
}

pub(crate) fn changed_since(
    engine: &impl SqlEngine,
    (world, root): (&str, &str),
    since: i64,
    most: usize,
) -> Result<Vec<Vec<SqlValue>>, CellError> {
    engine.query(
        &format!(
            r#"SELECT DISTINCT "id" FROM "{TABLE}" INDEXED BY "{TABLE}/root_frontier" WHERE "world"=?1 AND "root_type"=?2 AND "commit_seq">?3 LIMIT {most}"#
        ),
        params![world, root, since],
    )
}

pub(crate) fn any_rewritten_since(
    engine: &impl SqlEngine,
    worlds: [&str; 2],
    root: &str,
    since: i64,
) -> Result<bool, CellError> {
    let [first, second] = worlds;
    Ok(engine
        .query_optional(
            &format!(
                r#"SELECT 1 FROM "{TABLE}" WHERE "world" IN (?1,?2) AND "root_type"=?3 AND "commit_seq">?4 AND "version">1 LIMIT 1"#
            ),
            params![first, second, root, since],
            |row| row.get::<i64>(0),
        )?
        .is_some())
}

pub(crate) fn older_records() -> String {
    format!(
        r#"SELECT v.id, v.version, (
            SELECT f.commit_seq FROM "{TABLE}" AS f INDEXED BY "{TABLE}/key_frontier"
            WHERE f.world = v.world AND f.id = v.id AND f.root_type = v.root_type
                AND f.version = v.version ORDER BY f.commit_seq DESC LIMIT 1), (
            SELECT d.commit_seq FROM "{DEFINITION_ACTIVE}" AS a
            JOIN "{DEFINITION_VERSION}" AS d ON d.version = a.version WHERE a.id = 1)
        FROM "{VERSIONS}" AS v
        WHERE v.world = ?1 AND v.root_type = ?2 AND v.id > ?3 ORDER BY v.id LIMIT ?4"#
    )
}

pub(crate) fn older_hashes() -> String {
    format!(
        r#"SELECT f.id, f.hash FROM json_each(?3) AS q
        CROSS JOIN "{TABLE}" AS f ON f.world = ?1 AND f.root_type = ?2
            AND f.id = json_extract(q.value, '$[0]')
            AND f.version = json_extract(q.value, '$[1]')"#
    )
}
