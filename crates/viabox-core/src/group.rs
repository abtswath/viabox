use super::{Id, LOCAL_SOURCE_ID, Node};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Serialize, Deserialize)]
pub struct Group {
    pub id: Id,
    pub name: String,
    pub icon: GroupIcon,
    pub automatic: bool,
    pub all_sources: bool,
    pub sources: Vec<Id>,
    pub nodes: Vec<Id>,
    pub groups: Vec<Id>,
    #[serde(default, with = "regex_option")]
    pub name_pattern: Option<Regex>,
    #[serde(default, with = "regex_option")]
    pub exclude_pattern: Option<Regex>,
    pub selected: Option<GroupMember>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroupIcon {
    #[default]
    Auto,
    Layers,
    Gauge,
    Globe,
    Zap,
    Monitor,
    Star,
    Shield,
    Gamepad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GroupMember {
    Node(Id),
    Group(Id),
}

impl GroupMember {
    pub fn node<'a>(self, nodes: &'a [Node], groups: &[Group]) -> Option<&'a Node> {
        self.resolve(nodes, groups, &mut HashSet::new())
    }

    fn resolve<'a>(
        self,
        nodes: &'a [Node],
        groups: &[Group],
        visited: &mut HashSet<Id>,
    ) -> Option<&'a Node> {
        match self {
            Self::Node(id) => nodes.iter().find(|node| node.id == id),
            Self::Group(id) => {
                let group = groups.iter().find(|group| group.id == id)?;
                if !visited.insert(id) {
                    return None;
                }
                let result = group
                    .choose(nodes, groups, visited)
                    .and_then(|member| member.resolve(nodes, groups, visited));
                visited.remove(&id);
                result
            }
        }
    }
}

impl Group {
    pub fn members<'a>(&self, nodes: &'a [Node]) -> Vec<&'a Node> {
        nodes
            .iter()
            .filter(|node| {
                self.nodes.contains(&node.id)
                    || ((self.all_sources
                        || self
                            .sources
                            .contains(&node.source.unwrap_or(LOCAL_SOURCE_ID)))
                        && self
                            .name_pattern
                            .as_ref()
                            .is_none_or(|pattern| pattern.is_match(&node.name))
                        && !self
                            .exclude_pattern
                            .as_ref()
                            .is_some_and(|pattern| pattern.is_match(&node.name)))
            })
            .collect()
    }

    pub fn choices(&self, nodes: &[Node]) -> Vec<GroupMember> {
        self.groups
            .iter()
            .copied()
            .map(GroupMember::Group)
            .chain(
                self.members(nodes)
                    .into_iter()
                    .map(|node| GroupMember::Node(node.id)),
            )
            .collect()
    }

    pub fn current_member(&self, nodes: &[Node], groups: &[Group]) -> Option<GroupMember> {
        self.choose(nodes, groups, &mut HashSet::from([self.id]))
    }

    fn choose(
        &self,
        nodes: &[Node],
        groups: &[Group],
        visited: &mut HashSet<Id>,
    ) -> Option<GroupMember> {
        let members = self.choices(nodes);
        if self.automatic {
            return members
                .iter()
                .copied()
                .filter_map(|member| Some((member, member.resolve(nodes, groups, visited)?.delay?)))
                .min_by_key(|&(_, delay)| delay)
                .map(|(member, _)| member)
                .or_else(|| members.first().copied());
        }

        self.selected
            .filter(|member| members.contains(member))
            .or_else(|| members.first().copied())
    }

    pub fn current<'a>(&self, nodes: &'a [Node], groups: &[Group]) -> Option<&'a Node> {
        let mut visited = HashSet::from([self.id]);
        self.choose(nodes, groups, &mut visited)?
            .resolve(nodes, groups, &mut visited)
    }

    pub fn reaches(&self, id: Id, groups: &[Group]) -> bool {
        let mut pending = self.groups.clone();
        let mut visited = HashSet::new();
        while let Some(group_id) = pending.pop() {
            if group_id == id {
                return true;
            }
            if visited.insert(group_id)
                && let Some(group) = groups.iter().find(|group| group.id == group_id)
            {
                pending.extend(&group.groups);
            }
        }
        false
    }
}

mod regex_option {
    use regex::Regex;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(
        value: &Option<Regex>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.as_ref().map(Regex::as_str).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Regex>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|pattern| Regex::new(&pattern).map_err(serde::de::Error::custom))
            .transpose()
    }
}

use crate::{EditError, Outbound, Profile, Reference};
impl Profile {
    pub fn save_group(&mut self, id: Option<Id>, mut group: Group) -> Result<Id, EditError> {
        if group.name.trim().is_empty() {
            return Err(EditError::Key("session.name_required"));
        }
        if self
            .groups
            .iter()
            .any(|item| Some(item.id) != id && item.name == group.name)
        {
            return Err(EditError::Key("session.duplicate"));
        }

        if group.sources.iter().any(|id| {
            *id != LOCAL_SOURCE_ID && !self.subscriptions.iter().any(|source| source.id == *id)
        }) || group
            .nodes
            .iter()
            .any(|id| !self.nodes().iter().any(|node| node.id == *id))
        {
            return Err(EditError::Key("session.source_removed"));
        }

        for member in &group.groups {
            let child = self
                .groups
                .iter()
                .find(|item| item.id == *member)
                .ok_or(EditError::Key("session.group_removed"))?;
            if id.is_some_and(|id| id == *member || child.reaches(id, &self.groups)) {
                return Err(EditError::Cycle(child.name.clone()));
            }
        }

        let id = if let Some(id) = id {
            let nodes = self.nodes();
            let previous = self
                .groups
                .iter_mut()
                .find(|item| item.id == id)
                .ok_or(EditError::Key("session.deleted"))?;
            group.id = id;
            group.selected = previous
                .selected
                .filter(|member| group.choices(&nodes).contains(member));
            *previous = group;
            id
        } else {
            let id = self
                .allocate_id()
                .map_err(|_| EditError::Key("session.deleted"))?;
            group.id = id;
            self.groups.push(group);
            id
        };

        Ok(id)
    }

    pub fn delete_group(&mut self, id: Id) -> Result<(), EditError> {
        let target = Outbound::Group(id);
        let mut references = Vec::new();
        if self.fallback == target {
            references.push(Reference::Fallback);
        }
        if self.global_group == Some(id) {
            references.push(Reference::Global);
        }

        references.extend(
            self.rules
                .iter()
                .filter(|rule| rule.dns_server.is_none() && rule.target == target)
                .map(|rule| Reference::Rule(rule.name.clone())),
        );
        references.extend(
            self.groups
                .iter()
                .filter(|group| group.groups.contains(&id))
                .map(|group| Reference::Group(group.name.clone())),
        );

        if !references.is_empty() {
            return Err(EditError::Referenced(references));
        }
        self.groups.retain(|group| group.id != id);

        Ok(())
    }

    pub fn set_fallback(&mut self, target: Outbound) -> Result<(), EditError> {
        match target {
            Outbound::Direct => {}
            Outbound::Group(id) if self.groups.iter().any(|group| group.id == id) => {}
            _ => return Err(EditError::Key("session.select_group")),
        }
        self.fallback = target;

        Ok(())
    }
}
