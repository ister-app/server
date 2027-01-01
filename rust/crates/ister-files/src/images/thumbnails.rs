//! The downscaled artwork on disk: made on the first request for a width, served from the file
//! afterwards.
//!
//! Under the tmp dir, not the cache directory: the cleanup of the cache removes what no row
//! points at, and no row ever points at a thumbnail. And under one fixed folder, not one per
//! image: the sweep of the tmp dir takes a folder with a UUID for a name that is no media
//! file's. The daily sweep of this tree is `ister_disk::upkeep::thumbnails`; every hit touches
//! the file, which is how that sweep tells what is still asked for.
//!
//! The identity of the source (its modification time and size, or its ETag) is in the name, so
//! artwork that was replaced in place gets a new thumbnail instead of the old one; what it
//! replaced goes idle and is swept.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ister_disk::upkeep::thumbnails::THUMBNAIL_DIR;
use uuid::Uuid;

use super::locks::KeyedLocks;
use super::scaler::{self, Alpha, JPEG, PNG};
use crate::{FilesError, FilesResult};

pub struct ThumbnailCache {
    tmp_dir: PathBuf,
    locks: KeyedLocks,
}

/// A thumbnail on disk and what it is encoded as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbnail {
    pub path: PathBuf,
    pub content_type: &'static str,
}

impl ThumbnailCache {
    pub fn new(tmp_dir: impl Into<PathBuf>) -> Self {
        Self { tmp_dir: tmp_dir.into(), locks: KeyedLocks::default() }
    }

    /// The thumbnail of an image at `width` pixels wide, made now when it is not there.
    /// `signature` changes whenever the bytes of the source do; `source` is asked for those
    /// bytes on a miss only. `None` when the source is that narrow already or cannot be
    /// scaled: the caller serves the source.
    pub async fn thumbnail<F, Fut>(
        &self,
        image_id: Uuid,
        signature: &str,
        width: u32,
        source: F,
    ) -> FilesResult<Option<Thumbnail>>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = FilesResult<Vec<u8>>>,
    {
        let jpeg = self.cache_file(image_id, signature, width, "jpg");
        let png = self.cache_file(image_id, signature, width, "png");
        if let Some(hit) = hit(&jpeg, &png).await {
            return Ok(Some(hit));
        }
        // One lock for both names: which of the two a source gives is the scaler's to say, so
        // the pair is one thing that is made once.
        let _making = self.locks.hold(&jpeg).await;
        if let Some(hit) = hit(&jpeg, &png).await {
            return Ok(Some(hit));
        }
        let bytes = source().await?;
        let label = format!("image {image_id}");
        let scaled = tokio::task::spawn_blocking(move || scaler::scale(&bytes, width, Alpha::Preserve, &label))
            .await
            .map_err(FilesError::internal)?;
        let Some(scaled) = scaled else { return Ok(None) };
        let target = if scaled.content_type == PNG { png } else { jpeg };
        write_whole(&target, &scaled.bytes).await?;
        Ok(Some(Thumbnail { path: target, content_type: scaled.content_type }))
    }

    /// `image-thumbs/<first two of the id>/<id>-<signature>-w<width>.<ext>`: the first two keep
    /// a large library from having every thumbnail in one folder.
    fn cache_file(&self, image_id: Uuid, signature: &str, width: u32, extension: &str) -> PathBuf {
        let id = image_id.to_string();
        self.tmp_dir.join(THUMBNAIL_DIR).join(&id[..2]).join(format!("{id}-{signature}-w{width}.{extension}"))
    }
}

async fn hit(jpeg: &Path, png: &Path) -> Option<Thumbnail> {
    for (path, content_type) in [(jpeg, JPEG), (png, PNG)] {
        if tokio::fs::try_exists(path).await.unwrap_or(false) {
            touch(path).await;
            return Some(Thumbnail { path: path.to_path_buf(), content_type });
        }
    }
    None
}

/// Marks a file as asked for just now. Failing only costs it its place in the sweep.
pub(crate) async fn touch(path: &Path) {
    let path = path.to_path_buf();
    let touched = tokio::task::spawn_blocking(move || {
        std::fs::File::options().write(true).open(&path)?.set_modified(SystemTime::now())
    })
    .await;
    if let Ok(Err(error)) = touched {
        tracing::debug!("Could not touch a cached file: {error}");
    }
}

