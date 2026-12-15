use super::*;

pub struct ProfileState {
    pub saved: Arc<Profile>,
    pub profile: Arc<Profile>,
    pub edit: u64,
    pub acknowledged: u64,
    pub save_failed: bool,
    pub pending_apply: bool,
    pub core_dir: PathBuf,

    pub nodes: Vec<Node>,

    pub(crate) engine_epoch: Option<String>,
    pub(crate) applying_changes: bool,
    pub(crate) tun_changing: bool,
    #[cfg(target_os = "linux")]
    pub(crate) tun_authorized: Option<bool>,
    pub engine_status: EngineStatus,
    pub proxy: bool,
    pub(crate) runtime_groups: HashMap<Id, GroupMember>,
}

impl std::ops::Deref for ProfileState {
    type Target = Profile;
    fn deref(&self) -> &Profile {
        &self.profile
    }
}

impl std::ops::DerefMut for ProfileState {
    fn deref_mut(&mut self) -> &mut Profile {
        Arc::make_mut(&mut self.profile)
    }
}

impl ProfileState {
    pub fn new(profile: Arc<Profile>, core_dir: PathBuf) -> Self {
        let nodes = profile.nodes();
        Self {
            saved: profile.clone(),
            profile,
            core_dir,
            nodes,

            edit: 0,
            acknowledged: 0,
            save_failed: false,
            pending_apply: false,
            engine_status: EngineStatus::Starting,
            engine_epoch: None,
            applying_changes: false,
            tun_changing: false,
            #[cfg(target_os = "linux")]
            tun_authorized: None,
            proxy: false,
            runtime_groups: Default::default(),
        }
    }

    pub fn accept(&mut self, profile: Arc<Profile>, edit: u64) {
        self.acknowledged = self.acknowledged.max(edit);

        if self.acknowledged == self.edit {
            self.profile = profile.clone();
            self.save_failed = false;
        } else {
            Arc::make_mut(&mut self.profile).rebase(&self.saved, &profile);
        }

        self.saved = profile;
        self.refresh_nodes();
    }

    pub(super) fn refresh_nodes(&mut self) {
        self.nodes = self.profile.nodes();
    }

    pub(crate) fn active_member(&self, group: &core::Group) -> Option<GroupMember> {
        self.runtime_groups
            .get(&group.id)
            .copied()
            .or_else(|| group.current_member(&self.nodes, &self.groups))
    }

    pub(crate) fn group_node(&self, id: Id) -> Option<&core::Node> {
        self.member_node(GroupMember::Group(id))
    }

    pub(crate) fn member_node(&self, mut member: GroupMember) -> Option<&core::Node> {
        let mut visited = HashSet::new();

        while let GroupMember::Group(id) = member {
            if !visited.insert(id) {
                return None;
            }
            let group = self.groups.iter().find(|group| group.id == id)?;
            member = self.active_member(group)?;
        }

        member.node(&self.nodes, &self.groups)
    }

    pub fn source_name(&self, id: Option<Id>) -> &str {
        self.subscriptions
            .iter()
            .find(|source| Some(source.id) == id)
            .map_or(tr("nodes.local"), SubscriptionSource::display_name)
    }

    pub fn group_name(&self, id: Option<Id>) -> &str {
        self.groups
            .iter()
            .find(|group| Some(group.id) == id)
            .map_or(tr("tray.direct"), |group| group.name.as_str())
    }

    pub fn outbound_name(&self, target: Outbound) -> &str {
        match target {
            Outbound::Direct => tr("tray.direct"),
            Outbound::Block => tr("session.block"),
            Outbound::Group(id) => self.group_name(Some(id)),
            Outbound::Node(id) => self
                .nodes
                .iter()
                .find(|node| node.id == id)
                .map_or(tr("nodes.deleted"), |node| node.name.as_str()),
        }
    }

    pub fn save_group(&mut self, id: Option<Id>, group: Group) -> Result<Id, String> {
        Arc::make_mut(&mut self.profile)
            .save_group(id, group)
            .map_err(crate::error::edit_message)
    }

    pub fn delete_group(&mut self, id: Id) -> Result<(), String> {
        Arc::make_mut(&mut self.profile)
            .delete_group(id)
            .map_err(crate::error::edit_message)
    }

    pub fn set_fallback(&mut self, target: Outbound) -> Result<(), String> {
        Arc::make_mut(&mut self.profile)
            .set_fallback(target)
            .map_err(crate::error::edit_message)
    }

    pub fn is_running(&self) -> bool {
        matches!(self.engine_status, EngineStatus::Running)
    }

    pub fn effective_fallback(&self) -> Outbound {
        match self.mode {
            OutboundMode::Direct => Outbound::Direct,
            OutboundMode::Global => self.global_group.map_or(self.fallback, Outbound::Group),
            OutboundMode::Rule => self.fallback,
        }
    }

    pub(crate) fn tag_name(&self, tag: &str) -> String {
        match group_member(tag) {
            Some(GroupMember::Node(id)) => self.outbound_name(Outbound::Node(id)).into(),
            Some(GroupMember::Group(id)) => self.group_name(Some(id)).into(),
            None if tag == "direct" => tr("tray.direct").into(),
            None => tag.into(),
        }
    }
}
