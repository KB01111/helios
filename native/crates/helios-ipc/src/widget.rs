//! Declarative plugin UI. Mirrors the `ui` interface in `sdk/wit/helios-plugin.wit`.

use serde::{Deserialize, Serialize};

pub const MAX_NODES: usize = 128;
const MAX_TEXT: usize = 512;
const MAX_KEY: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Column,
    Row,
    Text,
    Icon,
    Button,
    Slider,
    Progress,
    List,
    Card,
    Expander,
    Notification,
}

impl NodeKind {
    fn is_container(self) -> bool {
        matches!(self, NodeKind::Column | NodeKind::Row | NodeKind::List | NodeKind::Card | NodeKind::Expander)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Emphasis {
    #[default]
    Normal,
    Muted,
    Strong,
    Accent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub kind: NodeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default)]
    pub emphasis: Emphasis,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Widget {
    pub title: String,
    pub nodes: Vec<Node>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_after_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WidgetError {
    #[error("a widget needs at least one node and at most {MAX_NODES}")]
    NodeCount,
    #[error("node {0}: the first node must be the root and only it may have no parent")]
    Root(usize),
    #[error("node {0}: its parent must be an earlier container node")]
    Parent(usize),
    #[error("node {0}: text, key or action is too long or malformed")]
    Field(usize),
    #[error("node {0}: value must be between 0 and 1")]
    Value(usize),
    #[error("node {0}: notifications need the notifications permission")]
    Notification(usize),
}

/// The shell never asks for renders more often than this, whatever the plugin requests.
pub const MIN_REFRESH_MS: u32 = 250;

impl Widget {
    /// Validates the tree and clamps the refresh interval. The shell can then render it without further checks.
    pub fn validate(mut self, allow_notifications: bool) -> Result<Widget, WidgetError> {
        if self.nodes.is_empty() || self.nodes.len() > MAX_NODES {
            return Err(WidgetError::NodeCount);
        }
        if self.title.len() > MAX_TEXT {
            return Err(WidgetError::Field(0));
        }
        for (index, node) in self.nodes.iter_mut().enumerate() {
            match (index, node.parent) {
                (0, None) => {}
                (0, Some(_)) | (_, None) => return Err(WidgetError::Root(index)),
                (_, Some(parent)) => {
                    let parent = parent as usize;
                    // Parents come first, so the tree has no cycles and the shell can build it in one pass.
                    if parent >= index {
                        return Err(WidgetError::Parent(index));
                    }
                }
            }
            let too_long = |text: &Option<String>| text.as_ref().is_some_and(|text| text.len() > MAX_TEXT);
            if node.key.is_empty()
                || node.key.len() > MAX_KEY
                || too_long(&node.text)
                || too_long(&node.icon)
                || node.action.as_ref().is_some_and(|action| !crate::is_valid_id(action))
            {
                return Err(WidgetError::Field(index));
            }
            if node.value.is_some_and(|value| !(0.0..=1.0).contains(&value)) {
                return Err(WidgetError::Value(index));
            }
            if node.kind == NodeKind::Notification && !allow_notifications {
                return Err(WidgetError::Notification(index));
            }
        }
        let kinds: Vec<NodeKind> = self.nodes.iter().map(|node| node.kind).collect();
        for (index, node) in self.nodes.iter().enumerate().skip(1) {
            if node.parent.is_some_and(|parent| !kinds[parent as usize].is_container()) {
                return Err(WidgetError::Parent(index));
            }
        }
        self.refresh_after_ms = self.refresh_after_ms.map(|ms| ms.max(MIN_REFRESH_MS));
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(kind: NodeKind, parent: Option<u32>, key: &str) -> Node {
        Node {
            kind,
            parent,
            key: key.into(),
            text: None,
            icon: None,
            value: None,
            action: None,
            emphasis: Emphasis::Normal,
        }
    }

    fn widget(nodes: Vec<Node>) -> Widget {
        Widget { title: "Focus".into(), nodes, refresh_after_ms: Some(10) }
    }

    #[test]
    fn accepts_a_tree_and_clamps_refresh() {
        let result = widget(vec![node(NodeKind::Column, None, "root"), node(NodeKind::Text, Some(0), "time")])
            .validate(false)
            .unwrap();
        assert_eq!(result.refresh_after_ms, Some(MIN_REFRESH_MS));
    }

    #[test]
    fn rejects_forward_parents_and_leaf_parents() {
        let forward = widget(vec![node(NodeKind::Column, None, "root"), node(NodeKind::Text, Some(1), "self")]);
        assert_eq!(forward.validate(false), Err(WidgetError::Parent(1)));
        let leaf = widget(vec![
            node(NodeKind::Column, None, "root"),
            node(NodeKind::Text, Some(0), "a"),
            node(NodeKind::Text, Some(1), "b"),
        ]);
        assert_eq!(leaf.validate(false), Err(WidgetError::Parent(2)));
    }

    #[test]
    fn rejects_second_root_and_bad_values() {
        let two_roots = widget(vec![node(NodeKind::Column, None, "a"), node(NodeKind::Column, None, "b")]);
        assert_eq!(two_roots.validate(false), Err(WidgetError::Root(1)));
        let mut progress = node(NodeKind::Progress, Some(0), "p");
        progress.value = Some(1.5);
        assert_eq!(widget(vec![node(NodeKind::Row, None, "r"), progress]).validate(false), Err(WidgetError::Value(1)));
    }

    #[test]
    fn notifications_need_permission() {
        let nodes = vec![node(NodeKind::Column, None, "root"), node(NodeKind::Notification, Some(0), "n")];
        assert_eq!(widget(nodes.clone()).validate(false), Err(WidgetError::Notification(1)));
        assert!(widget(nodes).validate(true).is_ok());
    }

    #[test]
    fn actions_must_be_ids() {
        let mut button = node(NodeKind::Button, Some(0), "b");
        button.action = Some("rm -rf".into());
        assert_eq!(widget(vec![node(NodeKind::Row, None, "r"), button]).validate(false), Err(WidgetError::Field(1)));
    }
}
