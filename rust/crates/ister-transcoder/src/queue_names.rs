//! The transcode queues of this node: the ones it consumes (its own directories unless it
//! offloads transcoding, the helper disks configured for transcoding, and its cache directory)
//! and the ones that must exist because it publishes to them.

use ister_core::queues::{DirectoryQueueNames, HelperJob};
use ister_wire::enums::EventType;

/// Queue names of `TRANSCODE_REQUESTED` and `TRANSCODE_PASS_REQUESTED` for one node.
#[derive(Debug, Clone)]
pub struct TranscoderQueueNames {
    names: DirectoryQueueNames,
}

impl TranscoderQueueNames {
    pub fn new(names: DirectoryQueueNames) -> Self {
        Self { names }
    }

    /// Suffixes this node transcodes for.
    pub fn effective_names(&self) -> Vec<String> {
        self.names.names_for(HelperJob::Transcode)
    }

    /// Suffixes this node publishes to for its own files, whether or not it consumes them
    /// itself: an owner that offloads transcoding still declares the queues of its directories.
    pub fn declared_names(&self) -> Vec<String> {
        let mut declared: Vec<String> = Vec::new();
        let candidates = self
            .names
            .own_directory_names()
            .iter()
            .cloned()
            .chain(self.effective_names())
            .chain([self.names.cache_dir_name()]);
        for name in candidates {
            if !declared.contains(&name) {
                declared.push(name);
            }
        }
        declared
    }

    /// The queues the `TRANSCODE_REQUESTED` listener consumes.
    pub fn transcode_requested_queues(&self) -> Vec<String> {
        self.names.queues_for(transcode_requested(), HelperJob::Transcode)
    }

    /// The queues the `TRANSCODE_PASS_REQUESTED` listener consumes.
    pub fn transcode_pass_requested_queues(&self) -> Vec<String> {
        self.names.queues_for(transcode_pass_requested(), HelperJob::Transcode)
    }

    /// Every queue to declare: per declared name the request queue, then the pass queue.
    pub fn declared_queues(&self) -> Vec<String> {
        self.declared_names()
            .iter()
            .flat_map(|name| {
                [format!("{}.{name}", transcode_requested()), format!("{}.{name}", transcode_pass_requested())]
            })
            .collect()
    }
}

fn transcode_requested() -> &'static str {
    EventType::TranscodeRequested.queue_base().expect("TRANSCODE_REQUESTED is a published event with a queue")
}

fn transcode_pass_requested() -> &'static str {
    EventType::TranscodePassRequested.queue_base().expect("TRANSCODE_PASS_REQUESTED is a published event with a queue")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ister_core::queues::HelperProperties;
    use std::collections::BTreeSet;

    const NODE_NAME: &str = "test-node";

    fn cache_queue_suffix() -> String {
        format!(".{NODE_NAME}-cache-directory")
    }

    #[derive(Default)]
    struct Setup {
        directories: Vec<String>,
        helper: HelperProperties,
        legacy_disks: Vec<String>,
    }

    impl Setup {
        fn with_directory(name: &str) -> Self {
            Self { directories: vec![name.to_string()], ..Self::default() }
        }

        fn names(self) -> TranscoderQueueNames {
            TranscoderQueueNames::new(DirectoryQueueNames::new(
                self.directories,
                self.helper,
                self.legacy_disks,
                false,
                NODE_NAME,
                NODE_NAME,
            ))
        }
    }

    /// Podcast downloads have no library directory: their media file points at the node's cache
    /// directory, so the node must consume the cache-directory transcode queues or their
    /// playlists are never generated.
    #[test]
    fn includes_the_cache_directory_queues() {
        let names = Setup::with_directory("movies").names();

        assert_eq!(names.transcode_requested_queues(), [
            "app.ister.server.TranscodeRequested.movies".to_string(),
            format!("app.ister.server.TranscodeRequested{}", cache_queue_suffix()),
        ]);
        assert_eq!(names.transcode_pass_requested_queues(), [
            "app.ister.server.TranscodePassRequested.movies".to_string(),
            format!("app.ister.server.TranscodePassRequested{}", cache_queue_suffix()),
        ]);
    }

    #[test]
    fn uses_legacy_disk_names_when_configured_and_still_includes_the_cache_directory() {
        let mut setup = Setup::with_directory("movies");
        setup.legacy_disks.push("disk1".to_string());

        assert_eq!(setup.names().transcode_requested_queues(), [
            "app.ister.server.TranscodeRequested.disk1".to_string(),
            format!("app.ister.server.TranscodeRequested{}", cache_queue_suffix()),
        ]);
    }

    #[test]
    fn helper_disks_join_the_own_directories() {
        let mut setup = Setup::with_directory("movies");
        setup.helper.disks.push(("other-tv".to_string(), BTreeSet::from([HelperJob::Transcode])));

        assert_eq!(setup.names().transcode_requested_queues(), [
            "app.ister.server.TranscodeRequested.movies".to_string(),
            "app.ister.server.TranscodeRequested.other-tv".to_string(),
            format!("app.ister.server.TranscodeRequested{}", cache_queue_suffix()),
        ]);
    }

    /// An owner that offloads transcoding stops consuming its own queues but still declares them.
    #[test]
    fn offloading_keeps_declaring_the_own_queues() {
        let mut setup = Setup::with_directory("movies");
        setup.helper.offload_jobs = BTreeSet::from([HelperJob::Transcode]);

        let names = setup.names();
        assert_eq!(names.transcode_requested_queues(), [format!(
            "app.ister.server.TranscodeRequested{}",
            cache_queue_suffix()
        )]);
        assert_eq!(names.declared_names(), ["movies".to_string(), format!("{NODE_NAME}-cache-directory")]);
    }

    #[test]
    fn every_declared_name_gets_a_request_queue_and_a_pass_queue() {
        let mut setup = Setup::with_directory("movies");
        setup.helper.disks.push(("other-tv".to_string(), BTreeSet::new()));
        setup.helper.offload_jobs = BTreeSet::from([HelperJob::Transcode]);

        assert_eq!(setup.names().declared_queues(), [
            "app.ister.server.TranscodeRequested.movies".to_string(),
            "app.ister.server.TranscodePassRequested.movies".to_string(),
            "app.ister.server.TranscodeRequested.other-tv".to_string(),
            "app.ister.server.TranscodePassRequested.other-tv".to_string(),
            format!("app.ister.server.TranscodeRequested{}", cache_queue_suffix()),
            format!("app.ister.server.TranscodePassRequested{}", cache_queue_suffix()),
        ]);
    }

    /// A helper declares the queues of the disks it helps with, besides its own.
    #[test]
    fn a_helper_with_the_legacy_disks_declares_its_own_directories_too() {
        let mut setup = Setup::with_directory("movies");
        setup.legacy_disks.push("disk1".to_string());

        assert_eq!(setup.names().declared_names(), [
            "movies".to_string(),
            "disk1".to_string(),
            format!("{NODE_NAME}-cache-directory"),
        ]);
    }
}
