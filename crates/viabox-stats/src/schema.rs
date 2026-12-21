use rusqlite::{Connection, OptionalExtension, params};

use crate::{ConnectionLabels, Error};

pub(super) fn initialize(db: &mut Connection) -> Result<(), Error> {
    db.execute_batch(
        "PRAGMA auto_vacuum = FULL; PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;",
    )?;
    let tx = db.transaction()?;
    let migrate: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='traffic_minutes')",
        [],
        |row| row.get(0),
    )?;

    if migrate {
        prepare_minutes(&tx)?;
    }

    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS labels (
             label_id INTEGER PRIMARY KEY,
             domain TEXT, destination TEXT NOT NULL, rule TEXT, outbound TEXT NOT NULL,
             chain TEXT NOT NULL, groups TEXT NOT NULL, process TEXT, via TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS label_key ON labels(destination,domain);
         CREATE TABLE IF NOT EXISTS connections (
             connection_id INTEGER PRIMARY KEY,
             label_id INTEGER NOT NULL REFERENCES labels,
             epoch TEXT, id TEXT, baseline_up INTEGER, baseline_down INTEGER,
             hour_ms INTEGER, upload INTEGER NOT NULL DEFAULT 0, download INTEGER NOT NULL DEFAULT 0,
             origin INTEGER
         );
         CREATE UNIQUE INDEX IF NOT EXISTS live_connection ON connections(epoch,id) WHERE epoch IS NOT NULL;
         CREATE INDEX IF NOT EXISTS connections_by_time ON connections(hour_ms);
         CREATE INDEX IF NOT EXISTS continuation ON connections(origin) WHERE origin IS NOT NULL;
         CREATE TABLE IF NOT EXISTS traffic_hourly (
             hour_ms INTEGER NOT NULL, via TEXT NOT NULL, upload INTEGER NOT NULL, download INTEGER NOT NULL,
             PRIMARY KEY(hour_ms,via)
         ) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS member_totals (
             parent TEXT NOT NULL, tag TEXT NOT NULL, upload INTEGER NOT NULL, download INTEGER NOT NULL,
             day INTEGER, today_up INTEGER NOT NULL DEFAULT 0, today_down INTEGER NOT NULL DEFAULT 0,
             PRIMARY KEY(parent,tag)
         ) WITHOUT ROWID;
         CREATE VIEW IF NOT EXISTS traffic AS
             SELECT hour_ms AS minute_ms,domain,destination,rule,outbound,chain,groups,upload,download,process
             FROM connections JOIN labels USING(label_id) WHERE hour_ms IS NOT NULL;",
    )?;

    if migrate {
        migrate_minutes(&tx)?;
    }

    tx.commit()?;

    if migrate {
        db.execute_batch("VACUUM;")?;
    }

    Ok(())
}

fn prepare_minutes(db: &Connection) -> Result<(), Error> {
    db.execute_batch(
        "DROP VIEW IF EXISTS traffic;
         DROP TABLE IF EXISTS gaps;
         DROP INDEX IF EXISTS live_connection;
         ALTER TABLE connections RENAME TO old_connections;",
    )?;

    let normalized: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('old_connections') WHERE name='label_id')",
        [],
        |row| row.get(0),
    )?;

    if normalized {
        db.execute_batch(
            "CREATE TEMP TABLE old_labels AS
             SELECT connection_id,domain,destination,rule,outbound,chain,groups,process
             FROM old_connections JOIN labels USING(label_id);
             CREATE TEMP TABLE minutes AS SELECT * FROM traffic_minutes;
             DROP TABLE traffic_minutes;
             DROP TABLE old_connections;
             DROP TABLE labels;",
        )?;
    } else {
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('old_connections') WHERE name='process')",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            db.execute_batch(
                "ALTER TABLE old_connections ADD COLUMN process TEXT;
                 ALTER TABLE traffic_hourly ADD COLUMN process TEXT;",
            )?;
        }

        db.execute_batch(
            "CREATE TEMP TABLE old_labels AS
             SELECT rowid AS connection_id,domain,destination,rule,outbound,chain,groups,process
             FROM old_connections
             UNION ALL
             SELECT -rowid,domain,destination,rule,outbound,chain,groups,process FROM traffic_hourly;
             CREATE TEMP TABLE minutes AS
             SELECT t.minute_ms,c.rowid AS connection_id,t.upload,t.download
             FROM traffic_minutes t JOIN old_connections c USING(epoch,id)
             UNION ALL
             SELECT minute_ms,-rowid,upload,download FROM traffic_hourly;
             DROP TABLE traffic_minutes;
             DROP TABLE old_connections;
             DROP TABLE traffic_hourly;",
        )?;
    }

    Ok(())
}

