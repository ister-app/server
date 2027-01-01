//! Bitmap subtitles (PGS, VobSub) as a player draws them: parsed into cues, packed into PNG
//! sprite sheets with a JSON index. Nothing is recognised as text, and nothing needs an image
//! library.

mod cue;
pub mod pgs;
mod png;
pub mod sprite_sheet;
pub mod vobsub;

pub use cue::{BitmapCue, BitmapSubtitle};

#[cfg(test)]
pub(crate) mod test_streams;
