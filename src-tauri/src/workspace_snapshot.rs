use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const MAX_TABS: usize = 12;
const MAX_NODES: usize = 2 * MAX_TABS - 1;

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct WorkspaceSnapshot {
    version: u8,
    active_id: u64,
    items: Vec<Workspace>,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Workspace {
    id: u64,
    name: Option<String>,
    active_tab_id: Option<u64>,
    tabs: Vec<Tab>,
    panes: Layout,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Tab {
    id: u64,
    kind: TabKind,
    host: String,
    custom_title: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum TabKind {
    Ssh,
    Local,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    root: Node,
    active: u64,
    maximized: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Node {
    Pane {
        id: u64,
        #[serde(rename = "tabId")]
        tab_id: Option<u64>,
    },
    Split {
        id: u64,
        axis: Axis,
        ratio: f64,
        first: Box<Node>,
        second: Box<Node>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Axis {
    X,
    Y,
}

fn valid_id(id: u64) -> bool {
    (1..(1 << 53) - 1).contains(&id)
}

fn valid_label(text: &str) -> bool {
    !text.trim().is_empty() && text.encode_utf16().count() <= 64
}

#[derive(Default)]
struct PaneValidation {
    nodes: BTreeSet<u64>,
    claimed: BTreeSet<u64>,
    active: Option<Option<u64>>,
}

impl PaneValidation {
    fn visit(&mut self, node: &Node, tabs: &BTreeSet<u64>, active_id: u64) -> bool {
        let id = match node {
            Node::Pane { id, .. } | Node::Split { id, .. } => *id,
        };
        if !(1..=1 << 31).contains(&id) || self.nodes.len() >= MAX_NODES || !self.nodes.insert(id) {
            return false;
        }
        match node {
            Node::Pane { tab_id, .. } => {
                if id == active_id {
                    self.active = Some(*tab_id);
                }
                tab_id.is_none_or(|tab| tabs.contains(&tab) && self.claimed.insert(tab))
            }
            Node::Split {
                ratio,
                first,
                second,
                ..
            } => {
                (0.15..=0.85).contains(ratio)
                    && self.visit(first, tabs, active_id)
                    && self.visit(second, tabs, active_id)
            }
        }
    }
}

impl WorkspaceSnapshot {
    pub(crate) fn names(&self) -> impl Iterator<Item = Option<&str>> {
        self.items.iter().map(|workspace| workspace.name.as_deref())
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.valid() {
            Ok(())
        } else {
            Err("Некорректная компоновка рабочих пространств".into())
        }
    }

    fn valid(&self) -> bool {
        if self.version != 2 || self.items.is_empty() {
            return false;
        }
        let mut workspaces = BTreeSet::new();
        let mut all_tabs = BTreeSet::new();
        for workspace in &self.items {
            if !valid_id(workspace.id)
                || !workspaces.insert(workspace.id)
                || workspace
                    .name
                    .as_deref()
                    .is_some_and(|name| !valid_label(name))
            {
                return false;
            }
            let mut tabs = BTreeSet::new();
            for tab in &workspace.tabs {
                let valid_host = match tab.kind {
                    TabKind::Ssh => crate::ssh_runner::valid_alias(&tab.host),
                    TabKind::Local => !tab.host.trim().is_empty(),
                };
                if !valid_id(tab.id)
                    || !all_tabs.insert(tab.id)
                    || all_tabs.len() > MAX_TABS
                    || !valid_host
                    || tab
                        .custom_title
                        .as_deref()
                        .is_some_and(|title| !valid_label(title))
                {
                    return false;
                }
                tabs.insert(tab.id);
            }
            let layout = &workspace.panes;
            let mut panes = PaneValidation::default();
            if !panes.visit(&layout.root, &tabs, layout.active)
                || panes.active != Some(workspace.active_tab_id)
                || (layout.maximized && matches!(layout.root, Node::Pane { .. }))
            {
                return false;
            }
        }
        workspaces.contains(&self.active_id)
    }
}

#[cfg(test)]
pub(crate) fn example() -> WorkspaceSnapshot {
    serde_json::from_value(serde_json::json!({
        "version": 2, "activeId": 2, "items": [
            {
                "id": 1, "name": null, "activeTabId": 1,
                "tabs": [{"id": 1, "kind": "local", "host": "zsh", "customTitle": null}],
                "panes": {"root": {"kind": "pane", "id": 1, "tabId": 1}, "active": 1, "maximized": false}
            },
            {
                "id": 2, "name": "Команда", "activeTabId": 2,
                "tabs": [{"id": 2, "kind": "ssh", "host": "sync-fixture-host", "customTitle": null}],
                "panes": {"root": {
                    "kind": "split", "id": 2, "axis": "x", "ratio": 0.33,
                    "first": {"kind": "pane", "id": 1, "tabId": 2},
                    "second": {"kind": "split", "id": 3, "axis": "y", "ratio": 0.72,
                        "first": {"kind": "pane", "id": 4, "tabId": null},
                        "second": {"kind": "pane", "id": 5, "tabId": null}
                    }
                }, "active": 1, "maximized": false}
            }
        ]
    }))
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn json_snapshot() -> Value {
        serde_json::to_value(example()).unwrap()
    }

    #[test]
    fn workspace_schema_rejects_runtime_and_secret_fields_at_every_level() {
        for (path, field) in [
            ("", "password"),
            ("/items/1", "privateKey"),
            ("/items/1/tabs/0", "pid"),
            ("/items/1/tabs/0", "state"),
            ("/items/1/panes", "scrollback"),
            ("/items/1/panes/root/first", "session"),
        ] {
            let mut snapshot = json_snapshot();
            snapshot.pointer_mut(path).unwrap()[field] = json!("synthetic");
            assert!(serde_json::from_value::<WorkspaceSnapshot>(snapshot).is_err());
        }
    }

    #[test]
    fn workspace_schema_rejects_cross_workspace_tabs_invalid_ratios_and_duplicate_panes() {
        example().validate().unwrap();
        for (path, bad) in [
            ("/activeId", json!(99)),
            ("/items/1/tabs/0/id", json!(1)),
            ("/items/1/tabs/0/host", json!("-option")),
            ("/items/1/panes/root/first/tabId", json!(1)),
            ("/items/1/panes/root/ratio", json!(1.1)),
            ("/items/1/panes/root/second/first/id", json!(1)),
            ("/items/1/panes/root/second/first/tabId", json!(2)),
            ("/items/1/panes/active", json!(2)),
        ] {
            let mut snapshot = json_snapshot();
            *snapshot.pointer_mut(path).unwrap() = bad;
            assert!(
                serde_json::from_value::<WorkspaceSnapshot>(snapshot)
                    .unwrap()
                    .validate()
                    .is_err(),
                "{path}"
            );
        }
    }

    #[test]
    fn four_window_layout_validates_and_its_broken_forms_do_not() {
        // The layout the application writes for four terminals in one workspace: three
        // inactive ones in a row on top, the active one below. Produced by the frontend.
        let fixed = json!({
            "version": 2, "activeId": 1, "items": [{
                "id": 1, "name": null, "activeTabId": 4,
                "tabs": [
                    {"id": 1, "kind": "ssh", "host": "web-1", "customTitle": null},
                    {"id": 2, "kind": "ssh", "host": "db-1", "customTitle": null},
                    {"id": 3, "kind": "ssh", "host": "cache", "customTitle": null},
                    {"id": 4, "kind": "ssh", "host": "logs", "customTitle": null}
                ],
                "panes": {
                    "root": {
                        "kind": "split", "id": 9, "axis": "y", "ratio": 0.5,
                        "first": {"kind": "split", "id": 6, "axis": "x", "ratio": 0.3333333333333333,
                            "first": {"kind": "pane", "id": 2, "tabId": 1},
                            "second": {"kind": "split", "id": 7, "axis": "x", "ratio": 0.5,
                                "first": {"kind": "pane", "id": 3, "tabId": 2},
                                "second": {"kind": "pane", "id": 5, "tabId": 3}}},
                        "second": {"kind": "pane", "id": 8, "tabId": 4}
                    },
                    "active": 8, "maximized": false
                }
            }]
        });
        serde_json::from_value::<WorkspaceSnapshot>(fixed.clone()).unwrap().validate().unwrap();

        // The active terminal must be the one shown in the active window.
        let mut other_active = fixed.clone();
        other_active["items"][0]["activeTabId"] = json!(1);
        assert!(serde_json::from_value::<WorkspaceSnapshot>(other_active).unwrap().validate().is_err());
        // A terminal may not be shown in two windows.
        let mut duplicated = fixed.clone();
        duplicated["items"][0]["panes"]["root"]["first"]["first"]["tabId"] = json!(4);
        assert!(serde_json::from_value::<WorkspaceSnapshot>(duplicated).unwrap().validate().is_err());
        // Equal thirds are inside the accepted ratio range; a fourth of the row would not be.
        let mut too_narrow = fixed.clone();
        too_narrow["items"][0]["panes"]["root"]["first"]["ratio"] = json!(0.1);
        assert!(serde_json::from_value::<WorkspaceSnapshot>(too_narrow).unwrap().validate().is_err());
    }
}
