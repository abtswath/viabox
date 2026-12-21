use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Mutex,
    time::Duration,
};

use rusqlite::{Connection, OpenFlags, functions::FunctionFlags, params};

use crate::{Counters, Error};

const PAGE_SIZE: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RankBy {
    Domain,
    Process,
    Node,
    Rule,
}

impl RankBy {
    fn column(self) -> &'static str {
        match self {
            Self::Domain => "host",
            Self::Process => "process",
            Self::Node => "node",
            Self::Rule => "rule",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Rank {
    pub key: String,
    pub primary: String,
    pub total: Counters,
    pub targets: i64,
}

#[derive(Debug)]
pub struct Detail {
    pub target: String,
    pub process: String,
    pub node: String,
    pub rule: String,
    pub total: Counters,
}

pub struct DetailPage {
    pub rows: Vec<Detail>,
    pub has_more: bool,
}

pub struct TrafficReport {
    db: Mutex<Connection>,
    pub hourly: Vec<(i64, Counters)>,
    pub distribution: Vec<(String, Counters)>,
    pub total: Counters,
    domains: Vec<Rank>,
    processes: Vec<Rank>,
    nodes: Vec<Rank>,
    rules: Vec<Rank>,
}

fn host_name(domain: &str, destination: &str) -> String {
    let domain = domain.trim().trim_end_matches('.');
    if !domain.is_empty() {
        return domain.to_ascii_lowercase();
    }
    if let Ok(addr) = destination.parse::<SocketAddr>() {
        return addr.ip().to_string();
    }
    if destination.parse::<IpAddr>().is_err()
        && let Some((host, port)) = destination.rsplit_once(':')
        && port.parse::<u16>().is_ok()
    {
        return host.to_ascii_lowercase();
    }
    destination.to_owned()
}

impl TrafficReport {
    pub fn open(path: impl AsRef<Path>, from_ms: i64, until_ms: i64) -> Result<Self, Error> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        db.busy_timeout(Duration::from_secs(5))?;
        Self::build(db, from_ms, until_ms)
    }

    fn build(mut db: Connection, from_ms: i64, until_ms: i64) -> Result<Self, Error> {
        db.create_scalar_function(
            "traffic_host",
            2,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |ctx| Ok(host_name(&ctx.get::<String>(0)?, &ctx.get::<String>(1)?)),
        )?;

        let tx = db.transaction()?;
        let hourly = tx
            .prepare(
                "SELECT hour_ms,sum(upload),sum(download) FROM traffic_hourly
                 WHERE hour_ms >= ?1 AND hour_ms < ?2 GROUP BY hour_ms ORDER BY hour_ms",
            )?
            .query_map(params![from_ms, until_ms], |row| {
                Ok((row.get(0)?, Counters::read(row, 1, 2)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        tx.execute(
            "CREATE TEMP TABLE flows AS
             SELECT traffic_host(coalesce(c.domain, ''), c.destination) AS host,
                    c.destination AS address, c.outbound AS node,
                    coalesce(trim(c.rule), '') AS rule, coalesce(c.process, '') AS process,
                    c.via,
                    t.up, t.down
             FROM (
                 SELECT label_id, sum(m.upload) AS up, sum(m.download) AS down
                 FROM connections m
                 WHERE hour_ms >= ?1 AND hour_ms < ?2 GROUP BY label_id
             ) t JOIN labels c USING(label_id)",
            params![from_ms, until_ms],
        )?;
        let distribution = tx
            .prepare(
                "SELECT via,sum(upload),sum(download) FROM traffic_hourly
                 WHERE hour_ms >= ?1 AND hour_ms < ?2 GROUP BY via
                 ORDER BY sum(upload + download) DESC, via",
            )?
            .query_map(params![from_ms, until_ms], |row| {
                Ok((row.get(0)?, Counters::read(row, 1, 2)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        tx.commit()?;

        let mut total = Counters::default();

        for (_, counts) in &distribution {
            total = total.checked_add(*counts)?;
        }
        let processes = rankings(&db, RankBy::Process)?;
        let domains = rankings(&db, RankBy::Domain)?;
        let nodes = rankings(&db, RankBy::Node)?;
        let rules = rankings(&db, RankBy::Rule)?;
        Ok(Self {
            db: Mutex::new(db),
            hourly,
            distribution,
            total,
            domains,
            processes,
            nodes,
            rules,
        })
    }

    pub fn ranks(&self, dimension: RankBy) -> &[Rank] {
        match dimension {
            RankBy::Domain => &self.domains,
            RankBy::Process => &self.processes,
            RankBy::Node => &self.nodes,
            RankBy::Rule => &self.rules,
        }
    }

    pub fn details(
        &self,
        dimension: RankBy,
        key: &str,
        search: &str,
        offset: usize,
    ) -> Result<DetailPage, Error> {
        let filter = dimension.column();
        let target = if dimension == RankBy::Domain {
            "address"
        } else {
            "host"
        };
        let sql = format!(
            "WITH paths AS (
                SELECT {target} AS target, node, rule, process, sum(up) AS u, sum(down) AS d,
                       max(instr(lower(host), ?2) > 0 OR instr(lower(address), ?2) > 0 OR instr(lower(process), ?2) > 0) AS hit
                FROM flows WHERE {filter} = ?1
                GROUP BY 1, 2, 3, 4
             ), ranked AS (
                SELECT target, node, rule, process, sum(u) OVER w AS upload, sum(d) OVER w AS download,
                       max(hit) OVER w AS found,
                       row_number() OVER (PARTITION BY target, process ORDER BY u + d DESC, node, rule) AS position
                FROM paths WINDOW w AS (PARTITION BY target, process)
             )
             SELECT target, node, rule, upload, download, process FROM ranked
             WHERE position = 1 AND found
             ORDER BY upload + download DESC, target, process LIMIT ?3 OFFSET ?4"
        );
        let db = self.db.lock().unwrap_or_else(|error| error.into_inner());
        let mut statement = db.prepare_cached(&sql)?;
        let mut rows = statement
            .query_map(
                params![
                    key,
                    search.trim().to_ascii_lowercase(),
                    (PAGE_SIZE + 1) as i64,
                    offset as i64
                ],
                |row| {
                    Ok(Detail {
                        target: row.get(0)?,
                        process: row.get(5)?,
                        node: row.get(1)?,
                        rule: row.get(2)?,
                        total: Counters::read(row, 3, 4)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let has_more = rows.len() > PAGE_SIZE;
        rows.truncate(PAGE_SIZE);
        Ok(DetailPage { rows, has_more })
    }
}

fn rankings(db: &Connection, dimension: RankBy) -> Result<Vec<Rank>, Error> {
    let column = dimension.column();
    let target = if dimension == RankBy::Domain {
        "address"
    } else {
        "host"
    };
    db.execute_batch(&format!("CREATE INDEX flows_{column} ON flows({column})"))?;
    let sql = format!(
        "WITH paths AS (
            SELECT {column} AS key, via,
                   row_number() OVER (PARTITION BY {column} ORDER BY sum(up + down) DESC, via) AS position
            FROM flows GROUP BY {column}, via
         ), totals AS (
            SELECT {column} AS key, sum(up) AS upload, sum(down) AS download, count(DISTINCT {target}) AS targets
            FROM flows GROUP BY {column}
         )
         SELECT key, via, upload, download, targets
         FROM totals JOIN paths USING (key)
         WHERE position = 1 ORDER BY key"
    );
    let mut statement = db.prepare(&sql)?;
    let rows = statement.query_map([], |row| {
        Ok(Rank {
            key: row.get(0)?,
            primary: row.get(1)?,
            total: Counters::read(row, 2, 3)?,
            targets: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ConnectionLabels, Observation, TrafficStore};

    fn sample(
        id: usize,
        domain: &str,
        address: &str,
        node: &str,
        rule: &str,
        bytes: u64,
    ) -> Observation {
        Observation::Snapshot {
            id: id.to_string(),
            labels: ConnectionLabels {
                domain: Some(domain.into()),
                destination: address.into(),
                outbound: node.into(),
                rule: Some(rule.into()),
                groups: if node == "direct" {
                    Vec::new()
                } else {
                    vec!["group-1".into()]
                },
                ..Default::default()
            },
            total: Counters {
                upload: 1,
                download: bytes,
            },
        }
    }

    #[test]
    fn report_stays_consistent_while_new_traffic_is_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("traffic.sqlite3");
        let mut store = TrafficStore::open(&path).unwrap();
        let empty = TrafficReport::open(&path, crate::local_hour(0).unwrap(), 3_600_000).unwrap();
        assert!(empty.domains.is_empty());
        assert_eq!(empty.total, Counters::default());

        store
            .apply(
                "run",
                0,
                &[sample(1, "a.test", "192.0.2.1:80", "direct", "", 10)],
            )
            .unwrap();
        let report = TrafficReport::open(&path, crate::local_hour(0).unwrap(), 3_600_000).unwrap();
        store
            .apply(
                "run",
                60_000,
                &[Observation::Delta {
                    id: "1".into(),
                    delta: Counters {
                        upload: 2,
                        download: 100,
                    },
                }],
            )
            .unwrap();
        let page = report.details(RankBy::Node, "direct", "", 0).unwrap();
        assert_eq!(page.rows[0].total.download, 10);
        assert_eq!(page.rows[0].total, report.nodes[0].total);

        let refreshed =
            TrafficReport::open(&path, crate::local_hour(0).unwrap(), 3_600_000).unwrap();
        assert_eq!(
            refreshed.total,
            Counters {
                upload: 3,
                download: 110
            }
        );
        assert_eq!(refreshed.domains.len(), 1);
        assert_eq!(refreshed.nodes[0].primary, "direct");
    }

    #[test]
    fn upgrading_preserves_traffic_without_process_labels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("traffic.sqlite3");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE connections (
                 epoch TEXT, id TEXT, domain TEXT, destination TEXT, rule TEXT, outbound TEXT,
                 chain TEXT, groups TEXT, upload INTEGER, download INTEGER, PRIMARY KEY (epoch, id)
             );
             CREATE TABLE gaps (epoch TEXT, from_ms INTEGER, until_ms INTEGER);
             CREATE TABLE traffic_minutes (
                 epoch TEXT, id TEXT, minute_ms INTEGER, upload INTEGER, download INTEGER,
                 PRIMARY KEY(epoch,id,minute_ms), FOREIGN KEY(epoch,id) REFERENCES connections(epoch,id)
             );
             INSERT INTO connections VALUES ('run','a','site.test','192.0.2.1:443','','direct','[]','[]',2,20);
             INSERT INTO traffic_minutes VALUES ('run','a',3600000,2,20);
             CREATE TABLE member_totals(parent TEXT,tag TEXT,upload INTEGER,download INTEGER,PRIMARY KEY(parent,tag));
             CREATE TABLE member_daily(day INTEGER,parent TEXT,tag TEXT,upload INTEGER,download INTEGER,PRIMARY KEY(day,parent,tag));
             INSERT INTO member_totals VALUES('','direct',3,30);
             INSERT INTO member_daily VALUES(1,'','direct',1,10),(2,'','direct',2,20);
             CREATE TABLE traffic_hourly (
                 minute_ms INTEGER, domain TEXT, destination TEXT, rule TEXT, outbound TEXT,
                 chain TEXT, groups TEXT, upload INTEGER, download INTEGER
             );
             CREATE UNIQUE INDEX hourly_key ON traffic_hourly
                 (minute_ms, ifnull(domain,''), destination, ifnull(rule,''), outbound, chain, groups);
             CREATE VIEW traffic AS SELECT * FROM traffic_hourly;
             INSERT INTO traffic_hourly VALUES (0, 'site.test', '192.0.2.1:443', '', 'direct', '[]', '[]', 1, 10);",
        ).unwrap();
        drop(old);

        drop(TrafficStore::open(&path).unwrap());
        let mut store = TrafficStore::open(&path).unwrap();
        let old_tables: i64 = store.db.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name IN ('traffic_minutes', 'gaps', 'old_connections', 'member_daily')",
            [], |row| row.get(0),
        ).unwrap();
        assert_eq!(old_tables, 0);
        let auto_vacuum: i64 = store
            .db
            .query_row("PRAGMA auto_vacuum", [], |row| row.get(0))
            .unwrap();
        assert_eq!(auto_vacuum, 1);
        let start = crate::local_hour(0).unwrap();
        let report = TrafficReport::open(&path, start, start + 7_200_000).unwrap();
        assert_eq!(report.total.download, 30);
        assert_eq!(report.hourly.len(), 2);
        let member = store
            .db
            .query_row(
                "SELECT download,today_down FROM member_totals WHERE tag='direct'",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap();
        assert_eq!(member, (30, 20));
        assert!(!store.expire_batch(start + 3_600_000).unwrap());
        assert_eq!(store.totals(&crate::Query::default()).unwrap().download, 20);
        assert_eq!(
            TrafficReport::open(&path, start, start + 3_600_000)
                .unwrap()
                .total
                .download,
            0
        );
        assert_eq!(report.processes.len(), 1);
        assert_eq!(report.processes[0].key, "");
        assert_eq!(report.processes[0].total, report.total);
    }

    #[test]
    fn normalized_minute_history_merges_by_hour_and_keeps_process_labels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("traffic.sqlite3");
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE labels(label_id INTEGER PRIMARY KEY,domain TEXT,destination TEXT,rule TEXT,
                outbound TEXT,chain TEXT,groups TEXT,process TEXT);
             CREATE TABLE connections(connection_id INTEGER PRIMARY KEY,label_id INTEGER REFERENCES labels);
             CREATE TABLE traffic_minutes(minute_ms INTEGER,connection_id INTEGER REFERENCES connections,
                upload INTEGER,download INTEGER);
             INSERT INTO labels VALUES(1,'one.test','192.0.2.1:443',NULL,'direct','[]','[]','/browser');
             INSERT INTO connections VALUES(1,1);
             INSERT INTO traffic_minutes VALUES(0,1,1,10),(60000,1,2,20);",
        ).unwrap();
        drop(old);

        let store = TrafficStore::open(&path).unwrap();
        let start = crate::local_hour(0).unwrap();
        let report = TrafficReport::build(store.db, start, start + 3_600_000).unwrap();
        assert_eq!(
            report.total,
            Counters {
                upload: 3,
                download: 30
            }
        );
        assert_eq!(report.hourly, vec![(start, report.total)]);
        assert_eq!(report.processes[0].key, "/browser");
        assert_eq!(report.processes[0].total, report.total);
    }

    #[test]
    fn process_paths_split_each_detail_view() {
        let mut store = TrafficStore::open(":memory:").unwrap();
        let mut observations = Vec::new();

        for (id, path) in [Some("/a/browser"), Some("/b/browser"), None]
            .into_iter()
            .enumerate()
        {
            let mut row = sample(
                id,
                "site.test",
                "192.0.2.1:443",
                "node-1",
                "rule",
                [2, 5, 2][id],
            );

            if let Observation::Snapshot { labels, .. } = &mut row {
                labels.process = path.map(str::to_owned);
            }

            observations.push(row);
        }

        store.apply("test", 60_000, &observations).unwrap();

        assert_eq!(
            store
                .query(&crate::Query::default(), crate::Dimension::Process)
                .unwrap()
                .len(),
            3
        );
        let report =
            TrafficReport::build(store.db, crate::local_hour(60_000).unwrap(), 3_600_000).unwrap();
        assert_eq!(report.total.download, 9);
        assert_eq!(report.ranks(RankBy::Process).len(), 3);

        for dimension in [RankBy::Domain, RankBy::Node, RankBy::Rule] {
            let ranks = report.ranks(dimension);
            assert_eq!(ranks.len(), 1);
            assert_eq!(ranks[0].total, report.total);
            assert_eq!(ranks[0].targets, 1);

            let details = report.details(dimension, &ranks[0].key, "", 0).unwrap();
            assert_eq!(details.rows.len(), 3);
            assert_eq!(details.rows[0].process, "/b/browser");
            assert_eq!(details.rows[0].total.download, 5);

            let filtered = report.details(dimension, &ranks[0].key, "/b/", 0).unwrap();
            assert_eq!(filtered.rows.len(), 1);
            assert_eq!(filtered.rows[0].process, "/b/browser");
        }
    }

    #[test]
    fn detail_totals_and_primary_labels_follow_the_dimension() {
        let mut store = TrafficStore::open(":memory:").unwrap();
        store
            .apply(
                "run",
                60_000,
                &[
                    sample(1, "Site.test.", "192.0.2.1:443", "node-1", "a", 5),
                    sample(2, "site.test", "192.0.2.2:443", "node-1", "b", 10),
                    sample(3, "site.test", "192.0.2.2:443", "node-1", "a", 6),
                    sample(4, "site.test", "192.0.2.1:443", "node-2", "a", 9),
                    sample(5, "", "[2001:db8::1]:443", "direct", " ", 8),
                ],
            )
            .unwrap();
        store
            .apply(
                "run",
                3_600_000,
                &[sample(
                    6,
                    "outside.test",
                    "192.0.2.1:443",
                    "direct",
                    "",
                    100,
                )],
            )
            .unwrap();
        let start = crate::local_hour(0).unwrap();
        let report = TrafficReport::build(store.db, start, start + 3_600_000).unwrap();
        assert_eq!(
            report.total,
            Counters {
                upload: 5,
                download: 38
            }
        );
        assert_eq!(report.hourly, vec![(start, report.total)]);
        let host = report
            .domains
            .iter()
            .find(|r| r.key == "site.test")
            .unwrap();
        assert_eq!(host.primary, "group-1");
        assert_eq!(host.targets, 2);
        let addresses = report
            .details(RankBy::Domain, "site.test", "", 0)
            .unwrap()
            .rows;
        assert_eq!(addresses.len(), 2);
        assert_eq!(addresses[0].target, "192.0.2.2:443");
        assert_eq!(addresses[0].total.download, 16);
        assert_eq!(addresses[0].rule, "b");
        let nodes = report
            .details(RankBy::Node, "node-1", "192.0.2.1", 0)
            .unwrap()
            .rows;
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].target, "site.test");
        assert_eq!(nodes[0].rule, "a");
        assert_eq!(nodes[0].total.download, 21);
        let rules = report.details(RankBy::Rule, "a", "SITE", 0).unwrap().rows;
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].node, "node-1");
        assert_eq!(rules[0].total.download, 20);
        let direct = report.details(RankBy::Rule, "", "", 0).unwrap().rows;
        assert_eq!(direct[0].target, "2001:db8::1");
        assert_eq!(direct[0].node, "direct");
    }

    #[test]
    fn hourly_totals_count_each_connection_once_under_the_outer_group() {
        let mut store = TrafficStore::open(":memory:").unwrap();
        let mut first = sample(1, "one.test", "192.0.2.1:443", "node", "rule", 10);
        let mut second = sample(2, "two.test", "192.0.2.2:443", "node", "rule", 15);

        for event in [&mut first, &mut second] {
            if let Observation::Snapshot { labels, .. } = event {
                labels.chain = vec!["node".into(), "inner".into(), "outer".into()];
                labels.groups = vec!["inner".into(), "outer".into()];
            }
        }

        let start = crate::local_hour(86_400_000).unwrap();
        store.apply("run", start, &[first.clone(), second]).unwrap();
        let delta = Observation::Delta {
            id: "1".into(),
            delta: Counters {
                upload: 0,
                download: 5,
            },
        };
        store
            .apply("run", start + 60_000, &[delta.clone(), first])
            .unwrap();
        store.apply("run", start + 3_600_000, &[delta]).unwrap();
        let count: i64 = store
            .db
            .query_row("SELECT count(*) FROM traffic_hourly", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 2);
        let active: i64 = store
            .db
            .query_row(
                "SELECT count(*) FROM connections WHERE epoch='run' AND id='1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(active, 1);

        let report = TrafficReport::build(store.db, start, start + 7_200_000).unwrap();
        assert_eq!(report.hourly[0].1.download, 30);
        assert_eq!(report.hourly[1].1.download, 5);
        assert_eq!(report.total.download, 35);
        assert_eq!(report.distribution, vec![("outer".into(), report.total)]);
        assert_eq!(report.nodes[0].total, report.total);
        assert_eq!(report.nodes[0].primary, "outer");
    }

    #[test]
    fn paging_has_stable_ties_and_search_includes_later_pages() {
        let mut store = TrafficStore::open(":memory:").unwrap();
        let observations = (0..51)
            .map(|i| {
                sample(
                    i,
                    &format!("{i:02}.test"),
                    "192.0.2.1:443",
                    "direct",
                    "",
                    100,
                )
            })
            .collect::<Vec<_>>();
        store.apply("run", 0, &observations).unwrap();
        let report =
            TrafficReport::build(store.db, crate::local_hour(0).unwrap(), 3_600_000).unwrap();
        assert_eq!(report.nodes[0].targets, 51);
        let first = report.details(RankBy::Node, "direct", "", 0).unwrap();
        assert_eq!(first.rows.len(), 50);
        assert!(first.has_more);
        let last = report.details(RankBy::Node, "direct", "", 50).unwrap();
        assert_eq!(last.rows.len(), 1);
        assert_eq!(last.rows[0].target, "50.test");
        assert!(!last.has_more);
        let search = report
            .details(RankBy::Node, "direct", "50.test", 0)
            .unwrap();
        assert_eq!(search.rows.len(), 1);
        assert!(!search.has_more);
        assert!(
            report
                .details(RankBy::Node, "direct", "%", 0)
                .unwrap()
                .rows
                .is_empty()
        );
    }
}
