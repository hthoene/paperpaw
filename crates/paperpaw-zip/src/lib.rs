//! A streaming ZIP reader.
//!
//! Small directories keep a hash and offset per file. Large ones keep a
//! bounded set of filters over consecutive records. Details are read from storage
//! on lookup. Entries are inflated chunk by chunk, so a large EPUB never has
//! to fit into RAM. Supports the "stored" and
//! "deflate" methods, which cover EPUB and most other ZIP-based formats.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

mod directory;
use directory::{Piece, find_end_record};

use miniz_oxide::inflate::TINFLStatus;
use miniz_oxide::inflate::core::{DecompressorOxide, decompress, inflate_flags};
use paperpaw_platform::{Storage, StorageError};

/// Size of the end-of-central-directory record without comment.
const EOCD_SIZE: u64 = 22;
/// Largest ZIP comment, which may follow the EOCD record.
const MAX_COMMENT: u64 = 0xffff;
/// Chunk size for reading compressed data (several blocks of a card).
const CHUNK: usize = 4096;
/// The deflate history: back-references reach at most this far.
const WINDOW: usize = 32 * 1024;

/// Why an archive could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ZipError {
    Storage(StorageError),
    /// Not a ZIP archive, or a damaged one.
    Invalid(&'static str),
    /// A feature this reader does not implement (encryption, ZIP64, other
    /// compression methods).
    Unsupported(&'static str),
    /// The entry is larger than allowed by the caller.
    TooLarge,
    /// Memory for buffers could not be allocated.
    OutOfMemory,
    /// A cause this build has no variant for, by its code (0: not said).
    /// Codes are listed here as they are given and never reused; a build
    /// that doesn't know one treats it as the most general failure of its
    /// kind.
    Other(u16),
}

impl fmt::Display for ZipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ZipError::Storage(e) => write!(f, "storage: {e}"),
            ZipError::Invalid(what) => write!(f, "invalid archive: {what}"),
            ZipError::Unsupported(what) => write!(f, "unsupported: {what}"),
            ZipError::TooLarge => f.write_str("entry too large"),
            ZipError::OutOfMemory => f.write_str("not enough memory"),
            ZipError::Other(code) => write!(f, "archive error {code}"),
        }
    }
}

impl core::error::Error for ZipError {}

impl From<StorageError> for ZipError {
    fn from(e: StorageError) -> Self {
        ZipError::Storage(e)
    }
}

/// Compression method of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Method {
    Stored,
    Deflate,
}

/// An entry of the central directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub method: Method,
    pub compressed_size: u32,
    pub size: u32,
    /// CRC-32 of the content, checked when it is read to its end.
    crc: u32,
    /// Offset of the local file header.
    header_offset: u32,
    /// Offset of the central directory record.
    record: u32,
}

impl Entry {
    /// Identifies the entry within its archive; see
    /// [`ZipArchive::entry_by_record`].
    pub fn record(&self) -> u32 {
        self.record
    }
}

/// An open ZIP archive.
#[derive(Debug, Clone)]
pub struct ZipArchive {
    path: String,
    /// Eight-byte slots, either sorted entries or a directory of filters.
    /// Keep the storage layout shared with interface-7 plugins.
    index: Vec<(u32, u32)>,
}

/// At most 12.76 KiB. A large directory uses one extra header slot
/// (entry count, end offset), then exactly GROUPS groups. The first
/// slot of a group gives its offset and count, the rest its Bloom filter.
const GROUPS: usize = 96;
const GROUP_SLOTS: usize = 17;
const DENSE: usize = GROUPS * GROUP_SLOTS;

type Group = [(u32, u32); GROUP_SLOTS];

enum Directory<'a> {
    Sorted(&'a [(u32, u32)]),
    Grouped {
        groups: &'a [Group],
        count: usize,
        end: u64,
    },
}

// A false positive only adds a read. Both directory forms compare
// complete names before returning an entry.
fn positions(hash: u32) -> impl Iterator<Item = (usize, u32, u32)> {
    [hash, hash.rotate_left(15)].into_iter().map(|n| {
        let slot = 1 + (n & 15) as usize;
        (slot, 1 << ((n >> 4) & 31), 1 << ((n >> 9) & 31))
    })
}

fn may_have(group: &Group, hash: u32) -> bool {
    positions(hash).all(|(i, a, b)| group[i].0 & a != 0 && group[i].1 & b != 0)
}

/// FNV-1a, to find entries without keeping their names in memory. ASCII
/// letters count as lowercase, so names that differ only in case share a
/// hash and can be found by either.
fn hash(name: &[u8]) -> u32 {
    hash_on(0x811c_9dc5, name)
}

fn hash_on(hash: u32, bytes: &[u8]) -> u32 {
    bytes.iter().fold(hash, |hash, &b| {
        (hash ^ u32::from(b.to_ascii_lowercase())).wrapping_mul(0x0100_0193)
    })
}

/// The hash of `name` as [`lossy`] makes it a `String`, without making it.
fn hash_lossy(name: &[u8]) -> u32 {
    name.utf8_chunks().fold(0x811c_9dc5, |hash, chunk| {
        let hash = hash_on(hash, chunk.valid().as_bytes());
        if chunk.invalid().is_empty() {
            hash
        } else {
            hash_on(
                hash,
                char::REPLACEMENT_CHARACTER
                    .encode_utf8(&mut [0; 4])
                    .as_bytes(),
            )
        }
    })
}

/// `bytes` as text, invalid UTF-8 replaced (as `String::from_utf8_lossy`),
/// allocated fallibly.
fn lossy(bytes: Vec<u8>) -> Result<String, ZipError> {
    let bytes = match String::from_utf8(bytes) {
        Ok(text) => return Ok(text),
        Err(e) => e.into_bytes(),
    };
    let replacement = char::REPLACEMENT_CHARACTER.len_utf8();
    let len = bytes
        .utf8_chunks()
        .map(|c| {
            c.valid().len()
                + if c.invalid().is_empty() {
                    0
                } else {
                    replacement
                }
        })
        .sum();
    let mut text = String::new();
    text.try_reserve_exact(len)
        .map_err(|_| ZipError::OutOfMemory)?;
    for chunk in bytes.utf8_chunks() {
        text.push_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            text.push(char::REPLACEMENT_CHARACTER);
        }
    }
    Ok(text)
}

