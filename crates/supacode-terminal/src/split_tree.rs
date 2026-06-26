//! Binary split layout, ported from `Features/Terminal/Models/SplitTree.swift`.
//!
//! A persistent (value-type, [`Clone`]) binary tree whose leaves are terminal
//! **surface ids** ([`Uuid`]). Swift parameterised this over an `NSView`; the
//! Rust port keeps only the logical id in the tree and stores the live PTY
//! session in a side map ([`crate::pty`]). Leaf identity is by surface id rather
//! than object identity.
//!
//! Implements the ops the spec calls out as required — **insert / close / zoom**
//! — plus the queries needed to drive focus (`leaves`, `focus_after_closing`)
//! and a round-trippable conversion to/from the persisted
//! [`crate::layout_snapshot::LayoutNode`].

use crate::layout_snapshot::{LayoutNode, SplitSnapshot, SurfaceSnapshot};
use std::collections::HashMap;
use supacode_core::SplitDirection;
use uuid::Uuid;

/// Direction a new surface is inserted relative to an anchor leaf. Mirrors the
/// Swift `SplitTree.NewDirection { left, right, top, down }`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsertDirection {
    Left,
    Right,
    Up,
    Down,
}

impl InsertDirection {
    /// `(axis, new_view_on_left)`, exactly mirroring the Swift mapping:
    /// left → (horizontal, true), right → (horizontal, false),
    /// top → (vertical, true), down → (vertical, false).
    fn placement(self) -> (SplitDirection, bool) {
        match self {
            InsertDirection::Left => (SplitDirection::Horizontal, true),
            InsertDirection::Right => (SplitDirection::Horizontal, false),
            InsertDirection::Up => (SplitDirection::Vertical, true),
            InsertDirection::Down => (SplitDirection::Vertical, false),
        }
    }
}

/// A node of the split tree: either a single surface or a binary split.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Leaf(Uuid),
    Split(Box<Split>),
}

/// A binary split with a position ratio and two children.
#[derive(Clone, Debug, PartialEq)]
pub struct Split {
    pub direction: SplitDirection,
    /// 0..1 position; `left` gets `ratio`, `right` gets `1 - ratio`.
    pub ratio: f64,
    pub left: Node,
    pub right: Node,
}

/// Result of a structural removal walk.
enum RemoveResult {
    /// The target was found; the surviving subtree (or `None` if it became empty).
    Removed(Option<Node>),
    /// The target leaf was not in this subtree.
    NotFound,
}

impl Node {
    fn collect_leaves(&self, out: &mut Vec<Uuid>) {
        match self {
            Node::Leaf(id) => out.push(*id),
            Node::Split(s) => {
                s.left.collect_leaves(out);
                s.right.collect_leaves(out);
            }
        }
    }

    fn contains(&self, id: Uuid) -> bool {
        match self {
            Node::Leaf(x) => *x == id,
            Node::Split(s) => s.left.contains(id) || s.right.contains(id),
        }
    }

    /// Replace the `anchor` leaf with a split of `(anchor, new)` (order per
    /// `new_on_left`). Returns the rewritten node, or `None` if `anchor` is not
    /// present in this subtree.
    fn inserting(
        &self,
        anchor: Uuid,
        axis: SplitDirection,
        new_on_left: bool,
        new_id: Uuid,
        ratio: f64,
    ) -> Option<Node> {
        match self {
            Node::Leaf(id) => {
                if *id == anchor {
                    let anchor_node = Node::Leaf(*id);
                    let new_node = Node::Leaf(new_id);
                    let (left, right) = if new_on_left {
                        (new_node, anchor_node)
                    } else {
                        (anchor_node, new_node)
                    };
                    Some(Node::Split(Box::new(Split {
                        direction: axis,
                        ratio,
                        left,
                        right,
                    })))
                } else {
                    None
                }
            }
            Node::Split(s) => {
                if let Some(left) = s.left.inserting(anchor, axis, new_on_left, new_id, ratio) {
                    Some(Node::Split(Box::new(Split {
                        direction: s.direction,
                        ratio: s.ratio,
                        left,
                        right: s.right.clone(),
                    })))
                } else {
                    s.right
                        .inserting(anchor, axis, new_on_left, new_id, ratio)
                        .map(|right| {
                            Node::Split(Box::new(Split {
                                direction: s.direction,
                                ratio: s.ratio,
                                left: s.left.clone(),
                                right,
                            }))
                        })
                }
            }
        }
    }

