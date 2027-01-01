//! A comic volume that is a PDF: how many pages it has, and a page as a picture.
//!
//! The pages are counted here. Drawing one is left to `pdftoppm` of poppler-utils, as a child
//! process: without it on the `PATH` there is no picture, which is never an error — a volume
//! without a cover of its own shows the cover of a sibling file or of its folder.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

/// The width of a cover, in pixels: a letter-sized page at 100 DPI.
const COVER_WIDTH: u32 = 850;

/// How long `pdftoppm` gets for one page.
const RENDER_TIMEOUT: Duration = Duration::from_secs(120);

/// The number of pages, or 0 when the file cannot be read as a PDF. Blocking, and the whole
/// file passes through memory once.
pub fn page_count(pdf_path: &Path) -> i32 {
    match lopdf::Document::load_metadata(pdf_path) {
        Ok(metadata) => i32::try_from(metadata.page_count).unwrap_or(i32::MAX),
        Err(e) => {
            tracing::warn!("Could not read pdf {}: {e}", pdf_path.display());
            0
        }
    }
}

/// Page 1 as JPEG bytes, or nothing when it cannot be drawn.
pub async fn render_cover_jpeg(pdf_path: &Path) -> Option<Vec<u8>> {
    render_page_jpeg(pdf_path, 0, COVER_WIDTH).await
}

/// Page `index` (from zero) as JPEG bytes, `target_width` pixels wide, or nothing when there is
/// no such page or it cannot be drawn.
pub async fn render_page_jpeg(pdf_path: &Path, index: i32, target_width: u32) -> Option<Vec<u8>> {
    let pages = {
        let path = pdf_path.to_path_buf();
        tokio::task::spawn_blocking(move || page_count(&path)).await.ok()?
    };
    if index < 0 || index >= pages {
        return None;
    }
    let page = (index + 1).to_string();
    let child = Command::new("pdftoppm")
        .args(["-jpeg", "-singlefile", "-f", &page, "-l", &page])
        .args(["-scale-to-x", &target_width.to_string(), "-scale-to-y", "-1"])
        .arg(pdf_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let child = match child {
        Ok(child) => child,
        Err(e) => {
            tracing::warn!("Could not render pdf page {index} of {}: pdftoppm: {e}", pdf_path.display());
            return None;
        }
    };
    let output = match tokio::time::timeout(RENDER_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => {
            tracing::warn!("Could not render pdf page {index} of {}: {e}", pdf_path.display());
            return None;
        }
        Err(_) => {
            tracing::warn!("Could not render pdf page {index} of {}: pdftoppm took too long", pdf_path.display());
            return None;
        }
    };
    if !output.status.success() || output.stdout.is_empty() {
        let said = String::from_utf8_lossy(&output.stderr);
        tracing::warn!("Could not render pdf page {index} of {}: {}", pdf_path.display(), said.trim());
        return None;
    }
    Some(output.stdout)
}
