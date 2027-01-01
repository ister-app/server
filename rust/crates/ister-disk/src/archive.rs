//! Reading zip containers (epub, cbz) from a local file.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use zip::ZipArchive;
use zip::result::ZipError;

pub(crate) struct Archive {
    zip: ZipArchive<BufReader<File>>,
}

impl Archive {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let zip = ZipArchive::new(BufReader::new(file)).map_err(io::Error::from)?;
        Ok(Self { zip })
    }

    /// The names of the entries that are not directories, in the order of the archive.
    pub(crate) fn file_names(&mut self) -> Vec<String> {
        (0..self.zip.len())
            .filter_map(|index| {
                let entry = self.zip.by_index_raw(index).ok()?;
                // Names are UTF-8 whatever the entry's flag says; anything else is read as the
                // archive declares it.
                let name = String::from_utf8(entry.name_raw().to_vec()).unwrap_or_else(|_| entry.name().to_owned());
                (!name.ends_with('/')).then_some(name)
            })
            .collect()
    }

    /// The bytes of an entry; `Ok(None)` when the archive has no entry of that name.
    pub(crate) fn read(&mut self, entry_name: &str) -> io::Result<Option<Vec<u8>>> {
        let mut entry = match self.zip.by_name(entry_name) {
            Ok(entry) => entry,
            Err(ZipError::FileNotFound) => return Ok(None),
            Err(e) => return Err(io::Error::from(e)),
        };
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        Ok(Some(bytes))
    }
}