    /// Post-order removal: when a split loses one child it collapses to the
    /// surviving child (promotion).
    fn removing(&self, target: Uuid) -> RemoveResult {
        match self {
            Node::Leaf(id) => {
                if *id == target {
                    RemoveResult::Removed(None)
                } else {
                    RemoveResult::NotFound
                }
            }
            Node::Split(s) => match s.left.removing(target) {
                RemoveResult::Removed(remaining) => RemoveResult::Removed(Some(match remaining {
                    Some(left) => Node::Split(Box::new(Split {
                        direction: s.direction,
                        ratio: s.ratio,
                        left,
                        right: s.right.clone(),
                    })),
                    // left child gone → promote the right subtree.
                    None => s.right.clone(),
                })),
                RemoveResult::NotFound => match s.right.removing(target) {
                    RemoveResult::Removed(remaining) => {
                        RemoveResult::Removed(Some(match remaining {
                            Some(right) => Node::Split(Box::new(Split {
                                direction: s.direction,
                                ratio: s.ratio,
                                left: s.left.clone(),
                                right,
                            })),
                            // right child gone → promote the left subtree.
                            None => s.left.clone(),
                        }))
                    }
                    RemoveResult::NotFound => RemoveResult::NotFound,
                },
            },
        }
    }

    fn replacing(&self, old: Uuid, new: Uuid) -> Option<Node> {
        match self {
            Node::Leaf(id) => (*id == old).then_some(Node::Leaf(new)),
            Node::Split(s) => {
                if let Some(left) = s.left.replacing(old, new) {
                    Some(Node::Split(Box::new(Split {
                        direction: s.direction,
                        ratio: s.ratio,
                        left,
                        right: s.right.clone(),
                    })))
                } else {
                    s.right.replacing(old, new).map(|right| {
                        Node::Split(Box::new(Split {
                            direction: s.direction,
                            ratio: s.ratio,
                            left: s.left.clone(),
                            right,
                        }))
                    })
                }
            }
        }
    }
}

/// A binary split-layout tree for one tab. Value type; every op mutates in
/// place but the structure is otherwise persistent/cloneable.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SplitTree {
    pub root: Option<Node>,
    /// The zoomed surface (one pane fills the tab); `visible_node = zoomed ?? root`.
    pub zoomed: Option<Uuid>,
}

impl SplitTree {
    /// The Swift default split ratio (`ratio: 0.5`).
    pub const DEFAULT_RATIO: f64 = 0.5;

    /// A tree with a single leaf surface (mirrors `SplitTree(view:)`).
    pub fn new(surface_id: Uuid) -> Self {
        Self {
            root: Some(Node::Leaf(surface_id)),
            zoomed: None,
        }
    }

    /// An empty tree.
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    pub fn is_split(&self) -> bool {
        matches!(self.root, Some(Node::Split(_)))
    }

