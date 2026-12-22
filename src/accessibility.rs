use accesskit::{
    Action, ActionHandler, ActionRequest, ActivationHandler, DeactivationHandler, Node, NodeId,
    Role, Tree, TreeUpdate,
};
use std::sync::{Arc, Mutex};
use winit::event_loop::EventLoopProxy;

const ROOT_ID: u64 = 1;
const TAB_LIST_ID: u64 = 2;
const TERMINAL_GROUP_ID: u64 = 3;
const TAB_ID_BASE: u64 = 10;
const PANE_ID_BASE: u64 = 1_000;

pub struct AccessiblePane {
    pub name: String,
    pub text: String,
}

pub struct AccessibleTab {
    pub name: String,
    pub panes: Vec<AccessiblePane>,
}

pub fn build_tree(
    tabs: &[AccessibleTab],
    active_tab: usize,
    active_right_pane: bool,
) -> TreeUpdate {
    let root_id = NodeId::from(ROOT_ID);
    let tab_list_id = NodeId::from(TAB_LIST_ID);
    let terminal_group_id = NodeId::from(TERMINAL_GROUP_ID);
    let active_tab_index = active_tab.min(tabs.len().saturating_sub(1));
    let mut nodes = Vec::new();
    let tab_ids = tabs
        .iter()
        .enumerate()
        .map(|(index, tab)| {
            let id = NodeId::from(TAB_ID_BASE + index as u64);
            let mut node = Node::new(Role::Tab);
            node.set_label(tab.name.clone());
            node.set_selected(index == active_tab_index);
            node.add_action(Action::Click);
            nodes.push((id, node));
            id
        })
        .collect::<Vec<_>>();
    let panes = tabs.get(active_tab_index).map_or(&[][..], |tab| &tab.panes);
    let pane_ids = panes
        .iter()
        .enumerate()
        .map(|(index, pane)| {
            let id = NodeId::from(PANE_ID_BASE + active_tab_index as u64 * 2 + index as u64);
            let mut node = Node::new(Role::TextInput);
            node.set_label(pane.name.clone());
            node.set_value(pane.text.clone());
            node.set_read_only();
            nodes.push((id, node));
            id
        })
        .collect::<Vec<_>>();

    let mut root = Node::new(Role::Window);
    root.set_label("RusmuX terminal");
    root.set_children(vec![tab_list_id, terminal_group_id]);
    nodes.push((root_id, root));

    let mut tab_list = Node::new(Role::TabList);
    tab_list.set_label("Terminal tabs");
    tab_list.set_children(tab_ids);
    nodes.push((tab_list_id, tab_list));

    let mut terminal_group = Node::new(Role::Group);
    terminal_group.set_label("Active terminal");
    terminal_group.set_children(pane_ids.clone());
    nodes.push((terminal_group_id, terminal_group));

    let focus = if active_right_pane && pane_ids.len() > 1 {
        pane_ids[1]
    } else {
        pane_ids.first().copied().unwrap_or(root_id)
    };
    TreeUpdate {
        nodes,
        tree: Some(Tree::new(root_id)),
        focus,
    }
}

pub struct TreeActivationHandler(pub Arc<Mutex<TreeUpdate>>);

impl ActivationHandler for TreeActivationHandler {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        Some(
            self.0
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone(),
        )
    }
}

pub struct TabActionHandler {
    pub proxy: EventLoopProxy<()>,
    pub pending_tab: Arc<Mutex<Option<usize>>>,
}

impl ActionHandler for TabActionHandler {
    fn do_action(&mut self, request: ActionRequest) {
        if request.action != Action::Click {
            return;
        }
        let Some(index) = request.target.0.checked_sub(TAB_ID_BASE) else {
            return;
        };
        if index >= super::MAX_TERMINAL_TABS as u64 {
            return;
        }
        *self
            .pending_tab
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(index as usize);
        if let Err(error) = self.proxy.send_event(()) {
            eprintln!("rusmux: could not dispatch screen-reader tab action: {error}");
        }
    }
}

impl DeactivationHandler for TabActionHandler {
    fn deactivate_accessibility(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::{AccessiblePane, AccessibleTab, build_tree};
    use accesskit::{Action, NodeId, Role};

    #[test]
    fn tree_exposes_tab_names_and_read_only_active_panes() {
        let tree = build_tree(
            &[
                AccessibleTab {
                    name: "Build".into(),
                    panes: vec![
                        AccessiblePane {
                            name: "Shell".into(),
                            text: "cargo test".into(),
                        },
                        AccessiblePane {
                            name: "Logs".into(),
                            text: "all tests passed".into(),
                        },
                    ],
                },
                AccessibleTab {
                    name: "Deploy".into(),
                    panes: vec![AccessiblePane {
                        name: "Shell".into(),
                        text: "git status".into(),
                    }],
                },
            ],
            0,
            true,
        );

        assert_eq!(tree.focus, NodeId::from(1_001));
        assert!(tree.nodes.iter().any(|(_, node)| {
            node.role() == Role::TextInput && node.value() == Some("all tests passed")
        }));
        assert!(
            tree.nodes
                .iter()
                .any(|(_, node)| { node.role() == Role::Tab && node.label() == Some("Deploy") })
        );
        assert!(tree.nodes.iter().any(|(_, node)| {
            node.role() == Role::Tab
                && node.label() == Some("Build")
                && node.is_selected() == Some(true)
        }));
        assert!(
            tree.nodes.iter().any(|(_, node)| {
                node.role() == Role::Tab && node.supports_action(Action::Click)
            })
        );
    }
}
