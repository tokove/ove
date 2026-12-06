use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SplitAxis {
    /// Side-by-side (left | right).
    Horizontal,
    /// Stacked (top / bottom).
    Vertical,
}

/// Binary split tree for the right-hand integrated terminal workbench.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TerminalLayoutNode {
    Leaf {
        pane_id: u64,
    },
    Split {
        axis: SplitAxis,
        /// Fraction in `[0.15, 0.85]` allocated to `first`.
        ratio: f32,
        first: Box<TerminalLayoutNode>,
        second: Box<TerminalLayoutNode>,
    },
}

fn default_terminal_tree() -> Option<TerminalLayoutNode> {
    Some(TerminalLayoutNode::single())
}

/// Persisted workspace layout state (restored when reopening a project).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceLayoutState {
    pub sidebar_width: f32,
    pub terminal_dock_width: f32,
    #[serde(default = "default_terminal_tree")]
    pub terminal_tree: Option<TerminalLayoutNode>,
}

impl Default for WorkspaceLayoutState {
    fn default() -> Self {
        Self {
            // 18% | 52% | 30% default three-column proportions on a 1440px window
            sidebar_width: 259.0,
            terminal_dock_width: 432.0,
            terminal_tree: default_terminal_tree(),
        }
    }
}

impl WorkspaceLayoutState {
    pub fn load_or_default(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        std::fs::write(path, json)
    }
}

impl TerminalLayoutNode {
    /// Default startup layout: a single interactive terminal pane.
    pub fn single() -> Self {
        Self::Leaf { pane_id: 1 }
    }

    /// Dual vertical split preset (kept for layout tests and scripted setups).
    pub fn default_dual_split() -> Self {
        Self::Split {
            axis: SplitAxis::Vertical,
            ratio: 0.5,
            first: Box::new(Self::Leaf { pane_id: 1 }),
            second: Box::new(Self::Leaf { pane_id: 2 }),
        }
    }

    pub fn pane_ids(&self) -> Vec<u64> {
        let mut out = Vec::new();
        self.collect_ids(&mut out);
        out
    }

    fn collect_ids(&self, out: &mut Vec<u64>) {
        match self {
            Self::Leaf { pane_id } => out.push(*pane_id),
            Self::Split { first, second, .. } => {
                first.collect_ids(out);
                second.collect_ids(out);
            }
        }
    }

    pub fn max_pane_id(&self) -> u64 {
        self.pane_ids().into_iter().max().unwrap_or(0)
    }

    /// Splits the leaf matching `target_id` into `(target_id, new_pane_id)`.
    pub fn split_pane(&mut self, target_id: u64, axis: SplitAxis, new_pane_id: u64) -> bool {
        match self {
            Self::Leaf { pane_id } if *pane_id == target_id => {
                *self = Self::Split {
                    axis,
                    ratio: 0.5,
                    first: Box::new(Self::Leaf { pane_id: target_id }),
                    second: Box::new(Self::Leaf {
                        pane_id: new_pane_id,
                    }),
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { first, second, .. } => {
                first.split_pane(target_id, axis, new_pane_id)
                    || second.split_pane(target_id, axis, new_pane_id)
            }
        }
    }

    /// Removes `target_id` from the tree, collapsing its parent split to the surviving sibling.
    /// Returns `None` if `target_id` was the last remaining leaf.
    pub fn remove_pane(self, target_id: u64) -> Option<Self> {
        match self {
            Self::Leaf { pane_id } => {
                if pane_id == target_id {
                    None
                } else {
                    Some(Self::Leaf { pane_id })
                }
            }
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let first_res = first.remove_pane(target_id);
                let second_res = second.remove_pane(target_id);
                match (first_res, second_res) {
                    (Some(f), Some(s)) => Some(Self::Split {
                        axis,
                        ratio,
                        first: Box::new(f),
                        second: Box::new(s),
                    }),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }

    /// Updates split ratio at the node identified by a binary path (`false` = first, `true` = second).
    pub fn set_ratio_at_path(&mut self, path: &[bool], ratio: f32) -> bool {
        let clamped = ratio.clamp(0.15, 0.85);
        let mut cursor = self;
        for &go_second in path {
            match cursor {
                Self::Split { first, second, .. } => {
                    cursor = if go_second { second } else { first };
                }
                Self::Leaf { .. } => return false,
            }
        }
        if let Self::Split { ratio: r, .. } = cursor {
            *r = clamped;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_resize_remove_and_roundtrip_json() {
        let state = WorkspaceLayoutState::default();
        let mut tree = state.terminal_tree.expect("default single terminal");
        assert_eq!(tree.pane_ids(), vec![1]);

        assert!(tree.split_pane(1, SplitAxis::Horizontal, 2));
        assert_eq!(tree.pane_ids(), vec![1, 2]);

        assert!(tree.split_pane(2, SplitAxis::Vertical, 3));
        assert_eq!(tree.pane_ids(), vec![1, 2, 3]);

        assert!(tree.set_ratio_at_path(&[], 0.62));
        assert!(tree.set_ratio_at_path(&[true], 0.35));

        let serialized = serde_json::to_string(&tree).unwrap();
        let restored: TerminalLayoutNode = serde_json::from_str(&serialized).unwrap();
        assert_eq!(restored, tree);

        let after_remove = restored.remove_pane(2).unwrap();
        assert_eq!(after_remove.pane_ids(), vec![1, 3]);
    }

    #[test]
    fn workspace_layout_supports_legacy_non_null_and_empty_terminal_state() {
        let legacy_json = r#"{
            "sidebar_width": 240.0,
            "terminal_dock_width": 400.0,
            "terminal_tree": { "Leaf": { "pane_id": 7 } }
        }"#;
        let legacy: WorkspaceLayoutState = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.sidebar_width, 240.0);
        assert_eq!(legacy.terminal_dock_width, 400.0);
        assert_eq!(
            legacy.terminal_tree.as_ref().map(|t| t.pane_ids()),
            Some(vec![7])
        );

        let empty = WorkspaceLayoutState {
            sidebar_width: 250.0,
            terminal_dock_width: 410.0,
            terminal_tree: None,
        };
        let encoded = serde_json::to_string(&empty).unwrap();
        let decoded: WorkspaceLayoutState = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, empty);
        assert!(decoded.terminal_tree.is_none());
    }
}
