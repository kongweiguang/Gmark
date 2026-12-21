// @author kongweiguang

//! Pure-domain navigation history for editor jumps and cursor motion.
//!
//! The history deliberately knows nothing about GPUI, documents, or the filesystem. Callers
//! observe cursor spots and revisions, then use back/forward to restore a stable spot after
//! edits, jumps, renames, and directory moves.

use std::path::{Path, PathBuf};

/// Maximum number of retained navigation spots; the oldest spot is dropped first.
pub const MAX_NAVIGATION_SPOTS: usize = 50;
/// Line distance at which same-file motion becomes a distinct navigation entry.
pub const NAVIGATION_FAR_LINES: usize = 10;

/// A restorable cursor location. `line` and `column` are zero-based.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationSpot {
    pub path: Option<PathBuf>,
    pub line: usize,
    pub column: usize,
}

/// Bounded back/forward history with edit-aware in-place cursor updates.
#[derive(Clone, Debug)]
pub struct NavigationHistory {
    spots: Vec<NavigationSpot>,
    current: Option<usize>,
    last_seen_revision: Option<(Option<PathBuf>, u64)>,
}

impl Default for NavigationHistory {
    /// Creates an empty history, equivalent to [`NavigationHistory::new`].
    fn default() -> Self {
        Self::new()
    }
}

impl NavigationHistory {
    /// Maximum number of retained spots, also available as an associated constant.
    pub const MAX_NAVIGATION_SPOTS: usize = MAX_NAVIGATION_SPOTS;
    /// Same-file line threshold, also available as an associated constant.
    pub const NAVIGATION_FAR_LINES: usize = NAVIGATION_FAR_LINES;

    /// Creates an empty history with no current spot or revision marker.
    #[must_use]
    pub fn new() -> Self {
        Self {
            spots: Vec::new(),
            current: None,
            last_seen_revision: None,
        }
    }

    /// Observes a cursor spot, coalescing edits and small motions instead of flooding history.
    ///
    /// A revision change in the same file updates the current entry in place unless `forced`.
    /// File changes, line jumps of at least [`NAVIGATION_FAR_LINES`], and forced jumps truncate
    /// forward entries before adding a distinct spot. Other small motions update in place so a
    /// subsequent back navigation returns to the location where the user actually was. Re-observing
    /// the exact current spot is a no-op and never truncates the forward branch.
    pub fn observe(&mut self, spot: NavigationSpot, revision: u64, forced: bool) {
        if self.spots.is_empty() {
            self.spots.push(spot.clone());
            self.current = Some(0);
            self.remember_revision(&spot, revision);
            return;
        }

        // The private invariant normally makes this unreachable; recovering here keeps the
        // domain total even if a future change temporarily leaves an invalid current index.
        let Some(current_index) = self.current.filter(|index| *index < self.spots.len()) else {
            self.spots.clear();
            self.spots.push(spot.clone());
            self.current = Some(0);
            self.remember_revision(&spot, revision);
            return;
        };
        let current_spot = self.spots[current_index].clone();
        if current_spot == spot {
            self.remember_revision(&spot, revision);
            return;
        }
        let same_file = current_spot.path == spot.path;
        let revision_changed =
            self.last_seen_revision
                .as_ref()
                .is_some_and(|(last_path, last_revision)| {
                    *last_path == spot.path && *last_revision != revision
                });

        if same_file && revision_changed && !forced {
            self.spots[current_index] = spot.clone();
            self.remember_revision(&spot, revision);
            return;
        }

        let far_motion = same_file && current_spot.line.abs_diff(spot.line) >= NAVIGATION_FAR_LINES;
        if !same_file || far_motion || forced {
            self.truncate_forward();
            self.push_distinct(spot.clone());
        } else {
            self.spots[current_index] = spot.clone();
        }
        self.remember_revision(&spot, revision);
    }

    /// Records an explicit jump, preserving the latest revision marker while forcing a new entry.
    pub fn record_jump(&mut self, spot: NavigationSpot) {
        let revision = self
            .last_seen_revision
            .as_ref()
            .map_or(0, |(_, revision)| *revision);
        self.observe(spot, revision, true);
    }

