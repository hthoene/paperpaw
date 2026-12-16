//! Bounded reads of the end record and central directory.

use super::{
    EOCD_SIZE, MAX_COMMENT, RECORD, ZipError, hash_lossy, read_exact, u16_at, u32_at, zeroed,
};
use alloc::vec::Vec;
use paperpaw_platform::Storage;

/// A piece of the archive read at once, to take records from; freed with
/// the indexing.
pub(super) struct Piece {
    bytes: Vec<u8>,
    /// Where `bytes` begins in the file, and how many of them are read.
    at: u64,
    read: usize,
}

impl Piece {
    pub(super) fn next_hash(
        &mut self,
        file: (&dyn Storage, &str, u64),
        position: &mut u64,
    ) -> Result<u32, ZipError> {
        let (storage, path, end) = file;
        let at = *position;
        let bad = ZipError::Invalid("bad central directory entry");
        if at + RECORD as u64 > end || at > u64::from(u32::MAX) {
            return Err(bad);
        }
        let head = self.get(file, at, RECORD)?.ok_or(bad.clone())?;
        let field = |offset| u16_at(head, offset).map(u64::from).ok_or(bad.clone());
        if u32_at(head, 0) != Some(0x0201_4b50) {
            return Err(bad);
        }
        let (name_len, rest) = (field(28)?, field(30)? + field(32)?);
        let named = RECORD + name_len as usize;
        // Hashed as the entry is named (see `ZipArchive::record`).
        let hashed = match self.get(file, at, named)? {
            Some(record) => hash_lossy(record.get(RECORD..).unwrap_or_default()),
            // A name longer than the piece: read on its own.
            None => hash_lossy(&read_exact(
                storage,
                path,
                at + RECORD as u64,
                name_len as usize,
            )?),
        };

        *position += RECORD as u64 + name_len + rest;
        if *position > end {
            return Err(bad);
        }
        Ok(hashed)
    }

    /// Room for `most` bytes (a record's at least).
    pub(super) fn new(most: usize) -> Result<Self, ZipError> {
        Ok(Piece {
            bytes: zeroed(most.max(RECORD))?,
            at: 0,
            read: 0,
        })
    }

    /// The `len` bytes at `at` of the file `size` long, read with what
    /// follows them where they are not at hand; `None` where `len` is more
    /// than the piece holds.
    fn get(
        &mut self,
        (storage, path, size): (&dyn Storage, &str, u64),
        at: u64,
        len: usize,
    ) -> Result<Option<&[u8]>, ZipError> {
        if len > self.bytes.len() {
            return Ok(None);
        }
        let held = at >= self.at && at + len as u64 <= self.at + self.read as u64;
        if !held {
            let want = size.saturating_sub(at).min(self.bytes.len() as u64) as usize;
            (self.at, self.read) = (at, 0);
            while self.read < want {
                let into = self.bytes.get_mut(self.read..want).unwrap_or_default();
                let n = storage.read_at(path, at + self.read as u64, into)?;
                if n == 0 {
                    break;
                }
                self.read += n;
            }
            if self.read < len {
                return Err(ZipError::Invalid("unexpected end of file"));
            }
        }
        let from = (at - self.at) as usize;
        Ok(self.bytes.get(from..from + len))
    }
}

/// Finds the end-of-central-directory record and returns it, searching
/// backwards from the end of the file in small steps: it usually is the
/// last 22 bytes, but an archive comment may follow it.
///
/// The record taken is the one whose comment ends with the file. Only if
/// there is none (data after the archive, a damaged comment) is the last
/// one taken whose central directory lies before it, so that a signature
/// inside a comment is not mistaken for the record.
pub(super) fn find_end_record(
    storage: &dyn Storage,
    path: &str,
    size: u64,
) -> Result<[u8; EOCD_SIZE as usize], ZipError> {
    const STEP: u64 = 1024;
    if size < EOCD_SIZE {
        return Err(ZipError::Invalid("too small"));
    }
    let lowest = size.saturating_sub(EOCD_SIZE + MAX_COMMENT);
    let mut fallback = None;
    let mut end = size;
    while end > lowest {
        let start = end.saturating_sub(STEP).max(lowest);
        // Overlap by a record less one byte, so every record that starts
        // in this step is read whole.
        let len = ((end + EOCD_SIZE - 1).min(size) - start) as usize;
        let window = read_exact(storage, path, start, len)?;
        for i in (0..(end - start) as usize).rev() {
            let Some(record) = window
                .get(i..i + EOCD_SIZE as usize)
                .and_then(|r| <[u8; EOCD_SIZE as usize]>::try_from(r).ok())
            else {
                continue;
            };
            if record[..4] != [0x50, 0x4b, 0x05, 0x06] {
                continue;
            }
            let at = start + i as u64;
            let comment_end = at + EOCD_SIZE + u64::from(u16_at(&record, 20).unwrap_or(0));
            if comment_end == size {
                return Ok(record);
            }
            let cd_offset = u32_at(&record, 16).unwrap_or(0);
            let cd_end = u64::from(cd_offset) + u64::from(u32_at(&record, 12).unwrap_or(0));
            // ZIP64 keeps the central directory's place elsewhere.
            let before = cd_offset == u32::MAX || cd_end <= at;
            if before && fallback.is_none() {
                fallback = Some(record);
            }
        }
        end = start;
    }
    fallback.ok_or(ZipError::Invalid("no end of central directory"))
}
