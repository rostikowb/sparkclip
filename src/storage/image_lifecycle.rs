use crate::storage::db::ClipRecord;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Normalizes an image file path to its lowercase filename (e.g. `img_abc123.png`)
/// so Windows path separator and casing differences never defeat ownership checks.
pub fn normalize_image_key(path: &str) -> Option<String> {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
}

#[derive(Default)]
struct ImageLifecycleState {
    in_flight: HashMap<String, usize>,
    pending_undo: Vec<String>,
}

/// Centralizes non-SQLite PNG ownership across active image encoding workers and
/// the 5-second Undo buffer so `prune()`, `clear_unpinned()`, Undo expiration,
/// worker cancellation, and startup orphan cleanup never delete a file that is
/// still live in another subsystem.
///
/// Lock ordering: ALWAYS acquire `Database` lock BEFORE `ImageLifecycle` lock.
#[derive(Clone, Default)]
pub struct ImageLifecycle {
    state: Arc<Mutex<ImageLifecycleState>>,
}

pub struct InFlightImageGuard {
    lifecycle: ImageLifecycle,
    keys: Vec<String>,
    released: bool,
}

impl InFlightImageGuard {
    /// Releases this worker's in-flight ownership claim and atomically returns the
    /// set of image filenames still protected by OTHER in-flight workers or `pending_undo`.
    /// Intended to be called while holding the `Database` lock.
    pub fn release_and_snapshot_protected(mut self) -> HashSet<String> {
        let mut st = self
            .lifecycle
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        release_keys(&mut st.in_flight, &self.keys);
        self.released = true;
        collect_protected(&st)
    }
}

impl Drop for InFlightImageGuard {
    fn drop(&mut self) {
        if !self.released {
            let mut st = self
                .lifecycle
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            release_keys(&mut st.in_flight, &self.keys);
            self.released = true;
        }
    }
}

fn release_keys(map: &mut HashMap<String, usize>, keys: &[String]) {
    for k in keys {
        if let Some(cnt) = map.get_mut(k) {
            if *cnt <= 1 {
                map.remove(k);
            } else {
                *cnt -= 1;
            }
        }
    }
}

fn collect_protected(st: &ImageLifecycleState) -> HashSet<String> {
    let mut set = HashSet::with_capacity(st.in_flight.len() + st.pending_undo.len());
    for k in st.in_flight.keys() {
        set.insert(k.clone());
    }
    for k in &st.pending_undo {
        set.insert(k.clone());
    }
    set
}

impl ImageLifecycle {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `full_path` and `thumb_path` as owned by an active image worker.
    /// Must be called BEFORE writing files to disk.
    pub fn begin_in_flight(&self, full_path: &Path, thumb_path: &Path) -> InFlightImageGuard {
        let mut keys = Vec::with_capacity(2);
        if let Some(k) = normalize_image_key(&full_path.to_string_lossy()) {
            keys.push(k);
        }
        if let Some(k) = normalize_image_key(&thumb_path.to_string_lossy()) {
            keys.push(k);
        }

        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            for k in &keys {
                *st.in_flight.entry(k.clone()).or_insert(0) += 1;
            }
        }

