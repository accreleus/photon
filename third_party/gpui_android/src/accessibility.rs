#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use crate::reader_cursor::{KeyUse, ReaderCursor};
use accesskit::{Action, ActionRequest, Node, NodeId, TreeId, TreeUpdate};
use gpui::A11yCallbacks;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
};

#[derive(Default)]
struct AccessibilityTree {
    nodes: HashMap<NodeId, Node>,
    root: Option<NodeId>,
    focus: Option<NodeId>,
}

fn encode_node_id(id: NodeId) -> String {
    format!("{:016x}", id.0)
}

impl AccessibilityTree {
    fn apply(&mut self, update: TreeUpdate) {
        if update.tree_id != TreeId::ROOT {
            return;
        }
        if let Some(tree) = update.tree {
            self.root = Some(tree.root);
        }
        self.focus = Some(update.focus);
        self.nodes.extend(update.nodes);
        self.retain_reachable_nodes();
    }

    /// Tree updates are incremental, so removed nodes are absent from an
    /// update. Prune nodes no longer reachable from the current root after
    /// applying the update rather than retaining stale accessibility objects
    /// forever.
    fn retain_reachable_nodes(&mut self) {
        let Some(root) = self.root else {
            return;
        };

        let mut reachable = HashSet::new();
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            if !reachable.insert(id) {
                continue;
            }
            if let Some(node) = self.nodes.get(&id) {
                pending.extend(node.children().iter().copied());
            }
        }
        self.nodes.retain(|id, _| reachable.contains(id));
    }

    /// What has the focus, if it is something to press and no text field.
    fn focused_button(&self) -> Option<NodeId> {
        self.focus.filter(|focus| {
            self.nodes.get(focus).is_some_and(|node| {
                let role = format!("{:?}", node.role());
                node.supports_action(Action::Click)
                    && node.supports_action(Action::Focus)
                    && !crate::text_input::node_text(&role, node.value()).editable
            })
        })
    }

    fn snapshot(&self) -> String {
        let nodes: Vec<Value> = self
            .nodes
            .iter()
            .map(|(id, node)| {
                let bounds = node
                    .bounds()
                    .map(|bounds| json!([bounds.x0, bounds.y0, bounds.x1, bounds.y1]));
                let role = format!("{:?}", node.role());
                let text = crate::text_input::node_text(&role, node.value());
                json!({
                    "id": encode_node_id(*id),
                    "role": role,
                    "label": node.label(),
                    "value": text.value,
                    "editable": text.editable,
                    "password": text.password,
                    "description": node.description(),
                    "disabled": node.is_disabled(),
                    "bounds": bounds,
                    "children": node.children().iter().map(|child| encode_node_id(*child)).collect::<Vec<_>>(),
                    "click": node.supports_action(Action::Click),
                    "focus": node.supports_action(Action::Focus),
                    "increment": node.supports_action(Action::Increment),
                    "decrement": node.supports_action(Action::Decrement),
                })
            })
            .collect();
        json!({
            "root": self.root.map(encode_node_id),
            "focus": self.focus.map(encode_node_id),
            "nodes": nodes,
        })
        .to_string()
    }
}

#[derive(Default)]
struct AccessibilityState {
    tree: AccessibilityTree,
    callbacks: Option<A11yCallbacks>,
    reader: ReaderCursor,
}

static STATE: OnceLock<Mutex<AccessibilityState>> = OnceLock::new();

fn state() -> &'static Mutex<AccessibilityState> {
    STATE.get_or_init(|| Mutex::new(AccessibilityState::default()))
}

pub(crate) fn init(callbacks: A11yCallbacks) {
    let initial = (callbacks.activation)();
    let mut state = state().lock();
    state.callbacks = Some(callbacks);
    if let Some(update) = initial {
        state.tree.apply(update);
    }
}

pub(crate) fn update(update: TreeUpdate) {
    state().lock().tree.apply(update);
    #[cfg(target_os = "android")]
    crate::android::jni::notify_accessibility_changed();
}

pub(crate) fn snapshot() -> String {
    state().lock().tree.snapshot()
}

/// The window lost the focus, or a keyboard is gone.
pub(crate) fn keys_left() {
    state().lock().reader.keys_left();
}

