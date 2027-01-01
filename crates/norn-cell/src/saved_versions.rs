use crate::compression::decode_payload;
use crate::engine::{SqlEngine, SqlRow};
use crate::error::CellError;
use crate::history::{FactSnapshot, unproven_snapshot};
use crate::read::to_u64;
use crate::system::{DEFINITION_ACTIVE, DEFINITION_VERSION, META, VERSIONS};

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

impl SavedVersion {
    pub(crate) fn from_row(engine: &impl SqlEngine, row: &SqlRow) -> Result<Self, CellError> {
        let (root, commit_seq) = (row.get(0)?, row.get(1)?);
        let encoded = decode_payload(engine, row.get_ref(2)?)?;
        let hash = row.get(3)?;
        let version = to_u64(row.get(4)?, "fact version")?;
        Ok(Self {
            root,
            commit_seq,
            snapshot: serde_json::from_str(&encoded).map_err(|_err| unproven_snapshot())?,
            hash,
            version,
        })
    }
}

pub(crate) fn insert() -> String {
    format!(
        r#"INSERT INTO "{TABLE}" ("world","root_type","object_type","id","version","commit_seq","snapshot","hash") VALUES (?1,?2,?3,?4,?5,?6,?7,?8)"#
    )
}

pub(crate) fn at_version() -> String {
    format!(
        r#"SELECT {STORED} FROM "{TABLE}" WHERE "world"=?1 AND "root_type"=?2 AND "id"=?3 AND "version"=?4"#
    )
}

pub(crate) fn at_version_in_any_root() -> String {
    format!(r#"SELECT {STORED} FROM "{TABLE}" WHERE "world"=?1 AND "id"=?2 AND "version"=?3"#)
}

pub(crate) fn current_commit() -> String {
    format!(
        r#"SELECT fv."commit_seq" FROM "{VERSIONS}" AS v JOIN "{TABLE}" AS fv ON fv."world"=v."world" AND fv."root_type"=v."root_type" AND fv."id"=v."id" AND fv."version"=v."version" WHERE v."world"=?1 AND v."root_type"=?2 AND v."id"=?3"#
    )
}

pub(crate) fn of_commit() -> String {
    format!(
        r#"SELECT {STORED} FROM "{TABLE}" WHERE "world"=?1 AND "commit_seq"=?2 AND "root_type"=?3 AND "id"=?4 ORDER BY "version" LIMIT 4097"#
    )
}

pub(crate) fn of_commit_in_any_root() -> String {
    format!(
        r#"SELECT {STORED} FROM "{TABLE}" WHERE "world"=?1 AND "id"=?2 AND "commit_seq"=?3 ORDER BY "version","root_type" LIMIT 4097"#
    )
}

pub(crate) fn charged_through() -> String {
    format!(
        r#"SELECT {CHARGED} FROM "{TABLE}" WHERE "world"=?1 AND "root_type"=?2 AND "id"=?3 AND "commit_seq"<=?4 ORDER BY "commit_seq" DESC,"version" DESC"#
    )
}

pub(crate) fn charged_through_in_any_root() -> String {
    format!(
        r#"SELECT {CHARGED} FROM "{TABLE}" WHERE "world"=?1 AND "id"=?2 AND "commit_seq"<=?3 ORDER BY "commit_seq" DESC,"version" DESC,"root_type" ASC"#
    )
}

pub(crate) fn marking_state() -> String {
    format!(
        r#"SELECT fv."object_type", fv."commit_seq", (SELECT "value" FROM "{META}" WHERE "key"=?5), COALESCE((SELECT "commit_seq" FROM "_norn_clock" WHERE "id"=1),0) FROM "{TABLE}" AS fv WHERE fv."world"=?1 AND fv."root_type"=?2 AND fv."id"=?3 AND fv."version"=?4"#
    )
}

pub(crate) fn commitments() -> String {
    format!(
        r#"SELECT world, object_type, id, version, hash FROM "{TABLE}"
        WHERE world = ?1 AND root_type = ?2 AND object_type = ?3 AND id = ?4
        AND version = ?5 LIMIT 2"#
    )
}

pub(crate) fn joined([world, root, key, version]: [&str; 4]) -> String {
    format!(
        r#"LEFT JOIN "{TABLE}" AS fv ON fv.world = {world} AND fv.root_type = {root}
            AND fv.id = {key} AND fv.version = {version}"#
    )
}

pub(crate) fn lives_or_lost_a_version(table: &str, world_column: &str) -> String {
    format!(
        r#"SELECT 1 WHERE EXISTS (SELECT 1 FROM {table} WHERE {world_column}=?1) OR EXISTS (SELECT 1 FROM "{VERSIONS}" AS held WHERE held."world"=?1 AND held."root_type"=?2 AND (SELECT count(*) FROM "{TABLE}" AS kept WHERE kept."world"=held."world" AND kept."root_type"=held."root_type" AND kept."id"=held."id" AND kept."version">=1 AND kept."version"<=held."version" AND kept."object_type" IN (SELECT value FROM json_each(?3))) < held."version")"#
    )
}

fn held_worlds() -> String {
    format!(
        r#"WITH RECURSIVE held(world) AS (
            SELECT MIN(world) FROM "{VERSIONS}"
            UNION ALL SELECT (SELECT MIN(world) FROM "{VERSIONS}" WHERE world > held.world)
            FROM held WHERE held.world IS NOT NULL)"#
    )
}

pub(crate) fn any_of_type() -> String {
    let held = held_worlds();
    format!(
        r#"{held}
        SELECT 1 FROM held CROSS JOIN "{TABLE}" AS fv ON fv.world = held.world
            AND fv.root_type = ?1
        WHERE fv.object_type = ?2 LIMIT 1"#
    )
}

pub(crate) fn worlds() -> String {
    let held = held_worlds();
    format!(
        r#"{held}
        SELECT held.world FROM held WHERE EXISTS (SELECT 1 FROM "{TABLE}" AS fv
            WHERE fv.world = held.world AND fv.root_type = ?1)"#
    )
}

pub(crate) fn after() -> String {
    format!(
        r#"SELECT "object_type", "commit_seq", "id", "version" FROM "{TABLE}"
        WHERE "world" = ?1 AND "root_type" = ?2
            AND ("commit_seq", "id", "version") > (?3, ?4, ?5)
        ORDER BY "commit_seq", "id", "version" LIMIT ?6"#
    )
}

pub(crate) fn changed_since(most: usize) -> String {
    format!(
        r#"SELECT DISTINCT "id" FROM "{TABLE}" INDEXED BY "{TABLE}/root_frontier" WHERE "world"=?1 AND "root_type"=?2 AND "commit_seq">?3 LIMIT {most}"#
    )
}

pub(crate) fn any_rewritten_since() -> String {
    format!(
        r#"SELECT 1 FROM "{TABLE}" WHERE "world" IN (?1,?2) AND "root_type"=?3 AND "commit_seq">?4 AND "version">1 LIMIT 1"#
    )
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