/// The CRC-32 of ZIP entries, over `data` continuing `crc`. A byte at a
/// time: its table takes 1 KiB of flash, made when compiling, for half
/// the work of going half a byte at a time.
fn crc32(crc: u32, data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut crc = i as u32;
            let mut bit = 0;
            while bit < 8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
                bit += 1;
            }
            table[i] = crc;
            i += 1;
        }
        table
    };
    let mut crc = !crc;
    for &byte in data {
        crc = (crc >> 8) ^ TABLE[((crc ^ u32::from(byte)) & 0xff) as usize];
    }
    !crc
}

/// Size of a central directory record without name, extra and comment.
const RECORD: usize = 46;

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn read_exact(
    storage: &dyn Storage,
    path: &str,
    offset: u64,
    len: usize,
) -> Result<Vec<u8>, ZipError> {
    let mut buf = Vec::new();
    buf.try_reserve_exact(len)
        .map_err(|_| ZipError::OutOfMemory)?;
    buf.resize(len, 0);
    let mut filled = 0;
    while filled < len {
        let n = storage.read_at(path, offset + filled as u64, &mut buf[filled..])?;
        if n == 0 {
            return Err(ZipError::Invalid("unexpected end of file"));
        }
        filled += n;
    }
    Ok(buf)
}

