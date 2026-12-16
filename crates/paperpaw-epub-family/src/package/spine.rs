//! A small spine stays in memory. Larger spines are resolved in reading
//! order in bounded batches and use the same eight-byte records on disk.

use super::{BATCH, Chapter, FLUSH, Items, malformed, path, read_manifest, read_metadata};
use crate::fallible;
use alloc::{string::String, vec::Vec};
use paperpaw_sdk::{
    Storage, StorageError,
    document::{DocumentError, Metadata},
    zip::ZipArchive,
};

/// The reader requests source lengths for percentage navigation only up
/// to this many sections. Beyond that, use locators and exact page numbers.
const PROGRESS: usize = 4096;

#[derive(Debug, Clone)]
pub(crate) enum Spine {
    Small(Vec<Chapter>),
    OnCard {
        file: String,
        count: usize,
        sizes: Vec<u32>,
    },
}

pub(super) fn resolve(
    storage: &dyn Storage,
    archive: &ZipArchive,
    opf_path: &str,
    cache: &str,
    write: bool,
) -> Result<(Metadata, String, Items, Spine), DocumentError> {
    let opf = read_metadata(storage, archive, opf_path, 0)?;
    let mut items = read_manifest(storage, archive, opf_path, &opf)?;
    let mut skipped = opf.spine_ids.len();
    let references = opf.references;
    let (metadata, identifier) = (opf.metadata, opf.identifier);
    drop((opf.spine_ids, opf.names));
    let file = path(cache, "spine.bin")?;
    if write {
        storage.write(&file, &[])?;
        append(storage, &file, &items.spine)?;
    }
    let spine = if skipped == references {
        Spine::Small(core::mem::take(&mut items.spine))
    } else {
        let mut sizes = Vec::new();
        let mut count = 0;
        let mut batch = core::mem::take(&mut items.spine);
        loop {
            count += batch.len();
            if references <= PROGRESS {
                fallible::reserve_exact(&mut sizes, batch.len())?;
                sizes.extend(batch.iter().map(|chapter| chapter.size));
            }
            if skipped == references {
                break;
            }
            drop(batch);
            let next = read_metadata(storage, archive, opf_path, skipped)?;
            if next.references != references || next.spine_ids.is_empty() {
                return Err(malformed("spine changed while reading"));
            }
            skipped += next.spine_ids.len();
            batch = read_manifest(storage, archive, opf_path, &next)?.spine;
            if write {
                append(storage, &file, &batch)?;
            }
        }
        Spine::OnCard { file, count, sizes }
    };
    if spine.len() == 0 {
        return Err(malformed("empty spine"));
    }
    Ok((metadata, identifier, items, spine))
}

impl Spine {
    pub fn len(&self) -> usize {
        match self {
            Self::Small(chapters) => chapters.len(),
            Self::OnCard { count, .. } => *count,
        }
    }

    pub fn size(&self, section: usize) -> Option<u32> {
        match self {
            Self::Small(chapters) => chapters.get(section).map(|c| c.size),
            Self::OnCard { sizes, .. } => sizes.get(section).copied(),
        }
    }

    pub fn chapter(&self, storage: &dyn Storage, section: usize) -> Result<Chapter, DocumentError> {
        match self {
            Self::Small(chapters) => chapters
                .get(section)
                .copied()
                .ok_or(malformed("no such chapter")),
            Self::OnCard { file, .. } => {
                let mut record = [0; 8];
                read(storage, file, section, &mut record)?;
                Ok(decode(&record))
            }
        }
    }

    pub fn position(
        &self,
        storage: &dyn Storage,
        record: u32,
    ) -> Result<Option<u32>, DocumentError> {
        match self {
            Self::Small(chapters) => Ok(chapters
                .iter()
                .position(|c| c.record == record)
                .map(|i| i as u32)),
            Self::OnCard { file, count, .. } => {
                let mut found = None;
                scan(storage, file, *count, |i, chapter| {
                    if chapter.record == record {
                        found = Some(i as u32);
                    }
                    found.is_none()
                })?;
                Ok(found)
            }
        }
    }

    pub(super) fn load(
        storage: &dyn Storage,
        cache: &str,
        count: usize,
    ) -> Result<Option<Self>, DocumentError> {
        let file = path(cache, "spine.bin")?;
        if count == 0 || storage.size(&file).ok() != Some(count as u64 * 8) {
            return Ok(None);
        }
        if count <= BATCH {
            let mut chapters = Vec::new();
            fallible::reserve_exact(&mut chapters, count)?;
            scan(storage, &file, count, |_, c| {
                chapters.push(c);
                true
            })?;
            return Ok(Some(Self::Small(chapters)));
        }
        let mut sizes = Vec::new();
        if count <= PROGRESS {
            fallible::reserve_exact(&mut sizes, count)?;
            scan(storage, &file, count, |_, c| {
                sizes.push(c.size);
                true
            })?;
        }
        Ok(Some(Self::OnCard { file, count, sizes }))
    }
}

fn read(
    storage: &dyn Storage,
    file: &str,
    first: usize,
    bytes: &mut [u8],
) -> Result<(), StorageError> {
    let mut filled = 0;
    while filled < bytes.len() {
        let n = storage.read_at(file, first as u64 * 8 + filled as u64, &mut bytes[filled..])?;
        if n == 0 {
            return Err(StorageError::Io);
        }
        filled += n;
    }
    Ok(())
}

fn decode(c: &[u8; 8]) -> Chapter {
    Chapter {
        record: u32::from_le_bytes([c[0], c[1], c[2], c[3]]),
        size: u32::from_le_bytes([c[4], c[5], c[6], c[7]]),
    }
}

fn scan(
    storage: &dyn Storage,
    file: &str,
    count: usize,
    mut visit: impl FnMut(usize, Chapter) -> bool,
) -> Result<(), DocumentError> {
    let mut buf = [0; FLUSH];
    for start in (0..count).step_by(FLUSH / 8) {
        let bytes = &mut buf[..(count - start).min(FLUSH / 8) * 8];
        read(storage, file, start, bytes)?;
        for (i, c) in bytes.as_chunks::<8>().0.iter().enumerate() {
            if !visit(start + i, decode(c)) {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn append(storage: &dyn Storage, file: &str, spine: &[Chapter]) -> Result<(), DocumentError> {
    let mut buf = [0u8; FLUSH];
    for chapters in spine.chunks(FLUSH / 8) {
        for (record, chapter) in buf.as_chunks_mut::<8>().0.iter_mut().zip(chapters) {
            record[..4].copy_from_slice(&chapter.record.to_le_bytes());
            record[4..].copy_from_slice(&chapter.size.to_le_bytes());
        }
        storage.append(file, &buf[..chapters.len() * 8])?;
    }
    Ok(())
}