fn migrate_minutes(db: &Connection) -> Result<(), Error> {
    db.create_scalar_function(
        "local_hour",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8,
        |ctx| crate::local_hour(ctx.get(0)?).ok_or(rusqlite::Error::InvalidQuery),
    )?;
    db.execute_batch(
        "INSERT INTO labels(domain,destination,rule,outbound,chain,groups,process,via)
         SELECT domain,destination,rule,outbound,chain,groups,process,
                coalesce((SELECT hop.value FROM json_each(l.chain) hop
                          WHERE hop.value IN (SELECT value FROM json_each(l.groups))
                          ORDER BY hop.key DESC LIMIT 1),json_extract(groups,'$[0]'),outbound)
         FROM (SELECT DISTINCT domain,destination,rule,outbound,chain,groups,process FROM old_labels) l;
         CREATE TEMP TABLE mapping(connection_id INTEGER PRIMARY KEY,label_id INTEGER NOT NULL);
         INSERT INTO mapping
         SELECT o.connection_id,l.label_id FROM old_labels o JOIN labels l
           ON l.destination=o.destination AND l.outbound=o.outbound AND l.chain=o.chain AND l.groups=o.groups
           AND l.domain IS o.domain AND l.rule IS o.rule AND l.process IS o.process;
         INSERT INTO connections(label_id,hour_ms,upload,download)
         SELECT label_id,local_hour(minute_ms),sum(upload),sum(download)
         FROM minutes JOIN mapping USING(connection_id) GROUP BY connection_id,2;
         INSERT INTO traffic_hourly
         SELECT hour_ms,via,sum(upload),sum(download) FROM connections JOIN labels USING(label_id)
         GROUP BY hour_ms,via;
         DROP TABLE mapping;
         DROP TABLE old_labels;
         DROP TABLE minutes;",
    )?;

    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='member_daily')",
        [],
        |row| row.get::<_, bool>(0),
    )? {
        db.execute_batch(
            "ALTER TABLE member_totals ADD COLUMN day INTEGER;
             ALTER TABLE member_totals ADD COLUMN today_up INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE member_totals ADD COLUMN today_down INTEGER NOT NULL DEFAULT 0;
             UPDATE member_totals AS m SET (day,today_up,today_down) =
               (SELECT day,upload,download FROM member_daily WHERE parent=m.parent AND tag=m.tag
                ORDER BY day DESC LIMIT 1)
             WHERE EXISTS(SELECT 1 FROM member_daily WHERE parent=m.parent AND tag=m.tag);
             DROP TABLE member_daily;",
        )?;
    }

    Ok(())
}

pub(super) fn label_id(db: &Connection, labels: &ConnectionLabels) -> Result<i64, Error> {
    let mut groups = labels.groups.clone();
    groups.sort_unstable();
    groups.dedup();
    let via = labels
        .chain
        .iter()
        .rev()
        .find(|tag| groups.contains(tag))
        .or_else(|| groups.first())
        .unwrap_or(&labels.outbound);
    let chain = serde_json::to_string(&labels.chain)?;
    let groups = serde_json::to_string(&groups)?;
    let values = params![
        labels.domain,
        labels.destination,
        labels.rule,
        labels.outbound,
        chain,
        groups,
        labels.process,
        via
    ];
    let existing = db
        .prepare_cached(
            "SELECT label_id FROM labels WHERE domain IS ?1 AND destination=?2 AND rule IS ?3
             AND outbound=?4 AND chain=?5 AND groups=?6 AND process IS ?7 AND via=?8",
        )?
        .query_row(values, |row| row.get(0))
        .optional()?;

    if let Some(id) = existing {
        return Ok(id);
    }

    db.prepare_cached(
        "INSERT INTO labels(domain,destination,rule,outbound,chain,groups,process,via)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
    )?
    .execute(values)?;
    Ok(db.last_insert_rowid())
}

pub(super) fn set_process(db: &Connection, connection_id: i64, process: &str) -> Result<(), Error> {
    let mut statement = db.prepare_cached(
        "SELECT domain,destination,rule,outbound,chain,groups FROM connections JOIN labels USING(label_id)
         WHERE connection_id=?1 AND process IS NULL",
    )?;
    let mut rows = statement.query([connection_id])?;
    let Some(row) = rows.next()? else {
        return Ok(());
    };

    // Labels are shared. A late process path belongs to this connection alone.
    let labels = ConnectionLabels {
        domain: row.get(0)?,
        destination: row.get(1)?,
        rule: row.get(2)?,
        outbound: row.get(3)?,
        chain: serde_json::from_str(&row.get::<_, String>(4)?)?,
        groups: serde_json::from_str(&row.get::<_, String>(5)?)?,
        process: Some(process.to_owned()),
    };
    let id = label_id(db, &labels)?;
    db.prepare_cached("UPDATE connections SET label_id=?1 WHERE connection_id=?2 OR origin=?2")?
        .execute(params![id, connection_id])?;
    Ok(())
}
