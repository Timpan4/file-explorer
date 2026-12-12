//! Binary splits address leaves by stable panel slots. The view and session
//! share this model, including each divider's position in thousandths.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SplitAxis {
    Across,
    Down,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PanelLayout {
    Panel(usize),
    Split {
        axis: SplitAxis,
        ratio: u16,
        first: Box<Self>,
        second: Box<Self>,
    },
}

impl Default for PanelLayout {
    fn default() -> Self {
        Self::Panel(0)
    }
}

impl PanelLayout {
    fn pair(axis: SplitAxis, first: Self, second: Self) -> Self {
        Self::Split {
            axis,
            ratio: 500,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    /// Build a balanced default even for legacy layouts with many columns.
    pub fn columns(count: usize) -> Self {
        fn build(start: usize, count: usize) -> PanelLayout {
            if count <= 1 {
                return PanelLayout::Panel(start);
            }
            let left = count / 2;
            let mut tree = PanelLayout::pair(
                SplitAxis::Across,
                build(start, left),
                build(start + left, count - left),
            );
            if let PanelLayout::Split { ratio, .. } = &mut tree {
                *ratio = (1000 * left / count) as u16;
            }
            tree
        }
        build(0, count)
    }

    pub fn valid_for(&self, count: usize) -> bool {
        fn check(node: &PanelLayout, seen: &mut [bool], depth: usize) -> bool {
            if depth > 40 {
                return false;
            }
            match node {
                PanelLayout::Panel(index) => seen
                    .get_mut(*index)
                    .is_some_and(|s| !std::mem::replace(s, true)),
                PanelLayout::Split {
                    ratio,
                    first,
                    second,
                    ..
                } => {
                    (100..=900).contains(ratio)
                        && check(first, seen, depth + 1)
                        && check(second, seen, depth + 1)
                }
            }
        }
        let mut seen = vec![false; count];
        check(self, &mut seen, 0) && seen.iter().all(|v| *v)
    }

    pub fn split(&mut self, index: usize, new_index: usize, axis: SplitAxis) -> bool {
        // New panels are appended to the dense slot array.
        new_index < 40 && self.valid_for(new_index) && self.split_leaf(index, new_index, axis)
    }

    fn split_leaf(&mut self, index: usize, new_index: usize, axis: SplitAxis) -> bool {
        match self {
            Self::Panel(leaf) if *leaf == index => {
                *self = Self::pair(axis, Self::Panel(index), Self::Panel(new_index));
                true
            }
            Self::Panel(_) => false,
            Self::Split { first, second, .. } => {
                first.split_leaf(index, new_index, axis)
                    || second.split_leaf(index, new_index, axis)
            }
        }
    }

    /// Drop an empty panel, collapse its parent, then renumber the slots once.
    pub fn remove(&mut self, index: usize) {
        fn contains(node: &PanelLayout, index: usize) -> bool {
            match node {
                PanelLayout::Panel(i) => *i == index,
                PanelLayout::Split { first, second, .. } => {
                    contains(first, index) || contains(second, index)
                }
            }
        }
        if !contains(self, index) {
            return;
        }
        fn drop_leaf(node: PanelLayout, index: usize) -> Option<PanelLayout> {
            match node {
                PanelLayout::Panel(i) => {
                    (i != index).then(|| PanelLayout::Panel(i - usize::from(i > index)))
                }
                PanelLayout::Split {
                    axis,
                    ratio,
                    first,
                    second,
                } => match (drop_leaf(*first, index), drop_leaf(*second, index)) {
                    (Some(a), Some(b)) => Some(PanelLayout::Split {
                        axis,
                        ratio,
                        first: Box::new(a),
                        second: Box::new(b),
                    }),
                    (a, b) => a.or(b),
                },
            }
        }
        *self = drop_leaf(std::mem::take(self), index).unwrap_or_default();
    }

    pub fn first_panel(&self) -> usize {
        match self {
            Self::Panel(i) => *i,
            Self::Split { first, .. } => first.first_panel(),
        }
    }

    pub fn right_edge(&self, top: bool) -> usize {
        match self {
            Self::Panel(i) => *i,
            Self::Split {
                axis: SplitAxis::Down,
                first,
                ..
            } if top => first.right_edge(top),
            Self::Split { second, .. } => second.right_edge(top),
        }
    }

    pub fn resize(&mut self, divider: usize, position: i32) -> bool {
        let Self::Split {
            first,
            second,
            ratio,
            ..
        } = self
        else {
            return false;
        };
        if second.first_panel() == divider {
            let next = position.clamp(100, 900) as u16;
            return std::mem::replace(ratio, next) != next;
        }
        first.resize(divider, position) || second.resize(divider, position)
    }

    pub fn adjust(&mut self, index: usize, delta: i32) -> bool {
        let Self::Split {
            first,
            second,
            ratio,
            ..
        } = self
        else {
            return false;
        };
        if matches!(**first,Self::Panel(i) if i==index) {
            let next = i32::from(*ratio).saturating_add(delta).clamp(100, 900) as u16;
            std::mem::replace(ratio, next) != next
        } else if matches!(**second,Self::Panel(i) if i==index) {
            let next = i32::from(*ratio).saturating_sub(delta).clamp(100, 900) as u16;
            std::mem::replace(ratio, next) != next
        } else {
            first.adjust(index, delta) || second.adjust(index, delta)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_splits_keep_control_corners_and_remove_only_the_target() {
        let mut tree = PanelLayout::default();
        assert!(tree.split(0, 1, SplitAxis::Down));
        assert!(tree.split(0, 2, SplitAxis::Across));
        assert!(tree.split(1, 3, SplitAxis::Across));
        assert!(tree.valid_for(4));
        assert_eq!((tree.right_edge(true), tree.right_edge(false)), (2, 3));
        assert!(tree.adjust(2, 80));
        assert!(tree.resize(3, 240));
        tree.remove(0);
        assert!(tree.valid_for(3));
        assert_eq!((tree.right_edge(true), tree.right_edge(false)), (1, 2));
        tree.remove(0);
        tree.remove(1);
        assert_eq!(tree, PanelLayout::default());
    }

    #[test]
    fn splits_only_append_and_extreme_resizes_clamp() {
        let mut layout = PanelLayout::default();
        for index in [0, 2, usize::MAX] {
            assert!(!layout.split(0, index, SplitAxis::Across));
            assert_eq!(layout, PanelLayout::default());
        }
        assert!(layout.split(0, 1, SplitAxis::Across));
        assert!(!layout.split(0, 1, SplitAxis::Down));
        assert!(layout.valid_for(2));
        for (index, delta, expected) in [
            (0, i32::MAX, 900),
            (0, i32::MIN, 100),
            (1, i32::MIN, 900),
            (1, i32::MAX, 100),
        ] {
            assert!(layout.adjust(index, delta));
            assert!(!layout.adjust(index, delta));
            assert!(!layout.resize(1, expected));
        }
        assert!(!layout.resize(1, -1));
        assert!(layout.resize(1, 200));
    }

    #[test]
    fn removing_an_absent_slot_preserves_sparse_panel_ids() {
        let mut layout = PanelLayout::Panel(1);
        layout.remove(0);
        assert_eq!(layout, PanelLayout::Panel(1));
    }

    #[test]
    fn invalid_or_duplicate_slots_do_not_load() {
        assert!(
            !PanelLayout::pair(
                SplitAxis::Down,
                PanelLayout::Panel(1),
                PanelLayout::Panel(1)
            )
            .valid_for(2)
        );
        assert!(!PanelLayout::Panel(1).valid_for(1));
        assert!(PanelLayout::columns(25).valid_for(25));
    }
}
