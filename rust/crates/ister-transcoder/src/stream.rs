//! One stream of a media file, as far as playlists and passes need to know it.

use ister_db::rows::MediaFileStream;
use uuid::Uuid;

/// What the analysis found a stream to be; the names are those of the `codec_type` column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StreamCodecType {
    Video,
    Audio,
    Subtitle,
    ExternalSubtitle,
    VideoNotPicture,
    Data,
    Attachment,
    Unknown,
}

impl StreamCodecType {
    /// The type a `codec_type` column value stands for; a value this version does not know is
    /// [`StreamCodecType::Unknown`].
    pub fn from_column(value: &str) -> Self {
        match value {
            "VIDEO" => Self::Video,
            "AUDIO" => Self::Audio,
            "SUBTITLE" => Self::Subtitle,
            "EXTERNAL_SUBTITLE" => Self::ExternalSubtitle,
            "VIDEO_NOT_PICTURE" => Self::VideoNotPicture,
            "DATA" => Self::Data,
            "ATTACHMENT" => Self::Attachment,
            _ => Self::Unknown,
        }
    }
}

/// The columns of `media_file_stream_entity` the transcoder reads.
#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub id: Uuid,
    pub stream_index: i32,
    pub codec_type: StreamCodecType,
    pub codec_name: Option<String>,
    pub width: i32,
    pub height: i32,
    /// Where an external subtitle lies; empty for a stream inside the file.
    pub path: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub profile: Option<String>,
    pub level: Option<i32>,
    pub pix_fmt: Option<String>,
    pub color_transfer: Option<String>,
    pub frame_rate: Option<f64>,
    pub dv_profile: Option<i32>,
    pub dv_level: Option<i32>,
    pub dv_compatibility: Option<i32>,
}

impl Stream {
    /// A stream with nothing known about it but what it is.
    pub fn new(id: Uuid, stream_index: i32, codec_type: StreamCodecType, codec_name: Option<&str>) -> Self {
        Self {
            id,
            stream_index,
            codec_type,
            codec_name: codec_name.map(str::to_string),
            width: 0,
            height: 0,
            path: String::new(),
            language: None,
            title: None,
            profile: None,
            level: None,
            pix_fmt: None,
            color_transfer: None,
            frame_rate: None,
            dv_profile: None,
            dv_level: None,
            dv_compatibility: None,
        }
    }

    /// The codec name in lower case; empty when there is none.
    pub(crate) fn codec(&self) -> String {
        self.codec_name.as_deref().unwrap_or("").to_lowercase()
    }
}

impl From<&MediaFileStream> for Stream {
    fn from(row: &MediaFileStream) -> Self {
        Self {
            id: row.id,
            stream_index: row.stream_index.unwrap_or(0),
            codec_type: StreamCodecType::from_column(&row.codec_type),
            codec_name: Some(row.codec_name.clone()),
            width: row.width,
            height: row.height,
            path: row.path.clone(),
            language: row.language.clone(),
            title: row.title.clone(),
            profile: row.profile.clone(),
            level: row.level,
            pix_fmt: row.pix_fmt.clone(),
            color_transfer: row.color_transfer.clone(),
            frame_rate: row.frame_rate,
            dv_profile: row.dv_profile,
            dv_level: row.dv_level,
            dv_compatibility: row.dv_compatibility,
        }
    }
}