/// Fills `into` from `offset` and tells how much was there: less than
/// `into` holds where the file ends before.
fn read_into(
    storage: &dyn Storage,
    path: &str,
    offset: u64,
    into: &mut [u8],
) -> Result<usize, ZipError> {
    let mut filled = 0;
    while let Some(rest) = into.get_mut(filled..).filter(|rest| !rest.is_empty()) {
        let n = storage.read_at(path, offset + filled as u64, rest)?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

/// A zero-filled buffer, or [`ZipError::OutOfMemory`].
fn zeroed(len: usize) -> Result<Vec<u8>, ZipError> {
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(len)
        .map_err(|_| ZipError::OutOfMemory)?;
    buffer.resize(len, 0);
    Ok(buffer)
}

/// Bytes of the central directory read at once while it is indexed: a read
/// is a call to the host and a look at the card (about 2 ms on the X4,
/// #250), and a record with its name is some 60 bytes.
const DIRECTORY: usize = 2048;
/// A record and a name of up to 82 bytes: what a lookup reads at once.
const NAMED: usize = 128;

impl ZipArchive {
    /// Reads the central directory of the archive at `path`, a piece of
    /// it at a time, so even large directories need little memory.
    pub fn open(storage: &dyn Storage, path: &str) -> Result<ZipArchive, ZipError> {
        Self::open_in_pieces(storage, path, DIRECTORY)
    }

    /// [`ZipArchive::open`], the directory read `piece` bytes at a time.
    fn open_in_pieces(
        storage: &dyn Storage,
        path: &str,
        piece: usize,
    ) -> Result<ZipArchive, ZipError> {
        let size = storage.size(path)?;
        let record = find_end_record(storage, path, size)?;
        let truncated = ZipError::Invalid("truncated");
        let count = u16_at(&record, 10).ok_or(truncated.clone())?;
        let cd_size = u32_at(&record, 12).ok_or(truncated.clone())?;
        let cd_offset = u32_at(&record, 16).ok_or(truncated)?;
        if count == 0xffff || cd_offset == 0xffff_ffff {
            return Err(ZipError::Unsupported("ZIP64"));
        }
        let cd_end = u64::from(cd_offset) + u64::from(cd_size);
        if cd_end > size {
            return Err(ZipError::Invalid("central directory out of range"));
        }

        let count = usize::from(count);
        let mut at = u64::from(cd_offset);
        let file = (storage, path, cd_end);
        let mut piece = Piece::new(piece.min(cd_size as usize))?;
        let index = if count <= DENSE {
            let mut index = Vec::new();
            index
                .try_reserve_exact(count)
                .map_err(|_| ZipError::OutOfMemory)?;
            for _ in 0..count {
                let offset = at as u32;
                let hashed = piece.next_hash(file, &mut at)?;
                index.push((hashed, offset));
            }
            paperpaw_sort::sort_unstable(&mut index);
            index
        } else {
            let end = u32::try_from(cd_end).map_err(|_| ZipError::Unsupported("ZIP64"))?;
            let mut index = Vec::new();
            index
                .try_reserve_exact(DENSE + 1)
                .map_err(|_| ZipError::OutOfMemory)?;
            index.push((count as u32, end));
            for i in 0..GROUPS {
                let n = (i + 1) * count / GROUPS - i * count / GROUPS;
                let mut group = [(0, 0); GROUP_SLOTS];
                group[0] = (at as u32, n as u32);
                for _ in 0..n {
                    for (slot, a, b) in positions(piece.next_hash(file, &mut at)?) {
                        group[slot].0 |= a;
                        group[slot].1 |= b;
                    }
                }
                index.extend_from_slice(&group);
            }
            index
        };
        let mut owned = String::new();
        owned
            .try_reserve_exact(path.len())
            .map_err(|_| ZipError::OutOfMemory)?;
        owned.push_str(path);
        Ok(ZipArchive { path: owned, index })
    }

    fn directory(&self) -> Directory<'_> {
        if self.index.len() <= DENSE {
            return Directory::Sorted(&self.index);
        }
        let (count, end) = self.index[0];
        let (groups, _) = self.index[1..].as_chunks::<GROUP_SLOTS>();
        Directory::Grouped {
            groups,
            count: count as usize,
            end: u64::from(end),
        }
    }

    /// Number of entries.
    pub fn len(&self) -> usize {
        match self.directory() {
            Directory::Sorted(entries) => entries.len(),
            Directory::Grouped { count, .. } => count,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// All entries, read from the central directory one at a time (in no
    /// particular order), e.g. to list the images of a comic archive.
    pub fn entries<'a>(
        &'a self,
        storage: &'a dyn Storage,
    ) -> impl Iterator<Item = Result<Entry, ZipError>> + 'a {
        let mut at = match self.directory() {
            Directory::Sorted(_) => 0,
            Directory::Grouped { groups, .. } => groups[0][0].0,
        };
        (0..self.len()).map(move |i| match self.directory() {
            Directory::Sorted(entries) => self.entry_by_record(storage, entries[i].1),
            Directory::Grouped { .. } => {
                let offset = at;
                let (head, name) = self.record(storage, offset)?;
                let width = [28, 30, 32].iter().fold(RECORD as u32, |n, &pos| {
                    n + u32::from(u16_at(&head, pos).unwrap_or(0))
                });
                at = offset.saturating_add(width);
                entry(&head, name, offset)
            }
        })
    }

    /// The entry named `name` (the path inside the archive), read from the
    /// central directory. Without an entry of exactly that name, one whose
    /// name differs only in the case of ASCII letters is taken, as links in
    /// books made on systems that ignore case may not match their files.
    pub fn entry(&self, storage: &dyn Storage, name: &str) -> Result<Option<Entry>, ZipError> {
        let wanted = hash(name.as_bytes());
        let mut folded = None;
        let mut check = |offset| {
            let (head, found) = self.record(storage, offset)?;
            if found == name {
                return entry(&head, found, offset).map(Some);
            }
            if folded.is_none() && found.eq_ignore_ascii_case(name) {
                folded = Some((head, found, offset));
            }
            Ok(None)
        };
        match self.directory() {
            Directory::Sorted(entries) => {
                let first = entries.partition_point(|&(h, _)| h < wanted);
                for &(h, offset) in &entries[first..] {
                    if h != wanted {
                        break;
                    }
                    if let Some(found) = check(offset)? {
                        return Ok(Some(found));
                    }
                }
            }
            Directory::Grouped { groups, end, .. } => {
                let mut piece = Piece::new(DIRECTORY)?;
                let file = (storage, self.path.as_str(), end);
                for group in groups.iter().filter(|g| may_have(g, wanted)) {
                    let (offset, records) = group[0];
                    let mut at = u64::from(offset);
                    for _ in 0..records {
                        let offset = at as u32;
                        if piece.next_hash(file, &mut at)? == wanted
                            && let Some(found) = check(offset)?
                        {
                            return Ok(Some(found));
                        }
                    }
                }
            }
        }
        folded
            .map(|(head, found, offset)| entry(&head, found, offset))
            .transpose()
    }

    /// The entry whose [`Entry::record`] is `offset`, a compact way to
    /// remember entries without their names.
    pub fn entry_by_record(&self, storage: &dyn Storage, offset: u32) -> Result<Entry, ZipError> {
        let (head, name) = self.record(storage, offset)?;
        entry(&head, name, offset)
    }

    /// The central directory record at `offset`: its fixed part and the
    /// entry's name (invalid UTF-8 replaced), in one read where the name
    /// is of usual length.
    fn record(
        &self,
        storage: &dyn Storage,
        offset: u32,
    ) -> Result<([u8; RECORD], String), ZipError> {
        // Read on the stack: the name is kept by callers (a comic's page
        // list holds thousands), so it takes exactly its own length.
        let mut read = [0u8; NAMED];
        let got = read_into(storage, &self.path, u64::from(offset), &mut read)?;
        let read = read.get(..got).unwrap_or_default();
        let head: [u8; RECORD] = read
            .get(..RECORD)
            .and_then(|head| head.try_into().ok())
            .ok_or(ZipError::Invalid("unexpected end of file"))?;
        if u32_at(&head, 0) != Some(0x0201_4b50) {
            return Err(ZipError::Invalid("bad central directory entry"));
        }
        let name_len = usize::from(u16_at(&head, 28).unwrap_or(0));
        let name = match read.get(RECORD..RECORD + name_len) {
            Some(name) => {
                let mut exact = Vec::new();
                exact
                    .try_reserve_exact(name_len)
                    .map_err(|_| ZipError::OutOfMemory)?;
                exact.extend_from_slice(name);
                exact
            }
            None => {
                let after = u64::from(offset) + RECORD as u64;
                read_exact(storage, &self.path, after, name_len)?
            }
        };
        Ok((head, lossy(name)?))
    }

    /// Where a stored (uncompressed) entry's bytes are in the archive file,
    /// as `(offset, length)`, to read them in place; `None` for compressed
    /// entries.
    pub fn stored_range(
        &self,
        storage: &dyn Storage,
        entry: &Entry,
    ) -> Result<Option<(u64, u64)>, ZipError> {
        if entry.method != Method::Stored {
            return Ok(None);
        }
        let offset = self.data_offset(storage, entry)?;
        Ok(Some((offset, u64::from(entry.size))))
    }

    /// The path of the archive file.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Offset of an entry's data, after its local header.
    fn data_offset(&self, storage: &dyn Storage, entry: &Entry) -> Result<u64, ZipError> {
        let header = read_exact(storage, &self.path, u64::from(entry.header_offset), 30)?;
        if u32_at(&header, 0) != Some(0x0403_4b50) {
            return Err(ZipError::Invalid("bad local header"));
        }
        let name_len = u16_at(&header, 26).unwrap_or(0);
        let extra_len = u16_at(&header, 28).unwrap_or(0);
        Ok(u64::from(entry.header_offset) + 30 + u64::from(name_len) + u64::from(extra_len))
    }

    /// Streams the uncompressed content of `entry` to `sink` in chunks.
    /// The sink returns `false` to stop early.
    ///
    /// Inflating needs about 10 KiB of decoder state plus a window that
    /// holds the entry, at most 32 KiB (the deflate history); small entries
    /// such as package documents therefore need very little memory.
    ///
    /// Content that turns out longer than the entry's size is an error as
    /// soon as it does, so the window always holds what it refers back to;
    /// content that is shorter, or whose checksum is wrong, is an error at
    /// its end, where the stream would end.
    pub fn stream(
        &self,
        storage: &dyn Storage,
        entry: &Entry,
        sink: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<(), ZipError> {
        let mut reader = self.reader(storage, entry)?;
        loop {
            let chunk = reader.chunk(storage)?;
            if chunk.is_empty() || !sink(chunk) {
                return Ok(());
            }
        }
    }

    /// The uncompressed content of `entry`, to be read a piece at a time
    /// (needing what [`ZipArchive::stream`] needs while it lives).
    pub fn reader(
        &self,
        storage: &dyn Storage,
        entry: &Entry,
    ) -> Result<EntryReader<'_>, ZipError> {
        let offset = self.data_offset(storage, entry)?;
        let remaining = u64::from(entry.compressed_size);
        // Largest first: the window is the one large piece (the 32 KiB
        // history for a long entry), and after the small ones took a part of
        // the largest free block it found no room where there was enough
        // (#250). An entry that fits the deflate history is inflated whole
        // into a window of exactly its size (#248: an 8.1 KiB package
        // document no longer takes 16 KiB); a longer one wraps through the
        // full history (a power of two).
        let inflate = match entry.method {
            Method::Stored => None,
            Method::Deflate => {
                let window = zeroed((entry.size as usize).clamp(1, WINDOW))?;
                let mut decoder: Vec<DecompressorOxide> = Vec::new();
                decoder
                    .try_reserve_exact(1)
                    .map_err(|_| ZipError::OutOfMemory)?;
                // Made in place: built as a value first, its 10 KB would
                // be on the stack, deep in the opening of a book.
                decoder.resize_with(1, DecompressorOxide::default);
                Some((decoder, window))
            }
        };
        let input = zeroed(CHUNK.min(remaining as usize).max(1))?;
        Ok(EntryReader {
            path: &self.path,
            offset,
            remaining,
            input,
            start: 0,
            end: 0,
            inflate,
            position: 0,
            ready: 0,
            left: 0,
            done: false,
            size: u64::from(entry.size),
            crc: entry.crc,
            made: 0,
            made_crc: 0,
        })
    }

    /// Reads a whole entry, refusing entries larger than `limit` bytes.
    pub fn read(
        &self,
        storage: &dyn Storage,
        entry: &Entry,
        limit: usize,
    ) -> Result<Vec<u8>, ZipError> {
        if entry.size as usize > limit {
            return Err(ZipError::TooLarge);
        }
        let mut data = Vec::new();
        data.try_reserve_exact(entry.size as usize)
            .map_err(|_| ZipError::OutOfMemory)?;
        let mut too_large = false;
        self.stream(storage, entry, &mut |chunk| {
            if data.len() + chunk.len() > limit {
                too_large = true;
                return false;
            }
            data.extend_from_slice(chunk);
            true
        })?;
        if too_large {
            return Err(ZipError::TooLarge);
        }
        Ok(data)
    }
}

/// The content of an entry read a piece at a time, inflated where it is
/// compressed (see [`ZipArchive::reader`]).
pub struct EntryReader<'a> {
    path: &'a str,
    /// Where the compressed data goes on, and how much of it is left.
    offset: u64,
    remaining: u64,
    /// Compressed bytes at `start..end` while inflating. Holds the output
    /// for stored entries and the final window after DEFLATE finishes.
    input: Vec<u8>,
    start: usize,
    end: usize,
    /// Inflating: the decoder and its window (the deflate history).
    inflate: Option<(Vec<DecompressorOxide>, Vec<u8>)>,
    /// Where the window is written next.
    position: usize,
    /// Bytes at hand, not yet taken: `left` from `ready` on, in the window
    /// when inflating, else in `input`.
    ready: usize,
    left: usize,
    done: bool,
    /// The entry's size and checksum, and those of the content so far.
    size: u64,
    crc: u32,
    made: u64,
    made_crc: u32,
}