        InFlightImageGuard {
            lifecycle: self.clone(),
            keys,
            released: false,
        }
    }

    /// Sets the currently undoable record (or clears it when `None`), protecting
    /// both its full PNG and thumbnail from concurrent `prune()` / `clear_unpinned()`.
    pub fn set_pending_undo(&self, rec: Option<&ClipRecord>) {
        let mut keys = Vec::with_capacity(2);
        if let Some(r) = rec {
            if let Some(ref p) = r.image_path
                && let Some(k) = normalize_image_key(p)
            {
                keys.push(k);
            }
            if let Some(ref p) = r.thumb_path
                && let Some(k) = normalize_image_key(p)
            {
                keys.push(k);
            }
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.pending_undo = keys;
    }

    /// Returns a snapshot of all lowercase image filenames currently protected by
    /// in-flight workers or the pending Undo buffer.
    pub fn protected_filenames(&self) -> HashSet<String> {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        collect_protected(&st)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::classifier::ClipKind;
    use crate::storage::db::Database;
    use std::fs;

    #[test]
    fn lifecycle_protects_in_flight_and_undo_across_prune_and_clear_unpinned() {
        let dir = tempfile::tempdir().unwrap();
        let img_dir = dir.path().join("img");
        let db = Database::open(&dir.path().join("h.db"), &img_dir).unwrap();
        let lifecycle = ImageLifecycle::new();

        let full_a = img_dir.join("img_aaa.png");
        let thumb_a = img_dir.join("img_aaa_thumb.png");
        let full_b = img_dir.join("img_bbb.png");
        let thumb_b = img_dir.join("img_bbb_thumb.png");
        let full_c = img_dir.join("img_ccc.png");
        let thumb_c = img_dir.join("img_ccc_thumb.png");
        for p in [&full_a, &thumb_a, &full_b, &thumb_b, &full_c, &thumb_c] {
            fs::write(p, b"png").unwrap();
        }

        // Insert A, B, C
        let id_a = db
            .insert_image("img_aaa", &full_a, &thumb_a, 100, 100, 3, "App")
            .unwrap();
        let id_b = db
            .insert_image("img_bbb", &full_b, &thumb_b, 100, 100, 3, "App")
            .unwrap();
        let _id_c = db
            .insert_image("img_ccc", &full_c, &thumb_c, 100, 100, 3, "App")
            .unwrap();

        // Mark A as in-flight (e.g. re-copied concurrently) and B as pending Undo
        let guard_a = lifecycle.begin_in_flight(&full_a, &thumb_a);
        let rec_b = db.delete_by_id(id_b).unwrap().expect("rec_b");
        lifecycle.set_pending_undo(Some(&rec_b));

        // Even if prune(1, 0) deletes A from SQLite, A's files stay alive while guard_a is held
        let _ = id_a;
        db.prune_with_protected(1, 0, &lifecycle.protected_filenames())
            .unwrap();
        assert!(full_a.exists() && thumb_a.exists(), "in-flight PNG must survive prune()");
        assert!(full_b.exists() && thumb_b.exists(), "pending_undo PNG must survive prune()");

        // clear_unpinned also respects in_flight & pending_undo, while deleting unprotected C
        db.clear_unpinned_with_protected(&lifecycle.protected_filenames())
            .unwrap();
        assert!(full_a.exists() && thumb_a.exists(), "in-flight PNG must survive clear_unpinned()");
        assert!(full_b.exists() && thumb_b.exists(), "pending_undo PNG must survive clear_unpinned()");
        assert!(!full_c.exists() && !thumb_c.exists(), "unprotected PNG should be removed");

        // Releasing guard_a and running cleanup deletes A, while B stays protected by pending_undo
        let remaining_protected = guard_a.release_and_snapshot_protected();
        assert!(remaining_protected.contains("img_bbb.png"));
        assert!(!remaining_protected.contains("img_aaa.png"));

        let tmp_a = ClipRecord {
            id: 0,
            content_hash: "img_aaa".into(),
            kind: ClipKind::Image,
            text_content: String::new(),
            source_app: String::new(),
            language: None,
            image_path: Some(full_a.to_string_lossy().to_string()),
            thumb_path: Some(thumb_a.to_string_lossy().to_string()),
            image_width: 0,
            image_height: 0,
            byte_size: 0,
            file_dir: None,
            files: Vec::new(),
            pinned: false,
            custom_title: None,
            created_at: 0,
            updated_at: 0,
        };
        db.cleanup_image_files_if_unreferenced_with_protected(&tmp_a, &remaining_protected);
        assert!(!full_a.exists() && !thumb_a.exists());
        assert!(full_b.exists() && thumb_b.exists());

        // Clearing pending_undo allows B to be cleaned up
        lifecycle.set_pending_undo(None);
        db.cleanup_image_files_if_unreferenced_with_protected(
            &rec_b,
            &lifecycle.protected_filenames(),
        );
        assert!(!full_b.exists() && !thumb_b.exists());
    }
}
