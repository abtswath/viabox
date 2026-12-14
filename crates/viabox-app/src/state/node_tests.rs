use super::*;

#[derive(Default)]
pub struct NodeTestState {
    pub delays: HashMap<Id, u32>,
    pub node_download_speeds: HashMap<Id, u64>,
    pub node_tests: HashMap<Id, String>,
    running_tests: HashSet<(NodeTest, Id)>,
    pub node_test_at: HashMap<Id, i64>,
}

impl NodeTestState {
    pub fn delay(&self, node: &Node) -> Option<u32> {
        self.delays.get(&node.id).copied()
    }

    pub fn testing(&self, test: NodeTest, ids: &[Id]) -> bool {
        ids.iter()
            .any(|id| self.running_tests.contains(&(test, *id)))
    }

    pub fn begin_node_test(&mut self, test: NodeTest, ids: &[Id]) -> bool {
        if ids.is_empty() || self.testing(test, ids) {
            return false;
        }
        self.running_tests.extend(ids.iter().map(|id| (test, *id)));
        true
    }

    pub fn finish_node_test(&mut self, test: NodeTest, ids: &[Id]) {
        for id in ids {
            self.running_tests.remove(&(test, *id));
        }
    }

    pub(crate) fn receive_outbounds(&mut self, outbounds: OutboundList, nodes: &[Node]) {
        let items: HashMap<_, _> = outbounds
            .outbounds
            .into_iter()
            .filter_map(|item| match group_member(&item.tag) {
                Some(GroupMember::Node(id)) => Some((id, item)),
                _ => None,
            })
            .collect();

        for node in nodes {
            if let Some(item) = items.get(&node.id)
                && item.url_test_time > self.node_test_at.get(&node.id).copied().unwrap_or(0)
                && let Some(time) = Local.timestamp_opt(item.url_test_time, 0).single()
            {
                self.delays
                    .insert(node.id, item.url_test_delay.max(0) as u32);
                self.node_test_at.insert(node.id, item.url_test_time);
                self.node_tests
                    .insert(node.id, time.format("%H:%M:%S").to_string());
            }
        }
    }
}