impl fmt::Debug for EntryReader<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntryReader")
            .field("path", &self.path)
            .field("remaining", &self.remaining)
            .finish_non_exhaustive()
    }
}

impl EntryReader<'_> {
    /// Reads more compressed data.
    fn fill(&mut self, storage: &dyn Storage) -> Result<(), ZipError> {
        let n = (self.remaining as usize).min(self.input.len());
        let read = storage.read_at(self.path, self.offset, &mut self.input[..n])?;
        if read == 0 {
            return Err(ZipError::Invalid("unexpected end of file"));
        }
        self.offset += read as u64;
        self.remaining -= read as u64;
        self.start = 0;
        self.end = read;
        Ok(())
    }

    /// Makes bytes ready unless some are, or the entry is at its end.
    fn more(&mut self, storage: &dyn Storage) -> Result<(), ZipError> {
        while self.left == 0 && !self.done {
            if self.inflate.is_none() {
                if self.remaining == 0 {
                    self.done = true;
                } else {
                    self.fill(storage)?;
                    (self.ready, self.left) = (0, self.end);
                    self.made += self.end as u64;
                    self.made_crc = crc32(self.made_crc, &self.input[..self.end]);
                }
                continue;
            }
            if self.start == self.end && self.remaining > 0 {
                self.fill(storage)?;
            }
            let Some((decoder, window)) = &mut self.inflate else {
                break;
            };
            let whole = window.len() < WINDOW || self.size == WINDOW as u64;
            let mut flags = if self.remaining > 0 {
                inflate_flags::TINFL_FLAG_HAS_MORE_INPUT
            } else {
                0
            };
            if whole {
                flags |= inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
            }
            let (status, consumed, written) = decompress(
                &mut decoder[0],
                &self.input[self.start..self.end],
                window,
                self.position,
                flags,
            );
            self.start += consumed;
            (self.ready, self.left) = (self.position, written);
            self.made += written as u64;
            if self.made > self.size {
                return Err(ZipError::Invalid("entry longer than its size"));
            }
            self.made_crc = crc32(
                self.made_crc,
                &window[self.position..self.position + written],
            );
            self.position = if whole {
                self.position + written
            } else {
                (self.position + written) & (window.len() - 1)
            };
            match status {
                TINFLStatus::Done => {
                    // Let the consumer use the decoder's memory while it
                    // parses the last chunk (often the entire chapter).
                    self.done = true;
                    self.input = core::mem::take(window);
                    self.inflate = None;
                }
                // A whole window that is full and, asked again, still wants
                // to write: the content is longer than the entry's size. A
                // first answer of "more output" only says the decoder has
                // not yet seen the end of the stream.
                TINFLStatus::HasMoreOutput
                    if whole && self.position == window.len() && written == 0 =>
                {
                    return Err(ZipError::Invalid("entry longer than its size"));
                }
                TINFLStatus::HasMoreOutput => {}
                TINFLStatus::NeedsMoreInput if self.remaining > 0 || self.start < self.end => {}
                TINFLStatus::NeedsMoreInput => {
                    return Err(ZipError::Invalid("truncated deflate data"));
                }
                _ => return Err(ZipError::Invalid("corrupt deflate data")),
            }
        }
        if self.left == 0 && self.done {
            if self.made != self.size {
                return Err(ZipError::Invalid("entry shorter than its size"));
            }
            if self.made_crc != self.crc {
                return Err(ZipError::Invalid("checksum mismatch"));
            }
        }
        Ok(())
    }

    /// The bytes at hand.
    fn at_hand(&self, n: usize) -> &[u8] {
        let range = self.ready..self.ready + n;
        match &self.inflate {
            Some((_, window)) => &window[range],
            None => &self.input[range],
        }
    }

    /// The bytes the next [`Self::chunk`] would yield, without consuming
    /// them. A decoder can inspect a header and continue with this reader.
    pub fn peek(&mut self, storage: &dyn Storage) -> Result<&[u8], ZipError> {
        self.more(storage)?;
        Ok(self.at_hand(self.left))
    }

    /// The next bytes of the entry, as many as are at hand; empty at its
    /// end.
    pub fn chunk(&mut self, storage: &dyn Storage) -> Result<&[u8], ZipError> {
        self.more(storage)?;
        let n = core::mem::take(&mut self.left);
        Ok(self.at_hand(n))
    }

    /// Reads the next bytes into `out`; how many, 0 at the end.
    pub fn read(&mut self, storage: &dyn Storage, out: &mut [u8]) -> Result<usize, ZipError> {
        self.more(storage)?;
        let n = self.left.min(out.len());
        out[..n].copy_from_slice(self.at_hand(n));
        self.ready += n;
        self.left -= n;
        Ok(n)
    }
}