/// Writes a file so that it is there whole or not at all: under `.part` first, then moved.
pub(crate) async fn write_whole(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut part = target.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    tokio::fs::write(&part, bytes).await?;
    tokio::fs::rename(&part, target).await
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use image::{ImageFormat, Rgba, RgbImage, RgbaImage};

    use super::*;

    const ID: &str = "3f2b8c1e-0000-4000-8000-000000000001";

    fn png(picture: impl Into<image::DynamicImage>) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        picture.into().write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[tokio::test]
    async fn a_thumbnail_is_made_once_and_lies_where_the_sweep_looks() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = ThumbnailCache::new(tmp.path());
        let id = Uuid::parse_str(ID).unwrap();
        let asked = AtomicUsize::new(0);
        let source = || async {
            asked.fetch_add(1, Ordering::SeqCst);
            Ok(png(RgbImage::new(800, 400)))
        };

        let first = cache.thumbnail(id, "18f-1234", 320, source).await.unwrap().unwrap();
        assert_eq!(first.content_type, JPEG);
        assert_eq!(first.path, tmp.path().join("image-thumbs/3f").join(format!("{ID}-18f-1234-w320.jpg")));
        assert_eq!(scaler::decode(&std::fs::read(&first.path).unwrap()).unwrap().width(), 320);
        assert!(!first.path.with_extension("jpg.part").exists());

        let second = cache.thumbnail(id, "18f-1234", 320, source).await.unwrap().unwrap();
        assert_eq!(second, first);
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        // another width, and a source that changed, are thumbnails of their own
        assert_ne!(cache.thumbnail(id, "18f-1234", 160, source).await.unwrap().unwrap().path, first.path);
        assert_ne!(cache.thumbnail(id, "190-1234", 320, source).await.unwrap().unwrap().path, first.path);
        assert_eq!(asked.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_hit_counts_as_asked_for_just_now() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = ThumbnailCache::new(tmp.path());
        let id = Uuid::parse_str(ID).unwrap();
        let source = || async { Ok(png(RgbImage::new(800, 400))) };
        let made = cache.thumbnail(id, "a-1", 320, source).await.unwrap().unwrap();
        let long_ago = SystemTime::now() - Duration::from_secs(40 * 24 * 60 * 60);
        std::fs::File::options().write(true).open(&made.path).unwrap().set_modified(long_ago).unwrap();

        cache.thumbnail(id, "a-1", 320, source).await.unwrap().unwrap();

        let age = std::fs::metadata(&made.path).unwrap().modified().unwrap().elapsed().unwrap();
        assert!(age < Duration::from_secs(60), "{age:?}");
    }

    #[tokio::test]
    async fn transparent_artwork_is_kept_as_png_and_found_again() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = ThumbnailCache::new(tmp.path());
        let id = Uuid::parse_str(ID).unwrap();
        let source = || async { Ok(png(RgbaImage::from_pixel(800, 400, Rgba([1, 2, 3, 0])))) };
        let made = cache.thumbnail(id, "a-1", 320, source).await.unwrap().unwrap();
        assert_eq!(made.content_type, PNG);
        assert!(made.path.to_str().unwrap().ends_with("-w320.png"));
        // a hit does not ask for the source
        let never = || async { Err(FilesError::NotFound) };
        assert_eq!(cache.thumbnail(id, "a-1", 320, never).await.unwrap().unwrap(), made);
    }

    #[tokio::test]
    async fn what_cannot_be_scaled_leaves_nothing_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = ThumbnailCache::new(tmp.path());
        let id = Uuid::parse_str(ID).unwrap();
        let narrow = || async { Ok(png(RgbImage::new(100, 100))) };
        assert_eq!(cache.thumbnail(id, "a-1", 320, narrow).await.unwrap(), None);
        let broken = || async { Ok(b"no picture".to_vec()) };
        assert_eq!(cache.thumbnail(id, "a-2", 320, broken).await.unwrap(), None);
        assert!(!tmp.path().join("image-thumbs").exists());
    }
}
