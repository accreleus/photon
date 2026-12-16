//! What an action is (#13, L1): its [`Role`], [`Tone`], target and labels, from the registry
//! `core/build.rs` generates out of `design/semantics.json`. A shell names an action by its
//! [`ActionId`] and reads everything else here; how a role looks is the shell kit's business.
//! A view never picks a role: it comes from the action. Plain data, no I/O (wasm-clean).

/// What pressing an action does to what the person has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// Nothing is lost.
    Neutral,
    /// Ends, removes or revokes something: the danger colour wherever it is drawn.
    Destructive,
}

/// How prominent an action is among its neighbours.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tone {
    /// The group's one main action.
    Primary,
    /// Any other.
    Secondary,
}

/// What an action acts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetKind {
    /// What is on screen.
    None,
    /// One device row.
    Device,
    /// One saved server row.
    Server,
}

/// One action of the registry. Its fields are private: the registry is the only place an action's
/// role, tone and words are set.
#[derive(Debug, PartialEq, Eq)]
pub struct ActionSpec {
    id: ActionId,
    role: Role,
    tone: Tone,
    target: TargetKind,
    confirm: bool,
    labels: &'static [(LabelContext, &'static str)],
}

impl ActionSpec {
    pub const fn id(&self) -> ActionId {
        self.id
    }

    pub const fn role(&self) -> Role {
        self.role
    }

    pub const fn tone(&self) -> Tone {
        self.tone
    }

    pub const fn target(&self) -> TargetKind {
        self.target
    }

    /// Whether the action asks before it acts (a confirm dialog).
    pub const fn confirm(&self) -> bool {
        self.confirm
    }

    /// Its words.
    pub fn label(&self) -> &'static str {
        self.label_in(LabelContext::Default)
    }

    /// Its words in `context`, or its default words when it has none for it. A `{this}` in them
    /// stands for the device's noun ("this Mac"), which the shell fills in.
    pub fn label_in(&self, context: LabelContext) -> &'static str {
        self.labels
            .iter()
            .find(|(at, _)| *at == context)
            .or_else(|| {
                self.labels
                    .iter()
                    .find(|(at, _)| *at == LabelContext::Default)
            })
            .map_or("", |(_, label)| label)
    }

    /// Every label the action has, its default first-listed or not.
    pub fn labels(&self) -> impl Iterator<Item = &'static str> {
        self.labels.iter().map(|(_, label)| *label)
    }
}

impl ActionId {
    /// Its spec in the registry.
    pub const fn spec(self) -> &'static ActionSpec {
        spec(self)
    }
}

impl serde::Serialize for ActionId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl std::fmt::Display for ActionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

include!(concat!(env!("OUT_DIR"), "/ui_registry.rs"));

#[cfg(test)]
mod tests {
    use super::*;

    /// Decision 1 (#13): End session is destructive and asks nothing more than a press.
    #[test]
    fn session_end_is_destructive_at_one_press() {
        let end = ActionId::SessionEnd.spec();
        assert_eq!(end.role(), Role::Destructive);
        assert!(!end.confirm());
        assert_eq!(end.label(), "End session");
    }

    /// Decisions 3 to 5: Sign out red; My sessions' End red and confirmed; the loader's Cancel
    /// not red.
    #[test]
    fn the_owner_decisions_hold() {
        assert_eq!(ActionId::AccountSignOut.spec().role(), Role::Destructive);
        let end = ActionId::AccountSessionEnd.spec();
        assert_eq!(end.role(), Role::Destructive);
        assert!(end.confirm());
        assert_eq!(ActionId::LaunchCancel.spec().role(), Role::Neutral);
    }

    /// The action table of #13, role by role.
    #[test]
    fn the_action_table_is_the_registry() {
        let destructive = [
            ActionId::SessionEnd,
            ActionId::AccountSignOut,
            ActionId::AccountSessionEnd,
            ActionId::DeviceRevoke,
            ActionId::ServerRemove,
        ];
        for &id in ActionId::ALL {
            let want = if destructive.contains(&id) {
                Role::Destructive
            } else {
                Role::Neutral
            };
            assert_eq!(id.spec().role(), want, "{id}");
            assert_eq!(id.spec().id(), id);
            assert!(!id.spec().label().is_empty(), "{id} has words");
        }
        assert_eq!(ActionId::ALL.len(), 11);
        assert_eq!(ActionId::DeviceRevoke.spec().target(), TargetKind::Device);
        assert_eq!(ActionId::ServerRemove.spec().target(), TargetKind::Server);
    }

    #[test]
    fn retry_words_follow_their_context() {
        let retry = ActionId::LaunchRetry.spec();
        assert_eq!(retry.label(), "Try again");
        assert_eq!(retry.label_in(LabelContext::Relaunch), "Launch again");
        // A context the action has no words for falls back to its default.
        assert_eq!(retry.label_in(LabelContext::Pending), "Try again");
    }

    #[test]
    fn an_action_serialises_as_its_registry_id() {
        assert_eq!(
            serde_json::to_string(&ActionId::SessionLeaveCard).unwrap(),
            "\"session.leave_card\""
        );
    }
}
