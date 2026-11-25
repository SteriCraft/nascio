//! Undo and redo of the plot's edits: one step per action (a block, a filled box, a placed
//! structure), kept as its block changes.

use crate::plot::{Change, Plot};

/// Steps kept for undo.
pub const MAX_STEPS: usize = 500;

#[derive(Clone, Debug, Default)]
pub struct History {
    undo: Vec<Vec<Change>>,
    redo: Vec<Vec<Change>>,
}

impl History {
    /// Records an applied action (nothing if it changed nothing); clears the redo steps.
    pub fn push(&mut self, changes: Vec<Change>) {
        if changes.is_empty() {
            return;
        }
        self.undo.push(changes);
        if self.undo.len() > MAX_STEPS {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Undoes the last action; `false` if there is none.
    pub fn undo(&mut self, plot: &mut Plot) -> bool {
        let Some(step) = self.undo.pop() else {
            return false;
        };
        for &(p, old, _) in step.iter().rev() {
            plot.set(p, old);
        }
        self.redo.push(step);
        true
    }

    /// Redoes the last undone action; `false` if there is none.
    pub fn redo(&mut self, plot: &mut Plot) -> bool {
        let Some(step) = self.redo.pop() else {
            return false;
        };
        for &(p, _, new) in &step {
            plot.set(p, new);
        }
        self.undo.push(step);
        true
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// Whether manual edits are recorded (a replanting would erase them).
    pub fn has_edits(&self) -> bool {
        !self.undo.is_empty() || !self.redo.is_empty()
    }

    /// Whether a recorded change is at a position `f` accepts.
    pub fn touches(&self, f: impl Fn([i32; 3]) -> bool) -> bool {
        self.undo.iter().chain(&self.redo).flatten().any(|c| f(c.0))
    }

    /// Keeps only the changes at the positions `keep` accepts; the steps left empty go.
    pub fn retain(&mut self, keep: impl Fn([i32; 3]) -> bool) {
        for steps in [&mut self.undo, &mut self.redo] {
            for s in steps.iter_mut() {
                s.retain(|c| keep(c.0));
            }
            steps.retain(|s| !s.is_empty());
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retain_keeps_the_free_zone_steps() {
        let mut p = Plot::flat([2, 1, 1], 10, 3, 4);
        let mut h = History::default();
        h.push(p.set([1, 12, 1], 5).into_iter().collect());
        h.push(p.fill([30, 12, 0], [33, 12, 0], 5));
        assert!(h.touches(|q| q[0] < 32));
        h.retain(|q| q[0] >= 32);
        assert!(!h.touches(|q| q[0] < 32));
        // One step left, the free part of the fill.
        assert!(h.undo(&mut p));
        assert!(!h.undo(&mut p));
        assert_eq!(p.get([33, 12, 0]), 0);
        assert_eq!(p.get([30, 12, 0]), 5);
    }

    #[test]
    fn undo_and_redo_blocks_and_fills() {
        let mut p = Plot::flat([1, 1, 1], 10, 3, 4);
        let start = p.clone();
        let mut h = History::default();
        h.push(p.set([1, 12, 1], 5).into_iter().collect());
        let one = p.clone();
        h.push(p.fill([0, 8, 0], [5, 14, 5], 6));
        let filled = p.clone();
        assert_ne!(filled, one);
        assert!(h.undo(&mut p));
        assert_eq!(p.blocks(), one.blocks());
        assert!(h.undo(&mut p));
        assert_eq!(p.blocks(), start.blocks());
        assert!(!h.undo(&mut p));
        assert!(h.redo(&mut p) && h.redo(&mut p));
        assert_eq!(p.blocks(), filled.blocks());
        assert!(!h.redo(&mut p));
        h.undo(&mut p);
        h.push(p.set([0, 0, 0], 9).into_iter().collect());
        assert!(!h.can_redo(), "a new action drops the redo steps");
        h.push(Vec::new());
        assert!(h.undo(&mut p) && h.undo(&mut p) && !h.can_undo());
        assert_eq!(p.blocks(), start.blocks());
    }
}