    /// All leaves left→right (in-order).
    pub fn leaves(&self) -> Vec<Uuid> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            root.collect_leaves(&mut out);
        }
        out
    }

    pub fn contains(&self, id: Uuid) -> bool {
        self.root.as_ref().is_some_and(|r| r.contains(id))
    }

    pub fn leftmost_leaf(&self) -> Option<Uuid> {
        self.leaves().first().copied()
    }

    pub fn rightmost_leaf(&self) -> Option<Uuid> {
        self.leaves().last().copied()
    }

    /// Leaves of the *visible* node: just the zoomed surface when zoomed, else
    /// every leaf.
    pub fn visible_leaves(&self) -> Vec<Uuid> {
        match self.zoomed {
            Some(z) if self.contains(z) => vec![z],
            _ => self.leaves(),
        }
    }

    pub fn is_zoomed(&self) -> bool {
        self.zoomed.is_some()
    }

    /// Insert `new_id` adjacent to `anchor`, default ratio. Returns `false` if
    /// the anchor leaf is not present.
    pub fn insert(&mut self, anchor: Uuid, direction: InsertDirection, new_id: Uuid) -> bool {
        self.insert_with_ratio(anchor, direction, new_id, Self::DEFAULT_RATIO)
    }

    /// Insert with an explicit ratio.
    pub fn insert_with_ratio(
        &mut self,
        anchor: Uuid,
        direction: InsertDirection,
        new_id: Uuid,
        ratio: f64,
    ) -> bool {
        let (axis, new_on_left) = direction.placement();
        if let Some(root) = &self.root {
            if let Some(node) = root.inserting(anchor, axis, new_on_left, new_id, ratio) {
                self.root = Some(node);
                return true;
            }
        }
        false
    }

    /// Remove `surface`, collapsing any split that loses a child. Clears zoom if
    /// the zoomed surface is gone. Returns `false` if `surface` was absent.
    pub fn close(&mut self, surface: Uuid) -> bool {
        let Some(root) = &self.root else {
            return false;
        };
        match root.removing(surface) {
            RemoveResult::Removed(remaining) => {
                self.root = remaining;
                if self.zoomed == Some(surface) || self.zoomed.is_some_and(|z| !self.contains(z)) {
                    self.zoomed = None;
                }
                true
            }
            RemoveResult::NotFound => false,
        }
    }

    /// Replace one surface id with another in place (used when a surface is
    /// re-spawned with the same logical slot). Returns `false` if `old` absent.
    pub fn replace(&mut self, old: Uuid, new: Uuid) -> bool {
        if let Some(root) = &self.root {
            if let Some(node) = root.replacing(old, new) {
                self.root = Some(node);
                if self.zoomed == Some(old) {
                    self.zoomed = Some(new);
                }
                return true;
            }
        }
        false
    }

    /// Set (or clear) the zoomed surface. Unknown ids are ignored.
    pub fn set_zoomed(&mut self, surface: Option<Uuid>) {
        match surface {
            Some(id) if self.contains(id) => self.zoomed = Some(id),
            Some(_) => {}
            None => self.zoomed = None,
        }
    }

    /// Which surface should receive focus after `closing` is removed.
    ///
    /// Mirrors `focusTargetAfterClosing`: the leftmost leaf hands focus to the
    /// *next* leaf, every other leaf to the *previous* one. Returns `None` when
    /// closing the only leaf.
    pub fn focus_after_closing(&self, closing: Uuid) -> Option<Uuid> {
        let leaves = self.leaves();
        let idx = leaves.iter().position(|l| *l == closing)?;
        if leaves.len() <= 1 {
            return None;
        }
        if idx == 0 {
            Some(leaves[1])
        } else {
            Some(leaves[idx - 1])
        }
    }

    /// Convert to the persisted layout node, attaching each leaf's last-known
    /// working directory from `cwd`.
    pub fn to_layout(&self, cwd: &HashMap<Uuid, String>) -> Option<LayoutNode> {
        self.root.as_ref().map(|n| node_to_layout(n, cwd))
    }

    /// Rebuild a tree from a persisted layout node, recording each leaf's
    /// working directory into `cwd_out`. Surfaces without a persisted id get a
    /// fresh one.
    pub fn from_layout(node: &LayoutNode, cwd_out: &mut HashMap<Uuid, String>) -> SplitTree {
        SplitTree {
            root: Some(layout_to_node(node, cwd_out)),
            zoomed: None,
        }
    }
}

fn node_to_layout(node: &Node, cwd: &HashMap<Uuid, String>) -> LayoutNode {
    match node {
        Node::Leaf(id) => LayoutNode::leaf(SurfaceSnapshot {
            id: Some(*id),
            working_directory: cwd.get(id).cloned(),
            agents: None,
        }),
        Node::Split(s) => LayoutNode::split(SplitSnapshot {
            direction: s.direction,
            ratio: s.ratio,
            left: node_to_layout(&s.left, cwd),
            right: node_to_layout(&s.right, cwd),
        }),
    }
}

