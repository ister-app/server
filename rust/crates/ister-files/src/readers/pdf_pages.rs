//! The pages of a PDF volume as pictures on disk: drawn on the first request, served from the
//! file afterwards.
//!
//! In the working directory of the media file under the tmp dir, next to its transcodes, so
//! the sweep of that directory takes them when the volume is not read any more; every hit
//! touches the file, which keeps a volume that is being read. Not in the cache directory: its
//! cleanup removes what no row points at, and no row points at a drawn page.

use std::path::{Path, PathBuf};

use ister_disk::found::pdf;
use uuid::Uuid;

use crate::images::KeyedLocks;
use crate::images::thumbnails::{touch, write_whole};

pub struct PdfPageCache {
    tmp_dir: PathBuf,
    locks: KeyedLocks,
}

impl PdfPageCache {
    pub fn new(tmp_dir: impl Into<PathBuf>) -> Self {
        Self { tmp_dir: tmp_dir.into(), locks: KeyedLocks::default() }
    }

    /// Page `index` (from zero) of a PDF at `width` pixels wide, as a JPEG file; drawn now
    /// when it is not there. `None` when it cannot be drawn: a page that is broken, or no
    /// `pdftoppm` on this machine.
    pub async fn page_jpeg(
        &self,
        media_file_id: Uuid,
        pdf_path: &Path,
        index: i32,
        width: u32,
    ) -> std::io::Result<Option<PathBuf>> {
        let cache_file = self.tmp_dir.join(media_file_id.to_string()).join(format!("comic-page-{index}-w{width}.jpg"));
        if tokio::fs::try_exists(&cache_file).await.unwrap_or(false) {
            touch(&cache_file).await;
            return Ok(Some(cache_file));
        }
        let _drawing = self.locks.hold(&cache_file).await;
        if tokio::fs::try_exists(&cache_file).await.unwrap_or(false) {
            return Ok(Some(cache_file));
        }
        let Some(jpeg) = pdf::render_page_jpeg(pdf_path, index, width).await else { return Ok(None) };
        write_whole(&cache_file, &jpeg).await?;
        Ok(Some(cache_file))
    }
}