/// Whether a key of a keyboard goes on to the app ([`crate::reader_cursor`]). `false`: it is taken.
pub(crate) fn passes_key(code: i32, down: bool, repeat: bool) -> bool {
    let key_use = {
        let mut state = state().lock();
        let button = state.tree.focused_button().map(|id| id.0);
        state.reader.key(code, down, repeat, button)
    };
    #[cfg(target_os = "android")]
    if key_use == KeyUse::CallsReader {
        crate::android::jni::call_reader_to_focus();
    }
    key_use == KeyUse::App
}

/// The codes are those of `GpuiAccessibilityProvider`.
pub(crate) fn perform_action(node_id: u64, action_code: i32) -> bool {
    let action = match action_code {
        1 => Action::Click,
        2 => Action::Focus,
        3 => Action::Increment,
        4 => Action::Decrement,
        // The reader's cursor came; it left; the reader was turned off; on.
        5 => {
            let mut state = state().lock();
            let focusable = state
                .tree
                .nodes
                .get(&NodeId(node_id))
                .is_some_and(|node| node.supports_action(Action::Focus));
            state.reader.came_to(node_id);
            if !focusable {
                return true;
            }
            Action::Focus
        }
        6 => {
            state().lock().reader.left();
            return true;
        }
        7 => {
            state().lock().reader.off();
            return true;
        }
        8 => {
            state().lock().reader.on();
            return true;
        }
        _ => return false,
    };
    let callbacks = state().lock().callbacks.take();
    let Some(callbacks) = callbacks else {
        return false;
    };
    // GPUI queues the action for its own thread. What was typed before it goes
    // first there too.
    #[cfg(target_os = "android")]
    crate::android::jni::deliver_text_soon();
    (callbacks.action)(ActionRequest {
        action,
        target_tree: TreeId::ROOT,
        target_node: NodeId(node_id),
        data: None,
    });
    let mut state = state().lock();
    if state.callbacks.is_none() {
        state.callbacks = Some(callbacks);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use accesskit::{Node, Rect, Role, TreeInfo};

    #[test]
    fn a_password_field_is_marked_and_its_value_masked() {
        let password_id = NodeId(1);
        let email_id = NodeId(2);
        let mut password = Node::new(Role::PasswordInput);
        password.set_value("s\u{eb}cret");
        password.set_children(vec![email_id]);
        let mut email = Node::new(Role::EmailInput);
        email.set_value("player@example.com");

        let mut tree = AccessibilityTree::default();
        tree.apply(TreeUpdate {
            nodes: vec![(password_id, password), (email_id, email)],
            tree: Some(TreeInfo::new(password_id)),
            tree_id: TreeId::ROOT,
            focus: password_id,
        });
        let text = tree.snapshot();
        assert!(!text.contains("cret"));
        let snapshot: Value = serde_json::from_str(&text).unwrap();
        let node = |id| {
            snapshot["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["id"] == encode_node_id(id))
                .unwrap()
        };
        assert_eq!(node(password_id)["password"], true);
        assert_eq!(node(password_id)["value"], "\u{2022}".repeat(6));
        assert_eq!(node(password_id)["editable"], true);
        assert_eq!(node(email_id)["password"], false);
        assert_eq!(node(email_id)["editable"], true);
        assert_eq!(node(email_id)["value"], "player@example.com");
    }

    #[test]
    fn snapshot_contains_gpui_nodes_actions_and_bounds() {
        let root_id = NodeId(1);
        let button_id = NodeId(2);
        let mut root = Node::new(Role::Window);
        root.set_children(vec![button_id]);
        let mut button = Node::new(Role::Button);
        button.set_label("Play");
        button.set_bounds(Rect::new(10.0, 20.0, 110.0, 70.0));
        button.add_action(Action::Click);

        let mut tree = AccessibilityTree::default();
        tree.apply(TreeUpdate {
            nodes: vec![(root_id, root), (button_id, button)],
            tree: Some(TreeInfo::new(root_id)),
            tree_id: TreeId::ROOT,
            focus: button_id,
        });
        let snapshot: Value = serde_json::from_str(&tree.snapshot()).unwrap();

        assert_eq!(snapshot["root"], "0000000000000001");
        assert_eq!(snapshot["focus"], "0000000000000002");
        let button = snapshot["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == "0000000000000002")
            .unwrap();
        assert_eq!(button["label"], "Play");
        assert_eq!(button["bounds"], json!([10.0, 20.0, 110.0, 70.0]));
        assert_eq!(button["click"], true);
    }

    #[test]
    fn a_button_is_pressable_and_a_field_or_the_picture_is_not() {
        let [root_id, end_id, field_id, picture_id] = [1, 2, 3, 4].map(NodeId);
        let mut root = Node::new(Role::Window);
        root.set_children(vec![end_id, field_id, picture_id]);
        let node = |role, actions: &[Action]| {
            let mut node = Node::new(role);
            for action in actions {
                node.add_action(*action);
            }
            node
        };
        let mut tree = AccessibilityTree::default();
        tree.apply(TreeUpdate {
            nodes: vec![
                (root_id, root),
                (end_id, node(Role::Button, &[Action::Focus, Action::Click])),
                (
                    field_id,
                    node(Role::TextInput, &[Action::Focus, Action::Click]),
                ),
                (picture_id, node(Role::Video, &[Action::Focus])),
            ],
            tree: Some(TreeInfo::new(root_id)),
            tree_id: TreeId::ROOT,
            focus: end_id,
        });
        assert_eq!(tree.focused_button(), Some(end_id));
        for id in [root_id, field_id, picture_id] {
            tree.focus = Some(id);
            assert_eq!(tree.focused_button(), None);
        }
    }

    #[test]
    fn snapshot_drops_nodes_disconnected_by_an_incremental_update() {
        let root_id = NodeId(1);
        let removed_id = NodeId(2);
        let retained_id = NodeId(3);

        let mut root = Node::new(Role::Window);
        root.set_children(vec![removed_id]);
        let mut tree = AccessibilityTree::default();
        tree.apply(TreeUpdate {
            nodes: vec![(root_id, root), (removed_id, Node::new(Role::Button))],
            tree: Some(TreeInfo::new(root_id)),
            tree_id: TreeId::ROOT,
            focus: removed_id,
        });

        let mut updated_root = Node::new(Role::Window);
        updated_root.set_children(vec![retained_id]);
        tree.apply(TreeUpdate {
            nodes: vec![
                (root_id, updated_root),
                (retained_id, Node::new(Role::Button)),
            ],
            tree: None,
            tree_id: TreeId::ROOT,
            focus: retained_id,
        });

        let snapshot: Value = serde_json::from_str(&tree.snapshot()).unwrap();
        let node_ids = snapshot["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|node| node["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>();
        assert_eq!(node_ids.len(), 2);
        assert!(node_ids.contains(&encode_node_id(root_id)));
        assert!(node_ids.contains(&encode_node_id(retained_id)));
        assert!(!node_ids.contains(&encode_node_id(removed_id)));
    }

    #[test]
    fn snapshot_preserves_full_width_node_ids_and_click_actions() {
        let root_id = NodeId(0x8000_0000_0000_0001);
        let cell_id = NodeId(u64::MAX - 1);
        let mut root = Node::new(Role::Window);
        root.set_children(vec![cell_id]);
        let mut cell = Node::new(Role::GridCell);
        cell.set_label("Row 1, column 1");
        cell.set_bounds(Rect::new(20.0, 30.0, 50.0, 60.0));
        cell.add_action(Action::Click);

        let mut tree = AccessibilityTree::default();
        tree.apply(TreeUpdate {
            nodes: vec![(root_id, root), (cell_id, cell)],
            tree: Some(TreeInfo::new(root_id)),
            tree_id: TreeId::ROOT,
            focus: cell_id,
        });
        let snapshot: Value = serde_json::from_str(&tree.snapshot()).unwrap();
        let nodes = snapshot["nodes"].as_array().unwrap();
        let cell = nodes
            .iter()
            .find(|node| node["id"] == encode_node_id(cell_id))
            .expect("cell node survives unsigned ID serialization");
        let root = nodes
            .iter()
            .find(|node| node["id"] == encode_node_id(root_id))
            .expect("root node survives unsigned ID serialization");

        assert_eq!(snapshot["root"], "8000000000000001");
        assert_eq!(snapshot["focus"], "fffffffffffffffe");
        assert_eq!(cell["label"], "Row 1, column 1");
        assert_eq!(cell["bounds"], json!([20.0, 30.0, 50.0, 60.0]));
        assert_eq!(cell["click"], true);
        assert_eq!(root["children"][0], encode_node_id(cell_id));
    }
}
