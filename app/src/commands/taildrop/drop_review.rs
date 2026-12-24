use std::path::{Path, PathBuf};

use super::{document_leaf, SendFiles, ERR_READ, ERR_TOO_MANY_FILES, MAX_TAILDROP_FILES_PER_TASK};

/// Files provided by the native window, staged for one visible recipient.
#[derive(Default)]
pub(crate) struct DropReview {
    peer: String,
    paths: Vec<PathBuf>,
    error: Option<&'static str>,
}

impl DropReview {
    pub(crate) fn add(&mut self, peer: &str, path: &Path) {
        if self.peer != peer {
            *self = Self::default();
            self.peer = peer.into();
        }
        if self.error.is_some() || self.paths.iter().any(|entry| entry == path) {
            return;
        }
        if self.paths.len() == MAX_TAILDROP_FILES_PER_TASK {
            self.error = Some(ERR_TOO_MANY_FILES);
        } else if !path.is_absolute()
            || path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(document_leaf)
                .is_none()
            || self
                .paths
                .iter()
                .any(|entry| entry.file_name() == path.file_name())
        {
            self.error = Some(ERR_READ);
        } else {
            self.paths.push(path.to_owned());
        }
    }

    pub(crate) fn active_for(&self, peer: &str) -> bool {
        !self.peer.is_empty() && self.peer == peer
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.paths
            .iter()
            .filter_map(|path| path.file_name()?.to_str())
    }

    pub(crate) fn error(&self) -> Option<&'static str> {
        self.error
    }

    pub(crate) fn confirm(&mut self, peer: &str) -> Option<SendFiles> {
        if self.active_for(peer) && self.error.is_none() && !self.paths.is_empty() {
            Some(SendFiles::Dropped(std::mem::take(self).paths))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_reviewed_recipient_can_take_one_selection() {
        let mut review = DropReview::default();
        let dir = std::env::temp_dir();
        let first = dir.join("first.txt");
        let second = dir.join("second.txt");
        review.add("peer-a", &first);
        review.add("peer-a", &first);
        review.add("peer-a", &second);
        assert_eq!(
            review.names().collect::<Vec<_>>(),
            ["first.txt", "second.txt"]
        );
        assert!(review.confirm("peer-b").is_none());
        assert!(
            matches!(review.confirm("peer-a"), Some(SendFiles::Dropped(paths)) if paths == [first, second])
        );
        assert!(review.confirm("peer-a").is_none());
    }

    #[test]
    fn ambiguous_or_invalid_files_block_the_whole_review() {
        let mut review = DropReview::default();
        let dir = std::env::temp_dir();
        review.add("peer-a", &dir.join("a").join("same.txt"));
        review.add("peer-a", &dir.join("b").join("same.txt"));
        assert_eq!(review.error(), Some(ERR_READ));
        assert!(review.confirm("peer-a").is_none());
        review.add("peer-b", Path::new("relative.txt"));
        assert!(review.confirm("peer-b").is_none());
        assert_eq!(review.names().count(), 0);
    }

    #[test]
    fn oversize_selection_cannot_send_a_partial_batch() {
        let mut review = DropReview::default();
        let dir = std::env::temp_dir();
        for index in 0..=MAX_TAILDROP_FILES_PER_TASK {
            review.add("peer", &dir.join(format!("file-{index}.txt")));
        }
        assert_eq!(review.error(), Some(ERR_TOO_MANY_FILES));
        assert!(review.confirm("peer").is_none());
    }
}
