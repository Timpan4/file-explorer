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

    /// Folders behind the current one, oldest first: the last entry is what
    /// `back` returns.
    pub fn back_entries(&self) -> &[PathBuf] {
        &self.back
    }

    /// Folders ahead of the current one, furthest first: the last entry is what
    /// `forward` returns.
    pub fn forward_entries(&self) -> &[PathBuf] {
        &self.forward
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
        self.jump_back(1)
    }

    pub fn forward(&mut self) -> Option<&Path> {
        self.jump_forward(1)
    }

    /// Goes back `steps` folders at once; `jump_back(1)` is `back`. The skipped
    /// folders move to the forward list, so `jump_forward(steps)` returns here.
    /// Leaves history unchanged and returns `None` when `steps` is zero or larger
    /// than the back list.
    pub fn jump_back(&mut self, steps: usize) -> Option<&Path> {
        Self::jump(&mut self.back, &mut self.current, &mut self.forward, steps)
    }

    /// Goes forward `steps` folders at once; the mirror of [`History::jump_back`].
    pub fn jump_forward(&mut self, steps: usize) -> Option<&Path> {
        Self::jump(&mut self.forward, &mut self.current, &mut self.back, steps)
    }

    /// Moves `steps` entries from the end of `from` through `current` onto `to`.
    fn jump<'a>(
        from: &mut Vec<PathBuf>,
        current: &'a mut PathBuf,
        to: &mut Vec<PathBuf>,
        steps: usize,
    ) -> Option<&'a Path> {
        if steps == 0 || steps > from.len() {
            return None;
        }
        for _ in 0..steps {
            let next = from.pop()?;
            to.push(std::mem::replace(current, next));
        }
        Some(current)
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

    fn visited(paths: &[&str]) -> History {
        let mut history = History::new(paths[0].into());
        for path in &paths[1..] {
            history.visit((*path).into());
        }
        history
    }

    fn paths(entries: &[PathBuf]) -> Vec<&str> {
        entries
            .iter()
            .map(|path| path.to_str().expect("utf-8 test path"))
            .collect()
    }

    #[test]
    fn back_and_forward_walk_the_visit_order() {
        let mut history = visited(&["/a", "/b", "/c"]);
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

    #[test]
    fn entries_list_the_nearest_folder_last() {
        let mut history = visited(&["/a", "/b", "/c", "/d"]);
        assert_eq!(paths(history.back_entries()), ["/a", "/b", "/c"]);
        assert!(history.forward_entries().is_empty());
        history.back();
        history.back();
        assert_eq!(paths(history.back_entries()), ["/a"]);
        assert_eq!(paths(history.forward_entries()), ["/d", "/c"]);
    }

    #[test]
    fn jumps_land_on_the_folder_steps_away_and_keep_the_rest() {
        let mut history = visited(&["/a", "/b", "/c", "/d", "/e"]);

        assert_eq!(history.jump_back(3), Some(Path::new("/b")));
        assert_eq!(paths(history.back_entries()), ["/a"]);
        assert_eq!(paths(history.forward_entries()), ["/e", "/d", "/c"]);

        assert_eq!(history.jump_forward(1), Some(Path::new("/c")));
        assert_eq!(paths(history.back_entries()), ["/a", "/b"]);
        assert_eq!(paths(history.forward_entries()), ["/e", "/d"]);

        assert_eq!(history.jump_forward(2), Some(Path::new("/e")));
        assert!(!history.can_go_forward());
        assert_eq!(paths(history.back_entries()), ["/a", "/b", "/c", "/d"]);
    }

    #[test]
    fn out_of_range_jumps_change_nothing() {
        let mut history = visited(&["/a", "/b", "/c"]);
        history.back();
        for steps in [0, 3] {
            assert_eq!(history.jump_back(steps), None);
        }
        for steps in [0, 2] {
            assert_eq!(history.jump_forward(steps), None);
        }
        assert_eq!(history.current(), Path::new("/b"));
        assert_eq!(paths(history.back_entries()), ["/a"]);
        assert_eq!(paths(history.forward_entries()), ["/c"]);
    }
}