/// The entry described by the central directory record `head` (see
/// [`ZipArchive::record`]).
fn entry(head: &[u8], name: String, record: u32) -> Result<Entry, ZipError> {
    let bad = ZipError::Invalid("bad central directory entry");
    let field = |at| u32_at(head, at).ok_or(bad.clone());
    let flags = u16_at(head, 8).ok_or(bad.clone())?;
    let method = match u16_at(head, 10).ok_or(bad.clone())? {
        0 => Method::Stored,
        8 => Method::Deflate,
        _ => return Err(ZipError::Unsupported("compression method")),
    };
    if flags & 1 != 0 {
        return Err(ZipError::Unsupported("encrypted entries"));
    }
    let (compressed_size, size) = (field(20)?, field(24)?);
    // Stored content is read by either size.
    if method == Method::Stored && compressed_size != size {
        return Err(bad);
    }
    Ok(Entry {
        name,
        method,
        compressed_size,
        size,
        crc: field(16)?,
        header_offset: field(42)?,
        record,
    })
}

/// Builds ZIP archives in memory, for tests of ZIP-based formats.
#[cfg(any(test, feature = "testing"))]
pub mod testing {
    use alloc::string::String;
    use alloc::vec::Vec;

    /// Collects files and writes a ZIP archive. `deflate` compresses with
    /// the given level; otherwise entries are stored.
    #[derive(Debug, Default)]
    pub struct ZipBuilder {
        files: Vec<(String, Vec<u8>, bool)>,
    }

    impl ZipBuilder {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn stored(mut self, name: &str, data: impl Into<Vec<u8>>) -> Self {
            self.files.push((String::from(name), data.into(), false));
            self
        }

        pub fn deflated(mut self, name: &str, data: impl Into<Vec<u8>>) -> Self {
            self.files.push((String::from(name), data.into(), true));
            self
        }

