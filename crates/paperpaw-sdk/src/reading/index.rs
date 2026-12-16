//! A page index stored on the device: the start locator of every page for
//! one book and one layout. It is built in the background and read in place,
//! so even books with thousands of pages need no RAM for it. A reader names
//! its file by the layout (see [`PageType::key`](super::PageType)), so
//! another layout has an index of its own.

use alloc::string::String;

use crate::document::Locator;
use crate::{Storage, StorageError};

const ENTRY: u64 = 8;
const SENTINEL: Locator = Locator::new(u32::MAX, u32::MAX);

/// A page looked for: the position, the index's pages then, and the page
/// (and whether it starts there).
type Found = (Locator, u32, Option<(u32, bool)>);

/// The starts of a book's pages in one layout, kept in a file of 8 bytes
/// a page (a section and an offset), complete once a last entry says so.
#[derive(Debug, Clone)]
pub struct PageIndex {
    path: String,
    /// Number of page entries (without the completion sentinel).
    pages: u32,
    complete: bool,
    /// The page found last for a position, while the index has as many
    /// pages: the status line, the chapter and going back ask for the same
    /// page several times a turn.
    found: core::cell::Cell<Option<Found>>,
}

impl PageIndex {
    /// The index in the file at `path`, as far as it goes (none yet:
    /// empty).
    pub fn open(storage: &dyn Storage, path: String) -> Self {
        let size = storage.size(&path).unwrap_or(0);
        let entries = (size / ENTRY) as u32;
        let mut index = Self {
            path,
            pages: entries,
            complete: false,
            found: core::cell::Cell::new(None),
        };
        if entries > 0 && index.entry(storage, entries - 1) == Some(SENTINEL) {
            index.pages = entries - 1;
            index.complete = true;
        }
        index
    }

    /// The pages counted so far.
    pub fn pages(&self) -> u32 {
        self.pages
    }

    /// Whether every page of the book is counted.
    pub fn is_complete(&self) -> bool {
        self.complete
    }

    /// Where page `page` (from 0) starts.
    pub fn entry(&self, storage: &dyn Storage, page: u32) -> Option<Locator> {
        let mut buf = [0u8; ENTRY as usize];
        let n = storage
            .read_at(&self.path, u64::from(page) * ENTRY, &mut buf)
            .ok()?;
        if n != buf.len() {
            return None;
        }
        let word = |i: usize| u32::from_le_bytes([buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]);
        Some(Locator::new(word(0), word(4)))
    }

    /// The last indexed page start, from which indexing continues.
    pub fn last(&self, storage: &dyn Storage) -> Option<Locator> {
        self.pages
            .checked_sub(1)
            .and_then(|page| self.entry(storage, page))
    }

    /// Appends page starts; returns `false` if the storage refused.
    pub fn append(&mut self, storage: &dyn Storage, starts: &[Locator]) -> bool {
        let mut data = alloc::vec::Vec::new();
        if self.complete
            || data
                .try_reserve_exact(starts.len().saturating_mul(ENTRY as usize))
                .is_err()
        {
            return false;
        }
        for start in starts {
            data.extend_from_slice(&start.section.to_le_bytes());
            data.extend_from_slice(&start.offset.to_le_bytes());
        }
        let mut bytes = data.as_slice();
        // Also catches a removed or replaced file between callbacks.
        let at = u64::from(self.pages) * ENTRY;
        let size = match storage.size(&self.path) {
            Ok(size) if size / ENTRY == u64::from(self.pages) => size,
            Err(StorageError::NotFound) if at == 0 => 0,
            _ => return false,
        };
        if size != at {
            match storage.truncate(&self.path, at) {
                Ok(()) => {}
                // Native storage is append-only. Complete the interrupted
                // record only when it matches the page we just laid out.
                Err(StorageError::Unsupported) => {
                    let mut buf = [0; ENTRY as usize];
                    let tail = &mut buf[..(size - at) as usize];
                    if storage.read_at(&self.path, at, tail) != Ok(tail.len())
                        || !bytes.starts_with(tail)
                    {
                        return false;
                    }
                    bytes = &bytes[tail.len()..];
                }
                Err(_) => return false,
            }
        }
        let ok = storage.append(&self.path, bytes).is_ok();
        if ok {
            self.pages += starts.len() as u32;
        }
        ok
    }

    /// Marks the index complete: the book has no more pages.
    pub fn finish(&mut self, storage: &dyn Storage) {
        if self.append(storage, &[SENTINEL]) {
            self.pages -= 1;
            self.complete = true;
        }
    }

    /// The page containing `at`: the 0-based index of the last page start
    /// at or before it, and whether `at` is exactly that start.
    pub fn locate(&self, storage: &dyn Storage, at: Locator) -> Option<(u32, bool)> {
        if let Some((before, pages, found)) = self.found.get()
            && before == at
            && pages == self.pages
        {
            return found;
        }
        let found = self.search(storage, at);
        self.found.set(Some((at, self.pages, found)));
        found
    }

    fn search(&self, storage: &dyn Storage, at: Locator) -> Option<(u32, bool)> {
        let (mut low, mut high) = (0u32, self.pages);
        while low < high {
            let mid = low + (high - low) / 2;
            if self.entry(storage, mid)? <= at {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        let page = low.checked_sub(1)?;
        Some((page, self.entry(storage, page)? == at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryStorage;

    #[test]
    fn a_torn_entry_does_not_shift_the_rest_of_the_index() {
        for n in 1..8 {
            let storage = MemoryStorage::new();
            let path = String::from("index.bin");
            let mut first = PageIndex::open(&storage, path.clone());
            assert!(first.append(&storage, &[Locator::START]));
            assert!(storage.append(&path, &[0; 8][..n]).is_ok());
            let mut again = PageIndex::open(&storage, path.clone());
            let next = Locator::new(0, 100);
            assert!(again.append(&storage, &[next]));
            again.finish(&storage);
            let reopened = PageIndex::open(&storage, path);
            assert_eq!(reopened.last(&storage), Some(next));
            assert_eq!(reopened.pages(), 2);
            assert!(reopened.is_complete());
        }
    }

    #[test]
    fn appends_locates_and_completes() {
        let storage = MemoryStorage::new();
        let path = String::from("index.bin");
        let mut index = PageIndex::open(&storage, path.clone());
        assert_eq!(index.pages(), 0);
        assert_eq!(index.locate(&storage, Locator::new(0, 5)), None);

        let starts = [
            Locator::new(0, 0),
            Locator::new(0, 100),
            Locator::new(0, 250),
        ];
        assert!(index.append(&storage, &starts));
        assert_eq!(
            index.locate(&storage, Locator::new(0, 100)),
            Some((1, true))
        );
        assert_eq!(
            index.locate(&storage, Locator::new(0, 120)),
            Some((1, false))
        );
        assert_eq!(
            index.locate(&storage, Locator::new(0, 900)),
            Some((2, false))
        );
        assert_eq!(index.last(&storage), Some(Locator::new(0, 250)));

        index.finish(&storage);
        let reopened = PageIndex::open(&storage, path);
        assert!(reopened.is_complete());
        assert_eq!(reopened.pages(), 3);
    }
}

#[cfg(test)]
mod robustness_tests;
