use std::{path::Path, time::Duration};

use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};

mod report;
pub use report::{Detail, DetailPage, Rank, RankBy, TrafficReport};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("invalid traffic observation")]
    InvalidObservation,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counters {
    pub upload: u64,
    pub download: u64,
}

impl Counters {
    fn checked_add(self, other: Self) -> Result<Self, Error> {
        Ok(Self {
            upload: self
                .upload
                .checked_add(other.upload)
                .ok_or(Error::InvalidObservation)?,
            download: self
                .download
                .checked_add(other.download)
                .ok_or(Error::InvalidObservation)?,
        })
    }

    fn sql(self) -> Result<(i64, i64), Error> {
        Ok((
            self.upload
                .try_into()
                .map_err(|_| Error::InvalidObservation)?,
            self.download
                .try_into()
                .map_err(|_| Error::InvalidObservation)?,
        ))
    }

    fn read(row: &rusqlite::Row<'_>, upload: usize, download: usize) -> rusqlite::Result<Self> {
        let read = |column| -> rusqlite::Result<u64> {
            let value: i64 = row.get(column)?;
            value
                .try_into()
                .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, value))
        };
        Ok(Self {
            upload: read(upload)?,
            download: read(download)?,
        })
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ConnectionLabels {
    pub domain: Option<String>,
    pub process: Option<String>,
    pub destination: String,
    pub rule: Option<String>,
    pub outbound: String,
    pub chain: Vec<String>,
    pub groups: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum Observation {
    Snapshot {
        id: String,
        labels: ConnectionLabels,
        total: Counters,
    },
    Delta {
        id: String,
        delta: Counters,
    },
}

#[derive(Clone, Copy, Debug)]
pub enum Dimension {
    Hour,
    Day,
    Domain,
    Process,
    Destination,
    Rule,
    Group,
    GroupMember,
    Outbound,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bucket {
    pub key: Option<String>,
    pub total: Counters,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberBucket {
    pub tag: String,
    pub today: Counters,
    pub total: Counters,
}

const GROUP_MEMBER: (&str, &str) = (
    "json_extract(c.chain, '$[' || (hop.key - 1) || ']')",
    "JOIN json_each(c.chain) hop ON hop.key > 0 AND hop.value = ?1",
);

#[derive(Clone, Debug, Default)]
pub struct Query {
    pub from_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub domain: Option<String>,
    pub process: Option<String>,
    pub destination: Option<String>,
    pub rule: Option<String>,
    pub group: Option<String>,
    pub outbound: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gap {
    pub epoch: String,
    pub from_ms: i64,
    pub until_ms: i64,
}

#[derive(Clone, Debug)]
pub struct TrafficRecord {
    pub minute_ms: i64,
    pub labels: ConnectionLabels,
    pub total: Counters,
}

pub struct TrafficStore {
    db: Connection,
    live_epoch: Option<String>,
}

const MEMBERS: &str = "SELECT m.tag,m.upload,m.download,coalesce(d.upload,0),coalesce(d.download,0)
 FROM member_totals m LEFT JOIN member_daily d ON d.day=?2 AND d.parent=m.parent AND d.tag=m.tag
 WHERE m.parent=?1 ORDER BY m.tag";

fn local_day(ms: i64) -> Result<i64, Error> {
    use chrono::{Datelike, Local, TimeZone};
    let time = Local
        .timestamp_millis_opt(ms)
        .single()
        .ok_or(Error::InvalidObservation)?;
    Ok(i64::from(time.num_days_from_ce()))
}

impl TrafficStore {
    pub fn set_live_epoch(&mut self, epoch: Option<String>) {
        self.live_epoch = epoch;
    }

    pub fn compact_batch(&mut self, before: i64) -> Result<bool, Error> {
        self.db.create_scalar_function(
            "hour_start",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8,
            |ctx| {
                use chrono::{Local, TimeZone, Timelike};
                let ms: i64 = ctx.get(0)?;
                let minute = Local
                    .timestamp_millis_opt(ms)
                    .single()
                    .ok_or(rusqlite::Error::InvalidQuery)?
                    .minute();
                Ok(ms - i64::from(minute) * 60_000)
            },
        )?;
        let tx = self.db.transaction()?;
        tx.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS batch (rid INTEGER PRIMARY KEY); DELETE FROM batch;",
        )?;
        let count = tx.execute(
            "INSERT INTO batch SELECT rowid FROM traffic_minutes
            WHERE minute_ms < ?1 ORDER BY minute_ms LIMIT 4096",
            [before],
        )?;
        if count > 0 {
            tx.execute_batch("INSERT INTO traffic_hourly (minute_ms,domain,destination,rule,outbound,chain,groups,process,upload,download)
                SELECT hour_start(minute_ms),domain,destination,rule,outbound,chain,groups,process,sum(t.upload),sum(t.download)
                FROM traffic_minutes t JOIN connections c USING(epoch,id)
                WHERE t.rowid IN (SELECT rid FROM batch)
                GROUP BY 1,2,3,4,5,6,7,8
                ON CONFLICT DO UPDATE SET upload=upload+excluded.upload,download=download+excluded.download;
                DELETE FROM traffic_minutes WHERE rowid IN (SELECT rid FROM batch);")?;
        }
        let removed = if count < 4096 {
            tx.execute(
                "DELETE FROM member_daily WHERE day < ?1",
                [local_day(before)?],
            )?;
            tx.execute(
                "DELETE FROM connections WHERE rowid IN (
              SELECT rowid FROM connections c WHERE epoch IS NOT ?1
              AND NOT EXISTS(SELECT 1 FROM traffic_minutes t WHERE t.epoch=c.epoch AND t.id=c.id)
              LIMIT 4096)",
                [self.live_epoch.as_deref()],
            )?
        } else {
            0
        };
        tx.commit()?;
        Ok(count == 4096 || removed == 4096)
    }

    pub fn clear(&mut self) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        tx.execute_batch(
            "DELETE FROM traffic_minutes; DELETE FROM traffic_hourly;
            DELETE FROM member_totals; DELETE FROM member_daily; DELETE FROM gaps;",
        )?;
        tx.execute(
            "DELETE FROM connections WHERE epoch IS NOT ?1",
            [self.live_epoch.as_deref()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS connections (
                 epoch TEXT NOT NULL,
                 id TEXT NOT NULL,
                 domain TEXT,
                 destination TEXT NOT NULL,
                 rule TEXT,
                 outbound TEXT NOT NULL,
                 chain TEXT NOT NULL,
                 groups TEXT NOT NULL,
                 upload INTEGER NOT NULL,
                 download INTEGER NOT NULL,
                 PRIMARY KEY (epoch, id)
             );
             CREATE TABLE IF NOT EXISTS traffic_minutes (
                 epoch TEXT NOT NULL,
                 id TEXT NOT NULL,
                 minute_ms INTEGER NOT NULL,
                 upload INTEGER NOT NULL,
                 download INTEGER NOT NULL,
                 PRIMARY KEY (epoch, id, minute_ms),
                 FOREIGN KEY (epoch, id) REFERENCES connections (epoch, id)
             );
             CREATE INDEX IF NOT EXISTS traffic_by_time ON traffic_minutes (minute_ms);
             CREATE TABLE IF NOT EXISTS member_totals (
                parent TEXT NOT NULL, tag TEXT NOT NULL, upload INTEGER NOT NULL, download INTEGER NOT NULL,
                PRIMARY KEY(parent,tag)
             ) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS member_daily (
                day INTEGER NOT NULL, parent TEXT NOT NULL, tag TEXT NOT NULL,
                upload INTEGER NOT NULL, download INTEGER NOT NULL, PRIMARY KEY(day,parent,tag)
             ) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS traffic_hourly (
                minute_ms INTEGER NOT NULL, domain TEXT, destination TEXT NOT NULL, rule TEXT,
                outbound TEXT NOT NULL, chain TEXT NOT NULL, groups TEXT NOT NULL,
                upload INTEGER NOT NULL, download INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS gaps (
                 epoch TEXT NOT NULL,
                 from_ms INTEGER NOT NULL,
                 until_ms INTEGER NOT NULL,
                 PRIMARY KEY (epoch, from_ms)
             );",
        )?;

        let tx = db.transaction()?;

        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('connections') WHERE name='process')",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            tx.execute_batch(
                "DROP VIEW IF EXISTS traffic;
                 DROP INDEX IF EXISTS hourly_key;
                 ALTER TABLE connections ADD COLUMN process TEXT;
                 ALTER TABLE traffic_hourly ADD COLUMN process TEXT;",
            )?;
        }

        tx.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS hourly_key ON traffic_hourly
                (minute_ms, ifnull(domain,''), destination, ifnull(rule,''), outbound, chain, groups, ifnull(process,''));
             CREATE VIEW IF NOT EXISTS traffic AS
                SELECT minute_ms,domain,destination,rule,outbound,chain,groups,t.upload,t.download,process
                FROM traffic_minutes t JOIN connections USING (epoch,id)
                UNION ALL
                SELECT minute_ms,domain,destination,rule,outbound,chain,groups,upload,download,process
                FROM traffic_hourly;",
        )?;
        tx.commit()?;

        Ok(Self {
            db,
            live_epoch: None,
        })
    }

    pub fn apply(
        &mut self,
        epoch: &str,
        observed_ms: i64,
        observations: &[Observation],
    ) -> Result<(), Error> {
        if epoch.is_empty() || observed_ms < 0 {
            return Err(Error::InvalidObservation);
        }

        let minute_ms = observed_ms - observed_ms % 60_000;
        let day = local_day(observed_ms)?;
        let transaction = self.db.transaction()?;
        for observation in observations {
            let (id, snapshot, delta) = match observation {
                Observation::Snapshot { id, labels, total } => (id, Some((labels, *total)), None),
                Observation::Delta { id, delta } => (id, None, Some(*delta)),
            };
            if id.is_empty() {
                return Err(Error::InvalidObservation);
            }

            let previous = {
                let mut statement = transaction.prepare_cached(
                    "SELECT upload, download FROM connections WHERE epoch = ?1 AND id = ?2",
                )?;
                let mut rows = statement.query(params![epoch, id])?;
                rows.next()?
                    .map(|row| Counters::read(row, 0, 1))
                    .transpose()?
            };

            let baseline = previous.unwrap_or_default();
            let next = if let Some((labels, total)) = snapshot {
                let next = Counters {
                    upload: total.upload.max(baseline.upload),
                    download: total.download.max(baseline.download),
                };
                let mut groups = labels.groups.clone();
                groups.sort_unstable();
                groups.dedup();
                let (upload, download) = next.sql()?;
                transaction.prepare_cached(
                    "INSERT INTO connections (epoch, id, domain, destination, rule, outbound, chain, groups, upload, download, process)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                     ON CONFLICT (epoch, id) DO UPDATE
                     SET upload = excluded.upload, download = excluded.download,
                         process = coalesce(connections.process, excluded.process)",
                )?.execute(params![
                    epoch, id, labels.domain, labels.destination, labels.rule, labels.outbound,
                    serde_json::to_string(&labels.chain)?, serde_json::to_string(&groups)?, upload, download, labels.process,
                ])?;
                next
            } else {
                let Some(previous) = previous else {
                    return Err(Error::InvalidObservation);
                };
                let next = previous.checked_add(delta.unwrap_or_default())?;
                let (upload, download) = next.sql()?;
                transaction.prepare_cached(
                    "UPDATE connections SET upload = ?3, download = ?4 WHERE epoch = ?1 AND id = ?2",
                )?.execute(params![epoch, id, upload, download])?;
                next
            };

            let (upload, download) = Counters {
                upload: next.upload - baseline.upload,
                download: next.download - baseline.download,
            }
            .sql()?;
            if upload != 0 || download != 0 {
                transaction.prepare_cached(
                    "INSERT INTO traffic_minutes (epoch, id, minute_ms, upload, download) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT (epoch, id, minute_ms) DO UPDATE
                     SET upload = traffic_minutes.upload + excluded.upload, download = traffic_minutes.download + excluded.download",
                )?.execute(params![epoch, id, minute_ms, upload, download])?;
                let mut members = transaction.prepare_cached(
                    "SELECT '', outbound FROM connections WHERE epoch=?1 AND id=?2
                     UNION ALL
                     SELECT hop.value, json_extract(chain,'$[' || (hop.key-1) || ']')
                     FROM connections c, json_each(c.chain) hop
                     WHERE c.epoch=?1 AND c.id=?2 AND hop.key>0
                       AND hop.value IN (SELECT value FROM json_each(c.groups))",
                )?;
                let mut rows = members.query(params![epoch, id])?;
                while let Some(row) = rows.next()? {
                    let parent: String = row.get(0)?;
                    let tag: String = row.get(1)?;
                    transaction.prepare_cached(
                        "INSERT INTO member_totals VALUES (?1,?2,?3,?4)
                         ON CONFLICT DO UPDATE SET upload=upload+excluded.upload, download=download+excluded.download"
                    )?.execute(params![parent,tag,upload,download])?;
                    transaction.prepare_cached(
                        "INSERT INTO member_daily VALUES (?1,?2,?3,?4,?5)
                         ON CONFLICT DO UPDATE SET upload=upload+excluded.upload, download=download+excluded.download"
                    )?.execute(params![day,parent,tag,upload,download])?;
                }
            }
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn record_gap(&self, gap: &Gap) -> Result<(), Error> {
        self.db.execute(
            "INSERT INTO gaps VALUES (?1, ?2, ?3)
             ON CONFLICT (epoch, from_ms) DO UPDATE SET until_ms = max(until_ms, excluded.until_ms)",
            params![gap.epoch, gap.from_ms, gap.until_ms],
        )?;
        Ok(())
    }

    pub fn gaps(&self) -> Result<Vec<Gap>, Error> {
        let mut statement = self
            .db
            .prepare("SELECT epoch, from_ms, until_ms FROM gaps ORDER BY from_ms")?;
        let rows = statement.query_map([], |row| {
            Ok(Gap {
                epoch: row.get(0)?,
                from_ms: row.get(1)?,
                until_ms: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn totals(&self, query: &Query) -> Result<Counters, Error> {
        self.read(query, None).map(|rows| rows[0].total)
    }

    pub fn records(&self, from_ms: i64, until_ms: i64) -> Result<Vec<TrafficRecord>, Error> {
        let mut statement = self.db.prepare(
            "SELECT c.minute_ms, c.domain, c.destination, c.rule, c.outbound, c.chain, c.groups,
                    sum(c.upload), sum(c.download), c.process
             FROM traffic c
             WHERE c.minute_ms >= ?1 AND c.minute_ms < ?2
             GROUP BY c.minute_ms, c.domain, c.destination, c.rule, c.outbound, c.chain, c.groups, c.process
             ORDER BY c.minute_ms",
        )?;
        let mut rows = statement.query(params![from_ms, until_ms])?;
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            records.push(TrafficRecord {
                minute_ms: row.get(0)?,
                labels: ConnectionLabels {
                    domain: row.get(1)?,
                    process: row.get(9)?,
                    destination: row.get(2)?,
                    rule: row.get(3)?,
                    outbound: row.get(4)?,
                    chain: serde_json::from_str(&row.get::<_, String>(5)?)?,
                    groups: serde_json::from_str(&row.get::<_, String>(6)?)?,
                },
                total: Counters::read(row, 7, 8)?,
            });
        }
        Ok(records)
    }

    pub fn query(&self, query: &Query, dimension: Dimension) -> Result<Vec<Bucket>, Error> {
        self.read(query, Some(dimension))
    }

    pub fn member_traffic(
        path: impl AsRef<Path>,
        group: Option<&str>,
        today_ms: i64,
    ) -> Result<Vec<MemberBucket>, Error> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let mut statement = db.prepare(MEMBERS)?;
        let rows = statement.query_map(
            params![group.unwrap_or_default(), local_day(today_ms)?],
            |row| {
                Ok(MemberBucket {
                    tag: row.get(0)?,
                    total: Counters::read(row, 1, 2)?,
                    today: Counters::read(row, 3, 4)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn read(&self, query: &Query, dimension: Option<Dimension>) -> Result<Vec<Bucket>, Error> {
        let (key, group_join) = match dimension {
            Some(Dimension::Hour) => ("CAST(c.minute_ms / 3600000 * 3600000 AS TEXT)", ""),
            Some(Dimension::Day) => ("CAST(c.minute_ms / 86400000 * 86400000 AS TEXT)", ""),
            Some(Dimension::Process) => ("c.process", ""),
            Some(Dimension::Domain) => ("c.domain", ""),
            Some(Dimension::Destination) => ("c.destination", ""),
            Some(Dimension::Rule) => ("c.rule", ""),
            Some(Dimension::Group) => ("g.value", "JOIN json_each(c.groups) g"),
            Some(Dimension::GroupMember) => GROUP_MEMBER,
            Some(Dimension::Outbound) => ("c.outbound", ""),
            None => ("NULL", ""),
        };
        if matches!(dimension, Some(Dimension::GroupMember)) && query.group.is_none() {
            return Ok(Vec::new());
        }
        let group_by = match dimension {
            Some(Dimension::Hour | Dimension::Day) => "GROUP BY key ORDER BY CAST(key AS INTEGER)",
            Some(_) => "GROUP BY 1 ORDER BY 1",
            None => "",
        };
        let sql = format!(
            "SELECT {key} AS key, coalesce(sum(c.upload), 0), coalesce(sum(c.download), 0)
             FROM traffic c {group_join}
             WHERE (?1 IS NULL OR EXISTS (SELECT 1 FROM json_each(c.groups) WHERE value = ?1))
               AND (?2 IS NULL OR c.minute_ms >= ?2) AND (?3 IS NULL OR c.minute_ms < ?3)
               AND (?4 IS NULL OR c.domain = ?4) AND (?5 IS NULL OR c.rule = ?5)
               AND (?6 IS NULL OR c.outbound = ?6) AND (?7 IS NULL OR c.destination = ?7)
               AND (?8 IS NULL OR c.process = ?8)
             {group_by}"
        );
        let mut statement = self.db.prepare(&sql)?;
        let rows = statement.query_map(
            params![
                query.group,
                query.from_ms,
                query.until_ms,
                query.domain,
                query.rule,
                query.outbound,
                query.destination,
                query.process
            ],
            |row| {
                Ok(Bucket {
                    key: row.get(0)?,
                    total: Counters::read(row, 1, 2)?,
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_and_late_close_do_not_duplicate_bytes() {
        let mut store = TrafficStore::open(":memory:").unwrap();
        let snapshot = |upload| Observation::Snapshot {
            id: "abc".into(),
            labels: ConnectionLabels {
                domain: Some("example.test".into()),
                chain: vec!["node".into(), "b".into(), "a".into()],
                groups: vec!["a".into(), "a".into(), "b".into()],
                ..Default::default()
            },
            total: Counters {
                upload,
                download: 15,
            },
        };
        store.apply("run", 1, &[snapshot(10)]).unwrap();
        store
            .apply(
                "run",
                2,
                &[Observation::Delta {
                    id: "abc".into(),
                    delta: Counters {
                        upload: 7,
                        download: 0,
                    },
                }],
            )
            .unwrap();
        store
            .apply("run", 3, &[snapshot(17), snapshot(22), snapshot(17)])
            .unwrap();
        assert_eq!(
            store.totals(&Query::default()).unwrap(),
            Counters {
                upload: 22,
                download: 15
            }
        );
        assert_eq!(
            store
                .query(&Query::default(), Dimension::Group)
                .unwrap()
                .len(),
            2
        );
        let group = Query {
            group: Some("a".into()),
            ..Default::default()
        };
        let members = store.query(&group, Dimension::GroupMember).unwrap();
        assert_eq!(members[0].key.as_deref(), Some("b"));
        assert_eq!(members[0].total.upload, 22);
    }

    #[test]
    fn member_traffic_splits_siblings_and_counts_each_outbound_across_groups() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("traffic.sqlite3");
        let mut store = TrafficStore::open(&path).unwrap();
        let snapshot = |id: &str, node: &str, group: &str, bytes| Observation::Snapshot {
            id: id.into(),
            labels: ConnectionLabels {
                outbound: node.into(),
                chain: vec![node.into(), group.into(), "group-1".into()],
                groups: vec![group.into(), "group-1".into()],
                ..Default::default()
            },
            total: Counters {
                upload: bytes,
                download: bytes * 2,
            },
        };
        store
            .apply("run", 0, &[snapshot("a", "node-1", "group-2", 10)])
            .unwrap();
        store
            .apply(
                "run",
                86_400_000,
                &[
                    snapshot("a", "node-1", "group-2", 13),
                    snapshot("b", "node-2", "group-2", 5),
                    snapshot("c", "node-1", "group-3", 7),
                ],
            )
            .unwrap();

        let read = |group| TrafficStore::member_traffic(&path, group, 86_400_000).unwrap();
        let members = read(Some("group-2"));
        assert_eq!(members.len(), 2);
        assert_eq!(members[0].tag, "node-1");
        assert_eq!(members[0].total.upload, 13);
        assert_eq!(members[0].today.download, 6);
        assert_eq!(members[1].tag, "node-2");
        assert_eq!(members[1].today.upload, 5);

        let groups = read(Some("group-1"));
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].tag, "group-2");
        assert_eq!(groups[0].total.upload, 18);
        assert_eq!(groups[0].today.upload, 8);
        assert_eq!(groups[1].tag, "group-3");

        let nodes = read(None);
        assert_eq!(nodes[0].tag, "node-1");
        assert_eq!(nodes[0].total.upload, 20);
        assert_eq!(nodes[0].today.download, 20);
    }

    #[test]
    fn unknown_delta_rolls_back_the_batch() {
        let mut store = TrafficStore::open(":memory:").unwrap();
        let observation = Observation::Snapshot {
            id: "valid".into(),
            labels: ConnectionLabels::default(),
            total: Counters {
                upload: 5,
                download: 0,
            },
        };
        let unknown = Observation::Delta {
            id: "missing".into(),
            delta: Counters {
                upload: 1,
                download: 0,
            },
        };
        assert!(store.apply("run", 1, &[observation, unknown]).is_err());
        assert_eq!(
            store.totals(&Query::default()).unwrap(),
            Counters::default()
        );
    }
    #[test]
    fn compact_and_clear_preserve_member_baselines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("traffic");
        let mut store = TrafficStore::open(&path).unwrap();
        let frame = |upload| Observation::Snapshot {
            id: "a".into(),
            labels: ConnectionLabels {
                outbound: "node-1".into(),
                destination: "example.com".into(),
                ..Default::default()
            },
            total: Counters {
                upload,
                download: 0,
            },
        };
        store.set_live_epoch(Some("test".into()));
        for (ms, n) in [(3_600_000, 7), (3_660_000, 12), (90_000_000, 15)] {
            store.apply("test", ms, &[frame(n)]).unwrap();
        }
        store.compact_batch(86_400_000).unwrap();
        store.compact_batch(86_400_000).unwrap();
        let report = TrafficReport::open(&path, 0, 100_000_000).unwrap();
        assert_eq!(report.total.upload, 15);
        assert_eq!(report.ranks(RankBy::Node)[0].total.upload, 15);
        assert_eq!(store.records(0, 86_400_000).unwrap().len(), 1);
        assert_eq!(
            TrafficStore::member_traffic(&path, None, 90_000_000).unwrap()[0]
                .today
                .upload,
            3
        );
        store.clear().unwrap();
        store.apply("test", 91_000_000, &[frame(19)]).unwrap();
        assert_eq!(store.totals(&Query::default()).unwrap().upload, 4);
    }

    #[test]
    fn member_query_uses_indexes_even_with_a_million_minutes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stats");
        let store = TrafficStore::open(&path).unwrap();
        store
            .db
            .execute_batch(
                "INSERT INTO connections VALUES('e','n',NULL,'',NULL,'n','[]','[]',1000000,0,NULL);
            WITH RECURSIVE n(k) AS (VALUES(1) UNION ALL SELECT k+1 FROM n WHERE k<1000000)
            INSERT INTO traffic_minutes SELECT 'e','n',k*60000,1,0 FROM n;
            INSERT INTO member_totals VALUES ('','n',1000000,0);",
            )
            .unwrap();
        let mut stmt = store
            .db
            .prepare(&format!("EXPLAIN QUERY PLAN {MEMBERS}"))
            .unwrap();
        let plan = stmt
            .query_map(params!["", 0], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(
            plan.iter().all(|step| step.starts_with("SEARCH")),
            "{plan:?}"
        );
        assert_eq!(
            TrafficStore::member_traffic(&path, None, 0).unwrap()[0]
                .total
                .upload,
            1_000_000
        );
    }
}
