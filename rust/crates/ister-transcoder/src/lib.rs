//! HLS playlists, the arguments of FFmpeg passes and bitmap subtitles: everything of the
//! transcoder that is logic over values, without a database, a queue or a running FFmpeg.

pub mod activity_publisher;
pub mod audio_quality;
pub mod bitmap_subtitle_service;
pub mod bitmapsub;
pub mod burn_in;
pub mod burn_in_support;
pub mod cleanup;
pub mod cleanup_scheduler;
pub mod ffprobe;
pub mod handlers;
pub mod hardware_accel;
pub mod hls_codecs;
pub mod hls_service;
mod java_fmt;
pub mod keyframe_grid_store;
pub mod master_request;
pub mod matroska_cues;
pub mod media_file_subjects;
pub mod pass_filter;
pub mod pass_work_dir;
pub mod playback_subtitles;
pub mod playlist;
pub mod queue_inspector;
pub mod queue_names;
pub mod range_planner;
pub mod renditions;
pub mod routes;
pub mod seek_recipe;
pub mod segment_grid;
pub mod segment_upload;
pub mod settings;
pub mod shared_tmp;
pub mod stream;
pub mod stream_role;
pub mod subtitle_service;
pub mod tone_map;
pub mod transcode_service;
pub mod transcode_state;
pub mod video_encoding;
pub mod video_quality;
pub mod viewer_demand;
pub mod wiring;

pub use audio_quality::AudioQuality;
pub use hardware_accel::HardwareAccel;
pub use master_request::MasterRequest;
pub use pass_filter::PassFilter;
pub use routes::routes;
pub use seek_recipe::SeekRecipe;
pub use segment_grid::SegmentGrid;
pub use stream::{Stream, StreamCodecType};
pub use stream_role::StreamRole;
pub use video_quality::VideoQuality;
pub use wiring::{TranscoderDeps, declared_queues, listeners, schedule, shut_down, transcode_state};

#[cfg(test)]
mod jvm_reference;
#[cfg(test)]
pub(crate) mod test_media;
