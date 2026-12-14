use super::*;

impl ConnectionState {
    pub(crate) fn receive_connections(&mut self, profile: &ProfileState, view: ConnectionView) {
        self.connections_by_id
            .retain(|id, _| view.active.contains_key(id));
        self.connection_rows.clear();

        for (id, active) in view.active {
            let key = *self.connections_by_id.entry(id).or_insert_with(|| {
                let id = self.next_connection_id;
                self.next_connection_id += 1;
                id
            });

            let connection = active.connection;
            let started = Local.timestamp_millis_opt(connection.created_at).single();
            let route: Vec<_> = connection
                .chain_list
                .iter()
                .rev()
                .filter_map(|tag| group_member(tag))
                .collect();
            let group = route
                .iter()
                .find_map(|member| match member {
                    GroupMember::Group(id) => Some(profile.group_name(Some(*id)).to_owned()),
                    _ => None,
                })
                .unwrap_or_default();
            let destination = connection.destination.clone();
            let (ip, port) = destination_parts(&destination);

            self.connection_rows.push(Connection {
                id: key,

                direct: connection.outbound == "direct",
                outbound_chain: connection.chain_list.iter().rev().cloned().collect(),
                ip: ip.into(),
                port,
                network: connection.network.to_ascii_uppercase(),
                inbound: connection.inbound,
                process: connection
                    .process_info
                    .map(|process| process.process_path)
                    .unwrap_or_default(),
                started: started
                    .map(|time| time.format("%H:%M:%S").to_string())
                    .unwrap_or_default(),
                started_tick: (connection.created_at / 1000).max(0) as u64,
                rejected: false,
                upload_rate: active.latest.upload,
                download_rate: active.latest.download,
                traffic: Traffic {
                    day: started.map_or_else(today, |time| i64::from(time.num_days_from_ce())),
                    hour: started.map_or(0, |time| time.hour() as u8),
                    host: if connection.domain.is_empty() {
                        ip.into()
                    } else {
                        connection.domain.clone()
                    },
                    domain: connection.domain,
                    destination: destination.clone(),
                    node: profile.tag_name(&connection.outbound),
                    rule: connection.rule,
                    group,
                    route,
                    upload: connection.uplink_total.max(0) as u64,
                    download: connection.downlink_total.max(0) as u64,
                },
            });
        }
    }
}

fn destination_parts(destination: &str) -> (&str, u16) {
    if destination.parse::<std::net::IpAddr>().is_err()
        && let Some((host, port)) = destination.rsplit_once(':')
        && let Ok(port) = port.parse::<u16>()
    {
        return (host.trim_matches(['[', ']']), port);
    }
    (destination, 0)
}
