use std::{path::Path, time::Duration};

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};

mod report;
mod schema;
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

#[derive(Clone, Debug)]
pub struct TrafficRecord {
    /// Start of the local hour, in Unix milliseconds.
    pub minute_ms: i64,
    pub labels: ConnectionLabels,
    pub total: Counters,
}

pub struct TrafficStore {
    db: Connection,
    live_epoch: Option<String>,
    retire_old_epochs: bool,
}

const MEMBERS: &str = "SELECT tag,upload,download,
    CASE WHEN day=?2 THEN today_up ELSE 0 END, CASE WHEN day=?2 THEN today_down ELSE 0 END
    FROM member_totals WHERE parent=?1 ORDER BY tag";

fn local_hour(ms: i64) -> Option<i64> {
    use chrono::{Local, TimeZone, Timelike};

    let time = Local.timestamp_millis_opt(ms).single()?;
    Some(ms.div_euclid(60_000) * 60_000 - i64::from(time.minute()) * 60_000)
}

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
        self.retire_old_epochs = epoch.is_some();
        self.live_epoch = epoch;
    }

    pub fn expire_batch(&mut self, before: i64) -> Result<bool, Error> {
        let tx = self.db.transaction()?;
        let live = self.live_epoch.as_deref();

        // Expire whole hours together so reports never see a partial hour.
        let boundary = tx.query_row(
            "SELECT hour_ms FROM connections WHERE hour_ms < ?1 ORDER BY hour_ms LIMIT 1 OFFSET 4095",
            [before],
            |row| row.get::<_,i64>(0),
        ).optional()?;
        let until = boundary.map_or(before, |last| last + 1);

        tx.execute("DELETE FROM traffic_hourly WHERE hour_ms < ?1", [until])?;
        tx.execute(
            "DELETE FROM connections WHERE hour_ms < ?1 AND (epoch IS NULL OR epoch IS NOT ?2)",
            params![until, live],
        )?;
        tx.execute(
            "UPDATE connections SET hour_ms=NULL,upload=0,download=0 WHERE epoch=?1 AND hour_ms < ?2",
            params![live, until],
        )?;

        if boundary.is_none() {
            tx.execute(
                "DELETE FROM connections WHERE hour_ms IS NULL AND (epoch IS NULL OR epoch IS NOT ?1)",
                [live],
            )?;
            tx.execute(
                "DELETE FROM labels WHERE label_id NOT IN (SELECT label_id FROM connections)",
                [],
            )?;
        }

        tx.commit()?;
        Ok(boundary.is_some())
    }

    pub fn clear(&mut self) -> Result<(), Error> {
        let tx = self.db.transaction()?;
        tx.execute(
            "DELETE FROM connections WHERE epoch IS NULL OR epoch IS NOT ?1",
            [self.live_epoch.as_deref()],
        )?;
        tx.execute_batch(
            "UPDATE connections SET hour_ms=NULL,upload=0,download=0;
             DELETE FROM traffic_hourly;
             DELETE FROM member_totals;
             DELETE FROM labels WHERE label_id NOT IN (SELECT label_id FROM connections);",
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        schema::initialize(&mut db)?;

        Ok(Self {
            db,
            live_epoch: None,
            retire_old_epochs: false,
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

        let hour = local_hour(observed_ms).ok_or(Error::InvalidObservation)?;
        let day = local_day(observed_ms)?;
        let transaction = self.db.transaction()?;

        // Keep connection identities only while their engine can send snapshots.
        if self.retire_old_epochs {
            transaction.execute(
                "UPDATE connections SET epoch=NULL,id=NULL,baseline_up=NULL,baseline_down=NULL
                 WHERE epoch IS NOT NULL AND epoch<>?1",
                [epoch],
            )?;
        }

        for observation in observations {
            let (id, snapshot, delta) = match observation {
                Observation::Snapshot { id, labels, total } => (id, Some((labels, *total)), None),
                Observation::Delta { id, delta } => (id, None, Some(*delta)),
            };

            if id.is_empty() {
                return Err(Error::InvalidObservation);
            }

            let mut lookup = transaction.prepare_cached(
                "SELECT connection_id,baseline_up,baseline_down,hour_ms FROM connections WHERE epoch=?1 AND id=?2",
            )?;
            let previous = lookup
                .query_row(params![epoch, id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        Counters::read(row, 1, 2)?,
                        row.get::<_, Option<i64>>(3)?,
                    ))
                })
                .optional()?;

            let baseline = previous.map(|(_, total, _)| total).unwrap_or_default();
            let next = if let Some((_, total)) = snapshot {
                Counters {
                    upload: total.upload.max(baseline.upload),
                    download: total.download.max(baseline.download),
                }
            } else {
                baseline.checked_add(delta.unwrap_or_default())?
            };

            let (baseline_up, baseline_down) = next.sql()?;
            let (upload, download) = Counters {
                upload: next.upload - baseline.upload,
                download: next.download - baseline.download,
            }
            .sql()?;
            let changed = upload != 0 || download != 0;

            let connection_id = if let Some((connection_id, _, last_hour)) = previous {
                if let Some((labels, _)) = snapshot
                    && let Some(process) = &labels.process
                {
                    schema::set_process(&transaction, connection_id, process)?;
                }

                if !changed {
                    continue;
                }

                // Freeze the previous segment only when a connection spans hours.
                if last_hour.is_some_and(|previous| previous != hour) {
                    transaction
                        .prepare_cached(
                            "INSERT INTO connections(label_id,hour_ms,upload,download,origin)
                             SELECT label_id,hour_ms,upload,download,connection_id
                             FROM connections WHERE connection_id=?1",
                        )?
                        .execute([connection_id])?;
                }

                transaction
                    .prepare_cached(
                        "UPDATE connections SET baseline_up=?2,baseline_down=?3,hour_ms=?4,
                         upload=CASE WHEN hour_ms=?4 THEN upload+?5 ELSE ?5 END,
                         download=CASE WHEN hour_ms=?4 THEN download+?6 ELSE ?6 END
                         WHERE connection_id=?1",
                    )?
                    .execute(params![
                        connection_id,
                        baseline_up,
                        baseline_down,
                        hour,
                        upload,
                        download
                    ])?;
                connection_id
            } else {
                let Some((labels, _)) = snapshot else {
                    return Err(Error::InvalidObservation);
                };

                let label_id = schema::label_id(&transaction, labels)?;
                transaction.prepare_cached(
                    "INSERT INTO connections(label_id,epoch,id,baseline_up,baseline_down,hour_ms,upload,download)
                     VALUES (?1,?2,?3,?4,?5,?6,?4,?5)",
                )?.execute(params![label_id, epoch, id, baseline_up, baseline_down, changed.then_some(hour)])?;
                transaction.last_insert_rowid()
            };

            if changed {
                transaction.prepare_cached(
                    "INSERT INTO traffic_hourly
                     SELECT ?1,via,?2,?3 FROM connections JOIN labels USING(label_id) WHERE connection_id=?4
                     ON CONFLICT(hour_ms,via) DO UPDATE SET
                     upload=upload+excluded.upload,download=download+excluded.download",
                )?.execute(params![hour, upload, download, connection_id])?;

                let mut members = transaction.prepare_cached(
                    "SELECT '', outbound FROM connections JOIN labels USING(label_id) WHERE connection_id=?1
                     UNION ALL
                     SELECT hop.value, json_extract(chain,'$[' || (hop.key-1) || ']')
                     FROM connections JOIN labels c USING(label_id), json_each(c.chain) hop
                     WHERE connection_id=?1 AND hop.key>0
                       AND hop.value IN (SELECT value FROM json_each(c.groups))",
                )?;
                let mut rows = members.query([connection_id])?;
                while let Some(row) = rows.next()? {
                    let parent: String = row.get(0)?;
                    let tag: String = row.get(1)?;
                    transaction
                        .prepare_cached(
                            "INSERT INTO member_totals VALUES (?1,?2,?3,?4,?5,?3,?4)
                             ON CONFLICT DO UPDATE SET
                             upload=upload+excluded.upload,download=download+excluded.download,
                             day=?5,today_up=CASE WHEN day=?5 THEN today_up+?3 ELSE ?3 END,
                             today_down=CASE WHEN day=?5 THEN today_down+?4 ELSE ?4 END",
                        )?
                        .execute(params![parent, tag, upload, download, day])?;
                }
            }
        }
        transaction.commit()?;
        self.retire_old_epochs = false;
        Ok(())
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
            Some(Dimension::Hour) => ("CAST(c.minute_ms AS TEXT)", ""),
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
    fn late_process_only_updates_its_own_connection() {
        let mut store = TrafficStore::open(":memory:").unwrap();
        let frame = |id: &str, process: Option<&str>, download| Observation::Snapshot {
            id: id.into(),
            labels: ConnectionLabels {
                destination: "site.test:443".into(),
                process: process.map(str::to_owned),
                ..Default::default()
            },
            total: Counters {
                upload: 0,
                download,
            },
        };
        store
            .apply("run", 0, &[frame("a", None, 10), frame("b", None, 20)])
            .unwrap();
        let count: i64 = store
            .db
            .query_row("SELECT count(*) FROM labels", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);

        store
            .apply("run", 3_600_000, &[frame("a", None, 12)])
            .unwrap();
        store
            .apply("run", 3_660_000, &[frame("a", Some("/browser"), 15)])
            .unwrap();
        let rows = store.query(&Query::default(), Dimension::Process).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].key, None);
        assert_eq!(rows[0].total.download, 20);
        assert_eq!(rows[1].key.as_deref(), Some("/browser"));
        assert_eq!(rows[1].total.download, 15);
    }

    #[test]
    fn expiration_deletes_batches_without_removing_the_cutoff_hour() {
        let mut store = TrafficStore::open(":memory:").unwrap();
        store
            .db
            .execute_batch(
                "INSERT INTO labels VALUES(1,NULL,'old',NULL,'a','[]','[]',NULL,'a');
             INSERT INTO labels VALUES(2,NULL,'kept',NULL,'b','[]','[]',NULL,'b');
             WITH RECURSIVE n(k) AS (VALUES(0) UNION ALL SELECT k+1 FROM n WHERE k<4096)
             INSERT INTO connections(hour_ms,label_id,upload,download) SELECT k*3600000,1,1,0 FROM n;
             INSERT INTO connections(hour_ms,label_id,upload,download) VALUES(4097*3600000,2,7,2);",
            )
            .unwrap();

        let cutoff = 4097_i64 * 3_600_000;
        assert!(store.expire_batch(cutoff).unwrap());
        assert!(!store.expire_batch(cutoff).unwrap());
        assert!(store.records(0, cutoff).unwrap().is_empty());
        let rows = store.records(cutoff, cutoff + 3_600_000).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].labels.destination, "kept");
        assert_eq!(rows[0].total.upload, 7);

        let count: i64 = store
            .db
            .query_row("SELECT count(*) FROM labels", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn reopened_store_preserves_baselines_until_the_engine_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("traffic");
        let frame = Observation::Snapshot {
            id: "a".into(),
            labels: ConnectionLabels::default(),
            total: Counters {
                upload: 5,
                download: 0,
            },
        };

        for epoch in ["one", "one", "two"] {
            let mut store = TrafficStore::open(&path).unwrap();
            store.set_live_epoch(Some(epoch.into()));
            store.apply(epoch, 0, std::slice::from_ref(&frame)).unwrap();
        }

        let store = TrafficStore::open(&path).unwrap();
        assert_eq!(store.totals(&Query::default()).unwrap().upload, 10);
        let active: i64 = store
            .db
            .query_row(
                "SELECT count(*) FROM connections WHERE epoch IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(active, 1);
    }

    #[test]
    fn expiration_and_clear_preserve_live_baselines() {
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
        assert!(!store.expire_batch(86_400_000).unwrap());
        let members = TrafficStore::member_traffic(&path, None, 90_000_000).unwrap();
        assert_eq!(members[0].total.upload, 15);
        let report = TrafficReport::open(&path, 0, 100_000_000).unwrap();
        assert_eq!(report.total.upload, 3);
        assert_eq!(report.ranks(RankBy::Node)[0].total.upload, 3);
        assert_eq!(store.records(0, 86_400_000).unwrap().len(), 0);
        assert_eq!(members[0].today.upload, 3);
        store.clear().unwrap();
        store.apply("test", 91_000_000, &[frame(19)]).unwrap();
        assert_eq!(store.totals(&Query::default()).unwrap().upload, 4);
    }

    #[test]
    fn member_query_uses_indexes_even_with_a_million_connections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stats");
        let store = TrafficStore::open(&path).unwrap();
        store
            .db
            .execute_batch(
                "INSERT INTO labels VALUES(1,NULL,'',NULL,'n','[]','[]',NULL,'n');
            WITH RECURSIVE n(k) AS (VALUES(1) UNION ALL SELECT k+1 FROM n WHERE k<1000000)
            INSERT INTO connections(hour_ms,label_id,upload,download) SELECT k*3600000,1,1,0 FROM n;
            INSERT INTO member_totals(parent,tag,upload,download) VALUES ('','n',1000000,0);",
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