        pub fn build(&self) -> Vec<u8> {
            let mut out = Vec::new();
            let mut central = Vec::new();
            for (name, data, deflate) in &self.files {
                let payload = if *deflate {
                    miniz_oxide::deflate::compress_to_vec(data, 6)
                } else {
                    data.clone()
                };
                let method: u16 = if *deflate { 8 } else { 0 };
                let crc = super::crc32(0, data).to_le_bytes();
                let offset = out.len() as u32;
                let mut header = Vec::new();
                header.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
                header.extend_from_slice(&20u16.to_le_bytes());
                header.extend_from_slice(&0u16.to_le_bytes());
                header.extend_from_slice(&method.to_le_bytes());
                header.extend_from_slice(&[0; 4]); // time, date
                header.extend_from_slice(&crc);
                header.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                header.extend_from_slice(&(data.len() as u32).to_le_bytes());
                header.extend_from_slice(&(name.len() as u16).to_le_bytes());
                header.extend_from_slice(&0u16.to_le_bytes());
                out.extend_from_slice(&header);
                out.extend_from_slice(name.as_bytes());
                out.extend_from_slice(&payload);

                central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
                central.extend_from_slice(&20u16.to_le_bytes());
                central.extend_from_slice(&20u16.to_le_bytes());
                central.extend_from_slice(&0u16.to_le_bytes());
                central.extend_from_slice(&method.to_le_bytes());
                central.extend_from_slice(&[0; 4]); // time, date
                central.extend_from_slice(&crc);
                central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
                central.extend_from_slice(&(data.len() as u32).to_le_bytes());
                central.extend_from_slice(&(name.len() as u16).to_le_bytes());
                central.extend_from_slice(&[0; 12]); // extra, comment, disk, attrs
                central.extend_from_slice(&offset.to_le_bytes());
                central.extend_from_slice(name.as_bytes());
            }
            let cd_offset = out.len() as u32;
            out.extend_from_slice(&central);
            out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
            out.extend_from_slice(&[0; 4]);
            let count = self.files.len() as u16;
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            out.extend_from_slice(&(central.len() as u32).to_le_bytes());
            out.extend_from_slice(&cd_offset.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::ZipBuilder;
    use super::*;
    use alloc::borrow::ToOwned;
    use alloc::string::ToString;
    use paperpaw_platform::DirEntry;

    #[test]
    fn names_made_text_match_the_lossy_conversion_and_its_hash() {
        let names: [&[u8]; 6] = [
            b"",
            b"plain.txt",
            "Gr\u{f6}\u{df}e.txt".as_bytes(),
            b"bad\xff\xfe.txt",
            b"\xe2\x82",
            b"a\xc3(b\xf0\x9f\x98",
        ];
        for name in names {
            let expected = String::from_utf8_lossy(name);
            assert_eq!(lossy(name.to_vec()).unwrap(), expected, "{name:?}");
            assert_eq!(hash_lossy(name), hash(expected.as_bytes()), "{name:?}");
        }
    }

    /// A single-file storage for tests.
    struct OneFile(Vec<u8>);

    impl Storage for OneFile {
        fn read_at(&self, _: &str, offset: u64, buf: &mut [u8]) -> Result<usize, StorageError> {
            let start = (offset as usize).min(self.0.len());
            let n = buf.len().min(self.0.len() - start);
            buf[..n].copy_from_slice(&self.0[start..start + n]);
            Ok(n)
        }
        fn size(&self, _: &str) -> Result<u64, StorageError> {
            Ok(self.0.len() as u64)
        }
        fn write(&self, _: &str, _: &[u8]) -> Result<(), StorageError> {
            Err(StorageError::Unsupported)
        }
        fn append(&self, _: &str, _: &[u8]) -> Result<(), StorageError> {
            Err(StorageError::Unsupported)
        }
        fn list(&self, _: &str, _: &mut dyn FnMut(DirEntry<'_>)) -> Result<(), StorageError> {
            Ok(())
        }
        fn remove(&self, _: &str) -> Result<(), StorageError> {
            Ok(())
        }
    }

    #[test]
    fn reads_stored_and_deflated_entries() {
        let big: String = (0..20_000)
            .map(|i| (b'a' + (i % 26) as u8) as char)
            .collect();
        let zip = ZipBuilder::new()
            .stored("mimetype", "application/epub+zip")
            .deflated("OEBPS/big.txt", big.clone())
            .build();
        let storage = OneFile(zip);
        let archive = ZipArchive::open(&storage, "x.zip").unwrap();
        assert_eq!(archive.len(), 2);
        assert_eq!(archive.entry(&storage, "missing").unwrap(), None);

        let mimetype = archive.entry(&storage, "mimetype").unwrap().unwrap();
        assert_eq!(
            archive.read(&storage, &mimetype, 100).unwrap(),
            b"application/epub+zip"
        );
        let entry = archive.entry(&storage, "OEBPS/big.txt").unwrap().unwrap();
        let entry = &entry;
        assert_eq!(entry.method, Method::Deflate);
        assert!(entry.compressed_size < entry.size);
        let data = archive.read(&storage, entry, 1 << 20).unwrap();
        assert_eq!(data, big.as_bytes());
        assert_eq!(archive.read(&storage, entry, 100), Err(ZipError::TooLarge));

        // Streaming can stop early.
        let mut seen = 0;
        archive
            .stream(&storage, entry, &mut |chunk| {
                seen += chunk.len();
                false
            })
            .unwrap();
        assert!(seen > 0 && seen <= WINDOW);
    }

    #[test]
    fn entries_read_a_piece_at_a_time() {
        // Longer than the window: it wraps while read.
        let big: Vec<u8> = (0..100_000u32)
            .map(|i| ((i * 7 % 251) ^ (i / 1000)) as u8)
            .collect();
        let zip = ZipBuilder::new()
            .stored("a.bin", big.clone())
            .deflated("b.bin", big.clone())
            .build();
        let storage = OneFile(zip);
        let archive = ZipArchive::open(&storage, "x.zip").unwrap();
        for name in ["a.bin", "b.bin"] {
            let entry = archive.entry(&storage, name).unwrap().unwrap();
            let mut reader = archive.reader(&storage, &entry).unwrap();
            let mut out = Vec::new();
            // Pieces of odd sizes, as a decoder asks for them.
            for size in [1usize, 7, 4096, 333].iter().cycle() {
                let mut piece = alloc::vec![0u8; *size];
                let n = reader.read(&storage, &mut piece).unwrap();
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&piece[..n]);
            }
            assert_eq!(out, big, "{name}");
            assert_eq!(reader.read(&storage, &mut [0; 8]).unwrap(), 0);
        }
    }

    /// Where the central directory records of `zip` start.
    fn records(zip: &[u8]) -> Vec<usize> {
        zip.windows(4)
            .enumerate()
            .filter(|(_, w)| *w == [0x50, 0x4b, 0x01, 0x02])
            .map(|(i, _)| i)
            .collect()
    }

    /// Adds `delta` to the little-endian `u32` at `at`.
    fn shift_u32(zip: &mut [u8], at: usize, delta: i64) {
        let value = u32::from_le_bytes(zip[at..at + 4].try_into().unwrap());
        let value = (i64::from(value) + delta) as u32;
        zip[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn text(len: u32) -> Vec<u8> {
        (0..len).map(|i| b'a' + (i % 26) as u8).collect()
    }

    /// Bytes that do not compress (a fixed xorshift): long literal runs.
    fn noise(len: u32) -> Vec<u8> {
        let mut x: u32 = 0x9e37_79b9;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect()
    }

    #[test]
    fn entries_of_every_size_inflate_whole_or_through_the_history() {
        // Small entries go into a window of their exact size, longer ones
        // wrap through the 32 KiB history (#248): both read back whole,
        // read at once and streamed, around every edge.
        let mut sizes: Vec<u32> = (0..300).collect();
        sizes.extend([511, 512, 513, 4095, 4096, 4097, 8191, 8192, 8193]);
        sizes.extend([32_767, 32_768, 32_769, 65_536, 70_001]);
        for len in sizes {
            for data in [text(len), noise(len)] {
                let zip = ZipBuilder::new().deflated("d", data.clone()).build();
                let storage = OneFile(zip);
                let archive = ZipArchive::open(&storage, "x.zip").unwrap();
                let entry = archive.entry(&storage, "d").unwrap().unwrap();
                assert_eq!(
                    archive.read(&storage, &entry, 1 << 20).unwrap(),
                    data,
                    "{len}"
                );
                let mut streamed = Vec::new();
                archive
                    .stream(&storage, &entry, &mut |chunk| {
                        streamed.extend_from_slice(chunk);
                        true
                    })
                    .unwrap();
                assert_eq!(streamed, data, "{len}");
            }
        }
    }

    #[test]
    fn the_last_window_outlives_the_decoder() {
        let data = text(8192);
        let storage = OneFile(ZipBuilder::new().deflated("d", data.clone()).build());
        let archive = ZipArchive::open(&storage, "x.zip").unwrap();
        let entry = archive.entry(&storage, "d").unwrap().unwrap();
        let mut reader = archive.reader(&storage, &entry).unwrap();
        assert_eq!(reader.peek(&storage).unwrap(), data);
        let mut first = [0; 1];
        assert_eq!(reader.read(&storage, &mut first).unwrap(), 1);
        assert!(reader.inflate.is_none());
        assert_eq!(first[0], data[0]);
        assert_eq!(reader.chunk(&storage).unwrap(), &data[1..]);
        assert!(reader.chunk(&storage).unwrap().is_empty());
    }

    #[test]
    fn an_empty_last_block_after_a_full_window_is_read() {
        // zlib's flushes end a stream with an empty block once all content
        // is out: the whole window is full by then and must still take it.
        let stored_abc = [0x00, 0x03, 0x00, 0xfc, 0xff, b'a', b'b', b'c'];
        for last in [&[0x01, 0x00, 0x00, 0xff, 0xff][..], &[0x03, 0x00][..]] {
            let mut payload = stored_abc.to_vec();
            payload.extend_from_slice(last);
            // A stored entry of the payload, then made a deflated one of "abc".
            let mut zip = ZipBuilder::new().stored("d", payload.clone()).build();
            let central = records(&zip)[0];
            let crc = crc32(0, b"abc").to_le_bytes();
            for (method, crc_at, size_at) in
                [(8, 14, 22), (central + 10, central + 16, central + 24)]
            {
                zip[method..method + 2].copy_from_slice(&8u16.to_le_bytes());
                zip[crc_at..crc_at + 4].copy_from_slice(&crc);
                zip[size_at..size_at + 4].copy_from_slice(&3u32.to_le_bytes());
            }
            let storage = OneFile(zip);
            let archive = ZipArchive::open(&storage, "x.zip").unwrap();
            let entry = archive.entry(&storage, "d").unwrap().unwrap();
            assert_eq!(entry.method, Method::Deflate);
            assert_eq!(archive.read(&storage, &entry, 100).unwrap(), b"abc");
        }
    }

    #[test]
    fn checksums_are_checked_at_the_end() {
        let zip = ZipBuilder::new()
            .stored("s.txt", text(5000))
            .deflated("d.txt", text(5000))
            .build();
        let storage = OneFile(zip.clone());
        let archive = ZipArchive::open(&storage, "x.zip").unwrap();
        for name in ["s.txt", "d.txt"] {
            let entry = archive.entry(&storage, name).unwrap().unwrap();
            assert_eq!(archive.read(&storage, &entry, 1 << 20).unwrap(), text(5000));
        }

        // A changed byte in the stored entry; the checksum of the deflated one.
        let mut damaged = zip;
        damaged[30 + 5 + 100] ^= 1;
        let deflated = records(&damaged)[1];
        damaged[deflated + 16] ^= 1;
        let storage = OneFile(damaged);
        let archive = ZipArchive::open(&storage, "x.zip").unwrap();
        for name in ["s.txt", "d.txt"] {
            let entry = archive.entry(&storage, name).unwrap().unwrap();
            assert_eq!(
                archive.read(&storage, &entry, 1 << 20),
                Err(ZipError::Invalid("checksum mismatch")),
                "{name}"
            );
            // Readers that stop before the end do not check.
            archive.stream(&storage, &entry, &mut |_| false).unwrap();
        }
    }

    #[test]
    fn sizes_are_checked() {
        let zip = ZipBuilder::new()
            .stored("s.txt", text(5000))
            .deflated("d.txt", text(5000))
            .build();
        // The deflated entry claims to be longer, then shorter (so that it
        // would outgrow a window sized by its claim) than it is.
        for delta in [1, -1, -4900] {
            let mut zip = zip.clone();
            let deflated = records(&zip)[1];
            shift_u32(&mut zip, deflated + 24, delta);
            let storage = OneFile(zip);
            let archive = ZipArchive::open(&storage, "x.zip").unwrap();
            let entry = archive.entry(&storage, "d.txt").unwrap().unwrap();
            assert!(
                matches!(
                    archive.read(&storage, &entry, 1 << 20),
                    Err(ZipError::Invalid(_))
                ),
                "{delta}"
            );
        }
        // A stored entry whose two sizes differ.
        let mut zip = zip.clone();
        let stored = records(&zip)[0];
        shift_u32(&mut zip, stored + 24, -10);
        let storage = OneFile(zip);
        let archive = ZipArchive::open(&storage, "x.zip").unwrap();
        assert!(matches!(
            archive.entry(&storage, "s.txt"),
            Err(ZipError::Invalid(_))
        ));
    }

    #[test]
    fn names_differing_in_case_are_found() {
        let zip = ZipBuilder::new()
            .stored("OEBPS/Text/Chapter1.xhtml", "one")
            .stored("a.txt", "small")
            .stored("A.txt", "capital")
            .build();
        let storage = OneFile(zip);
        let archive = ZipArchive::open(&storage, "x.zip").unwrap();
        let found = |name| {
            archive
                .entry(&storage, name)
                .unwrap()
                .map(|entry| entry.name)
        };
        assert_eq!(
            found("oebps/text/chapter1.XHTML").as_deref(),
            Some("OEBPS/Text/Chapter1.xhtml")
        );
        // The exact name first.
        assert_eq!(found("a.txt").as_deref(), Some("a.txt"));
        assert_eq!(found("A.txt").as_deref(), Some("A.txt"));
        assert_eq!(found("b.txt"), None);
    }

    #[test]
    fn names_that_are_not_utf8_are_found_as_listed() {
        let mut zip = ZipBuilder::new().stored("x?.txt", "data").build();
        for at in 0..zip.len() - 5 {
            if &zip[at..at + 6] == b"x?.txt" {
                zip[at + 1] = 0xff;
            }
        }
        let storage = OneFile(zip);
        let archive = ZipArchive::open(&storage, "x.zip").unwrap();
        let listed = archive.entries(&storage).next().unwrap().unwrap();
        assert_eq!(listed.name, "x\u{fffd}.txt");
        let found = archive.entry(&storage, &listed.name).unwrap();
        assert_eq!(found, Some(listed));
    }

    #[test]
    fn records_are_checked() {
        let storage = OneFile(ZipBuilder::new().stored("a.txt", "a").build());
        let archive = ZipArchive::open(&storage, "x.zip").unwrap();
        // Offset 0 holds a local header, not a central directory record.
        assert!(matches!(
            archive.entry_by_record(&storage, 0),
            Err(ZipError::Invalid(_))
        ));
    }

    #[test]
    fn end_record_inside_the_comment_is_not_taken() {
        let mut zip = ZipBuilder::new().stored("a.txt", "a").build();
        // A comment that holds what looks like an empty archive's record.
        let mut comment = b"see ".to_vec();
        comment.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        comment.extend_from_slice(&[0; 18]);
        comment.extend_from_slice(b" end");
        let len = zip.len();
        zip[len - 2..].copy_from_slice(&(comment.len() as u16).to_le_bytes());
        zip.extend_from_slice(&comment);
        let storage = OneFile(zip);
        let archive = ZipArchive::open(&storage, "x.zip").unwrap();
        assert_eq!(archive.len(), 1);
    }

    #[test]
    fn crc32_matches_zip() {
        assert_eq!(crc32(0, b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32(crc32(0, b"1234"), b"56789"), 0xcbf4_3926);
        assert_eq!(crc32(0, b""), 0);
        assert_eq!(
            crc32(0, b"The quick brown fox jumps over the lazy dog"),
            0x414f_a339
        );
        // As going bit by bit, over every byte value.
        let data: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        let mut bitwise = !0u32;
        for &byte in &data {
            bitwise ^= u32::from(byte);
            for _ in 0..8 {
                bitwise = if bitwise & 1 == 1 {
                    (bitwise >> 1) ^ 0xedb8_8320
                } else {
                    bitwise >> 1
                };
            }
        }
        assert_eq!(crc32(0, &data), !bitwise);
    }

    /// [`OneFile`], its reads counted.
    struct Counted(OneFile, core::cell::Cell<usize>);

    impl Storage for Counted {
        fn read_at(&self, p: &str, offset: u64, buf: &mut [u8]) -> Result<usize, StorageError> {
            self.1.set(self.1.get() + 1);
            self.0.read_at(p, offset, buf)
        }
        fn size(&self, p: &str) -> Result<u64, StorageError> {
            self.0.size(p)
        }
        fn write(&self, _: &str, _: &[u8]) -> Result<(), StorageError> {
            Err(StorageError::Unsupported)
        }
        fn append(&self, _: &str, _: &[u8]) -> Result<(), StorageError> {
            Err(StorageError::Unsupported)
        }
        fn list(&self, _: &str, _: &mut dyn FnMut(DirEntry<'_>)) -> Result<(), StorageError> {
            Ok(())
        }
        fn remove(&self, _: &str) -> Result<(), StorageError> {
            Ok(())
        }
    }

    /// An archive of 180 entries as a book has them, one of a name longer
    /// than a piece of the directory, and its names.
    fn a_books_archive() -> (Vec<u8>, Vec<String>) {
        let mut names: Vec<String> = (0..179)
            .map(|i| alloc::format!("OEBPS/Text/chapter-{i:03}.xhtml"))
            .collect();
        names.insert(90, "long/".to_owned() + &"n".repeat(3000));
        let mut builder = ZipBuilder::new();
        for name in &names {
            builder = builder.stored(name, name.as_bytes().to_vec());
        }
        (builder.build(), names)
    }

    #[test]
    fn large_directories_keep_exact_names_and_record_offsets() {
        let mut zip = ZipBuilder::new().stored("FIRST", b"A");
        for i in 0..4097 {
            zip = zip.stored(&alloc::format!("{i}.xhtml"), b"B");
        }
        let storage = OneFile(zip.stored("first", b"C").build());
        let archive = ZipArchive::open(&storage, "large.zip").unwrap();
        assert_eq!(archive.len(), 4099);
        let Directory::Grouped { groups, .. } = archive.directory() else {
            panic!()
        };
        assert!(groups.len() <= GROUPS);
        for (i, item) in archive.entries(&storage).enumerate() {
            let item = item.unwrap();
            if i % 31 == 0 || i > 4096 {
                assert_eq!(archive.entry(&storage, &item.name).unwrap(), Some(item));
            }
        }
        assert_eq!(
            archive.entry(&storage, "FiRsT").unwrap().unwrap().name,
            "FIRST"
        );
        assert!(archive.entry(&storage, "missing").unwrap().is_none());
    }

    /// Indexing a book's archive took two reads an entry, each a call to
    /// the host: 358 of the 746 reads of a first opening on the X4 (#250).
    #[test]
    fn the_directory_is_indexed_a_piece_at_a_time_not_an_entry() {
        let (zip, names) = a_books_archive();
        let storage = Counted(OneFile(zip), core::cell::Cell::new(0));
        let archive = ZipArchive::open(&storage, "x.zip").unwrap();
        // The end record, 11 KB of directory by 2 KiB, the long name.
        let reads = storage.1.get();
        assert!(reads <= 12, "{reads} reads to index 180 entries");
        // The same index whatever the piece, down to a record alone.
        for piece in [RECORD, 64, NAMED, 512, 100_000] {
            let other = ZipArchive::open_in_pieces(&storage, "x.zip", piece).unwrap();
            assert_eq!(other.index, archive.index, "pieces of {piece}");
        }
        for name in &names {
            let entry = archive.entry(&storage, name).unwrap().unwrap();
            assert_eq!(&entry.name, name);
            assert_eq!(
                archive.read(&storage, &entry, 4096).unwrap(),
                name.as_bytes()
            );
        }
    }

    #[test]
    fn an_entry_is_looked_up_in_one_read_and_a_long_name_in_two() {
        let (zip, names) = a_books_archive();
        let storage = Counted(OneFile(zip), core::cell::Cell::new(0));
        let archive = ZipArchive::open(&storage, "x.zip").unwrap();
        // (The last entries, with less than `NAMED` bytes after them, take
        // one more read, which finds the file's end.)
        for (name, reads) in [(&names[0], 1), (&names[150], 1), (&names[90], 2)] {
            storage.1.set(0);
            let entry = archive.entry(&storage, name).unwrap().unwrap();
            assert_eq!(&entry.name, name);
            assert_eq!(storage.1.get(), reads, "{}", &name[..20]);
            storage.1.set(0);
            assert_eq!(archive.entry_by_record(&storage, entry.record), Ok(entry));
            assert_eq!(storage.1.get(), reads);
        }
    }

    /// Names are kept by callers: a comic's page list holds thousands and
    /// budgets by their length, so none may keep the read buffer's room.
    #[test]
    fn an_entrys_name_takes_no_more_room_than_its_length() {
        let (zip, names) = a_books_archive();
        let storage = OneFile(zip);
        let archive = ZipArchive::open(&storage, "x.zip").unwrap();
        let entry = archive.entry(&storage, &names[0]).unwrap().unwrap();
        assert_eq!(entry.name.capacity(), entry.name.len());
        let mut listed = 0;
        for entry in archive.entries(&storage) {
            let name = entry.unwrap().name;
            assert_eq!(name.capacity(), name.len(), "{}", &name[..20]);
            listed += 1;
        }
        assert_eq!(listed, names.len());
    }

    #[test]
    fn a_directory_cut_off_is_told_not_read_past_the_file() {
        let (zip, _) = a_books_archive();
        // The end record put after a directory that ends early: its last
        // entries are not there.
        let end = zip.len() - EOCD_SIZE as usize;
        let mut cut = zip[..end - 2000].to_vec();
        let mut record = zip[end..].to_vec();
        let shorter = u32_at(&record, 12).unwrap() - 2000;
        record[12..16].copy_from_slice(&shorter.to_le_bytes());
        cut.extend_from_slice(&record);
        for piece in [RECORD, DIRECTORY] {
            let storage = Counted(OneFile(cut.clone()), core::cell::Cell::new(0));
            assert!(matches!(
                ZipArchive::open_in_pieces(&storage, "x.zip", piece),
                Err(ZipError::Invalid(_))
            ));
        }
    }

    #[test]
    fn rejects_non_zip_data() {
        let storage = OneFile(b"this is not a zip archive at all, sorry".to_vec());
        assert!(matches!(
            ZipArchive::open(&storage, "x"),
            Err(ZipError::Invalid(_))
        ));
        let _ = "x".to_owned().to_string();
    }
}
