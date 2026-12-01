use std::path::{Path, PathBuf};

/// Back/forward navigation for one tab.
#[derive(Debug, Clone)]
pub struct History {
    back: Vec<PathBuf>,
    current: PathBuf,
    forward: Vec<PathBuf>,
}

impl History {
    pub fn new(start: PathBuf) -> Self {
        Self {
            back: Vec::new(),
            current: start,
            forward: Vec::new(),
        }
    }

    pub fn current(&self) -> &Path {
        &self.current
    }

    /// Records a navigation. Visiting the current folder again is a no-op.
    pub fn visit(&mut self, path: PathBuf) {
        if path == self.current {
            return;
        }
        let previous = std::mem::replace(&mut self.current, path);
        self.back.push(previous);
        self.forward.clear();
    }

    pub fn back(&mut self) -> Option<&Path> {
        let previous = self.back.pop()?;
        let current = std::mem::replace(&mut self.current, previous);
        self.forward.push(current);
        Some(&self.current)
    }

    pub fn forward(&mut self) -> Option<&Path> {
        let next = self.forward.pop()?;
        let current = std::mem::replace(&mut self.current, next);
        self.back.push(current);
        Some(&self.current)
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_and_forward_walk_the_visit_order() {
        let mut history = History::new("/a".into());
        history.visit("/b".into());
        history.visit("/c".into());
        assert_eq!(history.back(), Some(Path::new("/b")));
        assert_eq!(history.back(), Some(Path::new("/a")));
        assert_eq!(history.back(), None);
        assert_eq!(history.forward(), Some(Path::new("/b")));

        // A new visit drops the forward branch.
        history.visit("/d".into());
        assert!(!history.can_go_forward());
        assert_eq!(history.back(), Some(Path::new("/b")));
    }

    #[test]
    fn revisiting_the_current_folder_does_not_grow_history() {
        let mut history = History::new("/a".into());
        history.visit("/a".into());
        assert!(!history.can_go_back());
    }
}