fn layout_to_node(node: &LayoutNode, cwd_out: &mut HashMap<Uuid, String>) -> Node {
    match node {
        LayoutNode::Leaf { surface } => {
            let id = surface.id.unwrap_or_else(Uuid::new_v4);
            if let Some(wd) = &surface.working_directory {
                cwd_out.insert(id, wd.clone());
            }
            Node::Leaf(id)
        }
        LayoutNode::Split { split } => Node::Split(Box::new(Split {
            direction: split.direction,
            ratio: split.ratio,
            left: layout_to_node(&split.left, cwd_out),
            right: layout_to_node(&split.right, cwd_out),
        })),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_tree_is_single_leaf() {
        let a = Uuid::new_v4();
        let tree = SplitTree::new(a);
        assert!(!tree.is_empty());
        assert!(!tree.is_split());
        assert_eq!(tree.leaves(), vec![a]);
        assert!(tree.contains(a));
    }

    #[test]
    fn insert_right_places_new_after_anchor() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let mut tree = SplitTree::new(a);
        assert!(tree.insert(a, InsertDirection::Right, b));
        assert!(tree.is_split());
        // right → new on the right → order [anchor, new].
        assert_eq!(tree.leaves(), vec![a, b]);
        if let Some(Node::Split(s)) = &tree.root {
            assert_eq!(s.direction, SplitDirection::Horizontal);
            assert_eq!(s.ratio, 0.5);
        } else {
            panic!("expected split root");
        }
    }

    #[test]
    fn insert_left_and_up_place_new_first() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let mut tree = SplitTree::new(a);
        assert!(tree.insert(a, InsertDirection::Left, b));
        assert_eq!(tree.leaves(), vec![b, a]);

        let c = Uuid::new_v4();
        let d = Uuid::new_v4();
        let mut up = SplitTree::new(c);
        assert!(up.insert(c, InsertDirection::Up, d));
        assert_eq!(up.leaves(), vec![d, c]);
        if let Some(Node::Split(s)) = &up.root {
            assert_eq!(s.direction, SplitDirection::Vertical);
        } else {
            panic!("expected split");
        }
    }

    #[test]
    fn insert_on_missing_anchor_is_noop() {
        let a = Uuid::new_v4();
        let mut tree = SplitTree::new(a);
        assert!(!tree.insert(Uuid::new_v4(), InsertDirection::Right, Uuid::new_v4()));
        assert_eq!(tree.leaves(), vec![a]);
    }

    #[test]
    fn close_collapses_split_to_surviving_child() {
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let mut tree = SplitTree::new(a);
        tree.insert(a, InsertDirection::Right, b);
        assert!(tree.is_split());
        // Closing the new leaf must return to a single-leaf tree of the anchor.
        assert!(tree.close(b));
        assert!(!tree.is_split());
        assert_eq!(tree.leaves(), vec![a]);
        assert_eq!(tree.root, Some(Node::Leaf(a)));
    }

    #[test]
    fn close_deep_tree_preserves_other_leaves() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut tree = SplitTree::new(a);
        tree.insert(a, InsertDirection::Right, b); // [a, b]
        tree.insert(b, InsertDirection::Down, c); // [a, b, c]
        assert_eq!(tree.leaves(), vec![a, b, c]);
        assert!(tree.close(b));
        assert_eq!(tree.leaves(), vec![a, c]);
        // No empty/dangling splits: every remaining leaf still reachable.
        assert!(tree.contains(a) && tree.contains(c) && !tree.contains(b));
    }

    #[test]
    fn close_last_leaf_yields_empty_tree() {
        let a = Uuid::new_v4();
        let mut tree = SplitTree::new(a);
        assert!(tree.close(a));
        assert!(tree.is_empty());
        assert_eq!(tree.leaves(), Vec::<Uuid>::new());
    }

    #[test]
    fn focus_after_closing_follows_swift_rule() {
        let (a, b, c, d) = (
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        );
        let mut tree = SplitTree::new(a);
        tree.insert(a, InsertDirection::Right, b);
        tree.insert(b, InsertDirection::Right, c);
        tree.insert(c, InsertDirection::Right, d);
        assert_eq!(tree.leaves(), vec![a, b, c, d]);
        // leftmost → next
        assert_eq!(tree.focus_after_closing(a), Some(b));
        // middle → previous
        assert_eq!(tree.focus_after_closing(b), Some(a));
        assert_eq!(tree.focus_after_closing(c), Some(b));
        // rightmost → previous
        assert_eq!(tree.focus_after_closing(d), Some(c));
    }

    #[test]
    fn zoom_set_clear_and_close_clears() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let mut tree = SplitTree::new(a);
        tree.insert(a, InsertDirection::Right, b);
        tree.set_zoomed(Some(b));
        assert!(tree.is_zoomed());
        assert_eq!(tree.visible_leaves(), vec![b]);
        // Unknown id ignored.
        tree.set_zoomed(Some(Uuid::new_v4()));
        assert_eq!(tree.zoomed, Some(b));
        // Closing the zoomed surface clears zoom.
        tree.close(b);
        assert!(!tree.is_zoomed());
        assert_eq!(tree.visible_leaves(), vec![a]);
    }

    #[test]
    fn replace_swaps_leaf_and_zoom() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let mut tree = SplitTree::new(a);
        tree.set_zoomed(Some(a));
        assert!(tree.replace(a, b));
        assert_eq!(tree.leaves(), vec![b]);
        assert_eq!(tree.zoomed, Some(b));
    }

    #[test]
    fn layout_round_trip_preserves_shape_and_ids() {
        let (a, b, c) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut tree = SplitTree::new(a);
        tree.insert(a, InsertDirection::Right, b);
        tree.insert(b, InsertDirection::Down, c);
        let mut cwd = HashMap::new();
        cwd.insert(a, "/work/a".to_string());
        let layout = tree.to_layout(&cwd).unwrap();
        let mut restored_cwd = HashMap::new();
        let restored = SplitTree::from_layout(&layout, &mut restored_cwd);
        assert_eq!(restored.leaves(), tree.leaves());
        assert_eq!(restored.root, tree.root);
        assert_eq!(restored_cwd.get(&a).map(String::as_str), Some("/work/a"));
    }
}