    /// Moves to the previous spot and returns it, or returns `None` at the oldest entry.
    pub fn go_back(&mut self) -> Option<NavigationSpot> {
        let index = self.current?;
        let previous = index.checked_sub(1)?;
        let spot = self.spots.get(previous)?.clone();
        self.current = Some(previous);
        Some(spot)
    }

    /// Moves to the next spot and returns it, or returns `None` at the newest entry.
    pub fn go_forward(&mut self) -> Option<NavigationSpot> {
        let index = self.current?;
        let next = index.checked_add(1)?;
        let spot = self.spots.get(next)?.clone();
        self.current = Some(next);
        Some(spot)
    }

    /// Returns whether a previous spot is available.
    #[must_use]
    pub fn can_go_back(&self) -> bool {
        self.current.is_some_and(|index| index > 0)
    }

    /// Returns whether a forward spot is available.
    #[must_use]
    pub fn can_go_forward(&self) -> bool {
        self.current.is_some_and(|index| {
            index
                .checked_add(1)
                .is_some_and(|next| next < self.spots.len())
        })
    }

    /// Returns the current spot without changing history.
    #[must_use]
    pub fn current(&self) -> Option<&NavigationSpot> {
        self.current.and_then(|index| self.spots.get(index))
    }

    /// Rewrites spots below a renamed file or directory, including the revision path marker.
    pub fn relocate(&mut self, from: &Path, to: &Path) {
        for spot in &mut self.spots {
            let relocated = spot
                .path
                .as_deref()
                .map(|path| relocate_path(path, from, to));
            if let Some(path) = relocated {
                spot.path = Some(path);
            }
        }
        let relocated_revision = self
            .last_seen_revision
            .as_ref()
            .and_then(|(path, _)| path.as_deref().map(|path| relocate_path(path, from, to)));
        if let Some((path, _)) = self.last_seen_revision.as_mut()
            && let Some(relocated) = relocated_revision
        {
            *path = Some(relocated);
        }
    }

    /// Clears all spots, the current index, and the revision marker.
    pub fn clear(&mut self) {
        self.spots.clear();
        self.current = None;
        self.last_seen_revision = None;
    }

    /// Returns the retained spots in oldest-to-newest order for read-only inspection.
    #[must_use]
    pub fn spots(&self) -> &[NavigationSpot] {
        &self.spots
    }

    /// Returns the number of retained spots.
    #[must_use]
    pub fn len(&self) -> usize {
        self.spots.len()
    }

    /// Returns whether no spots are retained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.spots.is_empty()
    }

    /// Returns the current index for diagnostics without exposing mutable history state.
    #[must_use]
    pub fn current_index(&self) -> Option<usize> {
        self.current
    }

    /// Remembers the latest observed path and revision for edit-versus-jump classification.
    fn remember_revision(&mut self, spot: &NavigationSpot, revision: u64) {
        self.last_seen_revision = Some((spot.path.clone(), revision));
    }

    /// Drops entries after the current position before a new distinct jump.
    fn truncate_forward(&mut self) {
        if let Some(index) = self.current {
            self.spots.truncate(index.saturating_add(1));
        }
    }

    /// Appends a distinct spot, dropping the oldest entry first when at capacity.
    fn push_distinct(&mut self, spot: NavigationSpot) {
        if self.spots.len() >= MAX_NAVIGATION_SPOTS {
            self.spots.remove(0);
            self.current = self.current.map(|index| index.saturating_sub(1));
        }
        self.spots.push(spot);
        self.current = Some(self.spots.len().saturating_sub(1));
    }
}

/// Maps either an exact path or a descendant path without touching the filesystem.
fn relocate_path(path: &Path, from: &Path, to: &Path) -> PathBuf {
    if path == from {
        return to.to_path_buf();
    }
    path.strip_prefix(from)
        .map_or_else(|_| path.to_path_buf(), |suffix| to.join(suffix))
}
