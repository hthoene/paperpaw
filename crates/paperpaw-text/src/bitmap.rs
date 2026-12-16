//! Pre-rendered bitmap font packs (`.ppfp`).
//!
//! Packs hold glyph bitmaps for a set of pixel sizes ("strikes"). They are
//! read in place (on devices that map flash into the address space they use
//! no RAM at all) and need no floating-point work at runtime.
//!
//! # Format (version 1, little endian)
//!
//! ```text
//! header   12 bytes  "PPFP", version u8, 3 reserved, strike count u16, reserved u16
//! strikes  32 bytes  size (1/4 px) u16, reserved u16, ascent, descent,
//!   each             line height (all i32, 1/64 px), glyph count u32,
//!                    glyph table offset u32, bitmap offset u32, reserved u32
//! glyphs   20 bytes  code point u32, advance i32 (1/64 px), left i16, top i16,
//!   each, sorted     width u16, height u16, data offset u32 (from bitmap offset)
//! bitmaps            4-bit coverage, two pixels per byte, rows padded
//! kerning            optional, see below
//! ```
//!
//! A glyph's key ("code point" above) is a Unicode scalar value. A glyph
//! that has no code point (an Indic conjunct, a Khmer or Burmese stack, a
//! ligature beyond Unicode's presentation forms) takes a key in the
//! supplementary private-use planes 15 and 16 (U+F0000 to U+FFFFD,
//! U+100000 to U+10FFFD), numbered by the pack's builder; only a
//! substitution (slots 3 and 4, below) gives such a key, while text keeps
//! its own code points. The private-use area of the first plane (U+E000 to
//! U+F8FF) is the icons'. The keys of every table (anchors, kerning,
//! substitutions) are such keys too.
//!
//! A strike's flags (the reserved field after its size): bit 0, its bitmaps
//! are stored packed (`packed.rs`); bit 1, its glyphs are in **cells**, and
//! the cell's size in 8 bytes in the bits above (flags >> 2). A strike of
//! cells has, where the bitmaps are, one cell of that size for each glyph in
//! the order of the glyph table: the glyph's left i16, top i16, width u16,
//! height u16, advance i32 (as in its record), then its bitmap, zeros up to
//! the cell's size. The few glyphs whose bitmap is larger than a cell holds
//! (the cell is sized for 99 of 100) have the head only, and their bitmaps
//! follow the last cell. A glyph's record points at its bitmap, in its cell
//! (the cell's place times its size, and 12) or after the cells, so that a
//! reader that does not know cells reads the pack as any other. A pack read
//! a glyph at a time from a card (see `stored.rs`) finds a cell by
//! arithmetic and gets metrics and bitmap in one read; `PackBuilder::cells`
//! makes them, for packs of thousands of characters.
//!
//! The first strike's last reserved field is the offset of the pack's
//! kerning table (0: none), which holds pairs of characters and how much
//! they move the second one, in classes (see `kern_table.rs`). Readers
//! made before it ignore the field, and packs made before it read
//! without kerning: the version stays 1.
//!
//! # Deflated bitmaps
//!
//! A pack a firmware carries may have the bitmaps of some of its glyphs
//! deflated in blocks (the version byte has its top bit set; `deflated.rs`
//! has the layout). Only the kernel reads such a pack, through its glyph
//! cache; the packs of cards and stores are never made so.
//!
//! # Tables (version 2)
//!
//! A pack of version 2 is one of version 1 with a directory of eight
//! `u32` offsets of tables (0: absent) right after its strikes' headers.
//! A pack without tables is written as version 1, which every reader
//! reads. The slots ([`BitmapFont::ANCHORS`] and on):
//!
//! ```text
//! 0  anchors              where marks sit on letters and on marks
//!                         (below)
//! 1  mark-to-mark anchors the same format, for a mark on a mark where
//!                         it differs from slot 0 (not written yet: slot
//!                         0 holds both)
//! 2  scripts              the scripts the pack is for and their line
//!                         metrics (below)
//! 3  language forms       keys a language draws as other keys (below)
//! 4  substitutions        keys drawn as other keys, as several, several
//!                         as one (below)
//! 5  vertical metrics     for vertical lines
//! 6  words                Thai words, where lines break between
//!                         them (below)
//! 7  next directory       eight more offsets, slots 8 to 15, the same way
//! ```
//!
//! Every table starts with a version byte, three reserved bytes and its
//! length in bytes (`u32`, these eight included); a reader skips a table
//! whose version it does not know. The format of slot 5 is given with its
//! first version.
//!
//! Anchors (version 1), per strike, as packs are per size:
//!
//! ```text
//! head       8 bytes   version 1, 3 reserved, length u32
//! strikes    4 bytes   per strike of the pack: offset of its part u32
//!   each               (from the table's start)
//! part       4 bytes   key count u32, then per key, sorted by key:
//! keys      12 bytes   key u32, anchors' offset u32 (from the table's
//!   each               start), anchor count u8, attach class u8
//!                      (a mark's: the class of the anchor it sits on;
//!                      255 for a letter), 2 reserved
//! anchors    3 bytes   class u8, x i8, y i8 (pixels from the pen and
//!   each               the baseline, y down)
//! ```
//!
//! An anchor's class (its low seven bits) is the font's: the pack builder
//! numbers the classes of the font's mark lookups in their order. Its high
//! bit marks a mark's own point, where it is held; without it, the point
//! is where marks of the class are held on the key (a letter, or a mark
//! others sit on). A mark lists its own points in the order they are
//! tried, and is drawn where one meets the same class on the mark before
//! it, else on its letter; where none meets, its ink is centred over the
//! letter's. A part may list every glyph of its strike, in their order
//! (those without anchors with none): a key's record is then where its
//! glyph's is. The builder writes anchors for Arabic, Hebrew, Bengali and
//! Devanagari.
//! Anchors are whole pixels in an `i8`: one past ±127 px (a mark more
//! than about 90 px from its letter's pen, so at sizes far beyond 48 px)
//! is left out, and its mark centred.
//!
//! This meaning of version 1 is fixed with plugin interface 5, before any
//! pack with anchors was published (packs of PaperPaw 0.5 have none); a
//! change of it takes a table of version 2, which readers of version 1
//! skip.
//!
//! Scripts (version 1):
//!
//! ```text
//! head       8 bytes   version 1, 3 reserved, length u32
//! count      4 bytes   script count u8, 3 reserved
//! scripts    4 bytes   script u8 (its index in paperpaw_lang::scripts(),
//!   each               from 1), 3 reserved, then per strike of the
//!                      pack: ascent i32, descent i32 (1/64 px)
//! ```
//!
//! Substitutions (version 1), slot 4, and language forms, slot 3, in the
//! same format: slot 3's features (OpenType `locl`) apply first, then slot
//! 4's. Only what a shaper reads, in the manner of OpenType's GSUB:
//!
//! ```text
//! head       8 bytes   version 1, 3 reserved, length u32
//! count      4 bytes   feature count u16, skip set count u16
//! features  16 bytes   tag [u8; 4] (an OpenType feature tag: half, blwf,
//!   each               pres, liga, locl ...), script u8 (its index in
//!                      paperpaw_lang::scripts(), from 1; 0: any), flags
//!                      u8 (bit 0: on unless the text turns it off;
//!                      others reserved), 2 reserved, language [u8; 4]
//!                      (its code in ASCII, zero-padded; all zero: any),
//!                      offset u32 of its lookup list
//! lookups    4 bytes   lookup count u16, 2 reserved, then per lookup
//!                      8 bytes: kind u8, skip set u8 (0: none, else its
//!                      number in the list at the end, from 1), entry count
//!                      u16, offset u32 of its entries
//! kind 1     8 bytes   single: key u32, drawn as key u32; sorted by key
//!   each
//! kind 2     4 bytes   ligature: offset u32 of each entry, sorted by
//!   each               their first key, of the same first key the longest
//!                      first; an entry: length u8 (2 to 16), 3 reserved,
//!                      keys u32 x length, drawn as key u32
//! kind 3     4 bytes   multiple (one key drawn as several): offset u32 of
//!   each               each entry, sorted by their key; an entry: key
//!                      u32, count u8 (1 to 16), 3 reserved, keys u32 x
//!                      count
//! kind 4     8 bytes   contextual (OpenType GSUB 5 and 6): key u32, offset
//!   each               u32 of a rule that starts at that key; sorted by
//!                      key, a key's rules in the order they are tried. A
//!                      rule: backtrack, input (its first key counted) and
//!                      lookahead counts and its record count (u8 each,
//!                      up to 16), then the offsets u32 of the key sets
//!                      before (nearest first), of the input after its
//!                      first key and after, then its records: u32 each,
//!                      its place in the input in the top byte, the offset
//!                      of a lookup's record (8 bytes, of kind 1 to 3, 6) in
//!                      the others. A key set: count u16, 2 reserved,
//!                      keys u32 x count, sorted
//! kind 5     -         contextual by classes (OpenType's format 2), the
//!                      entry count the number of classes the first key
//!                      may have: offsets u32 of the class definitions
//!                      before, of the input and after (0: none), of the
//!                      key set of the keys it starts at, then per class of
//!                      the first key the offset u32 of its rules (0:
//!                      none). Rules: count u16, 2 reserved, offset u32 of
//!                      each; a rule: the four counts as kind 4's, the
//!                      classes u8 before, of the input after its first
//!                      key and after, its records as kind 4's. A class
//!                      definition: count u16, 2 reserved, per key key u32
//!                      and class u16, sorted by key (a key not listed is
//!                      of class 0)
//! kind 6     -         multiple whose keys are each drawn as the same
//!                      keys around it (a space before a letter): the
//!                      offset u32 of the key set of the keys it draws,
//!                      how many keys go before and after (u8 each), 2
//!                      reserved, those keys u32 (before, then after);
//!                      the entry count is the key set's
//! skip sets  4 bytes   at the table's end: the offset u32 of each key set
//!   each               a lookup passes over (marks it ignores, OpenType's
//!                      lookup flags), the skip set count of them
//! ```
//!
//! A lookup with a skip set neither applies to its keys nor counts them:
//! a ligature joins the keys around them (which follow it), a rule's keys
//! before, in and after its input are those it does not pass over. A
//! table made before skip sets has none (its bytes there are 0).
//! Offsets are from the table's start. Features apply in their order and
//! each one's lookups in theirs, a lookup to the whole text before the
//! next. A reader skips a lookup of a kind it does not know (new kinds,
//! such as contextual rules, need no new version), a feature of another
//! script or language, and the table of a version it does not know. Of
//! the ligatures that start at a key, the first that matches is made.
//! The lookups a rule applies are of kinds 1 to 3 and 6, each at its
//! place once, in their order. Bengali, Devanagari, Khmer, Lao, Tibetan
//! and Myanmar packs carry
//! such a table (`crate::indic`), which their shaper applies feature by
//! feature, each where the script puts it.
//!
//! Version 2 is version 1 compact, for a table of less than 64 KiB: keys
//! and offsets of 2 bytes (the head, the features and the lookups'
//! records as in version 1), no reserved bytes after a count (of a key
//! set, a class definition, the rules by classes, a ligature's length, a
//! multiple's keys) and a rule's record of 3 bytes (its place in the
//! input u8, the offset u16). A key below 0xD800 is that character's;
//! from 0xD800 a glyph's without code point (`GLYPHS` and the key less
//! 0xD800), from 0xE800 a mark's (`MARKS` and the key less 0xE800). The
//! Indic packs' tables are of version 2.
//!
//! Words (version 1), slot 6: the words of a script written without
//! spaces between them (Thai, Lao, Khmer, Burmese), where the line breaker may
//! break a line (`crate::linebreak`), as `tools/thai-dictionary.py` and
//! `tools/word-table.py` write them:
//!
//! ```text
//! head       8 bytes   version 1, script u8 (0 Thai, 1 Lao, 2 Khmer,
//!                      3 Myanmar), 2 reserved, length u32
//! counts     4 bytes   word count u16, block count u16 (a block per 16
//!                      words)
//! blocks     2 bytes   offset u16 of each block from the first's start
//!   each
//! words      -         sorted by their letters, each one byte: its code
//!                      point less its block's first (U+0E00, U+0E80,
//!                      U+1780); a word: one byte, the letters it
//!                      shares with the word before in its high four bits
//!                      (0 for a block's first) and the count (1 to 15) of
//!                      those that follow in its low four, then those
//! ```
//!
//! A word has 1 to 15 letters. Per script, the first pack opened with the
//! table holds it in memory from when text of the script is first broken
//! into lines until the pack is trimmed or closed.

use alloc::borrow::Cow;
use alloc::vec::Vec;
use core::fmt;

use crate::anchors::{self, Anchors};
#[cfg(feature = "kernel")]
use crate::deflated::Deflated;
use crate::deflated::{COLD, VERSION_FLAG};
use crate::font::{FontError, LineMetrics};
use crate::glyph::{Glyph, GlyphRef};
use crate::kern_table;

const MAGIC: &[u8; 4] = b"PPFP";
/// Packs made before PaperPaw had its name (the same format): still read.
const OLD_MAGIC: &[u8; 4] = b"QIFP"; // before PPFP
const VERSION: u8 = 1;
/// A pack with a directory of tables.
const VERSION_TABLES: u8 = 2;
const HEADER: usize = 12;
/// The directory's slots, and its size.
const SLOTS: usize = 8;
const DIRECTORY: usize = SLOTS * 4;
/// A table's head: version, three reserved bytes, length.
const TABLE_HEAD: usize = 8;
const STRIKE: usize = 32;
const RECORD: usize = 20;
/// The strike's flag (the reserved field after its size): its bitmaps are
/// stored packed (`crate::packed`); 0, as before, as 4-bit coverage.
pub(crate) const STRIKE_PACKED: u16 = 1;
/// The strike's flag for cells: every glyph of it has a cell of one size
/// holding its metrics and bitmap, so that a pack read from a card gets a
/// glyph in one read (see [`PackBuilder::cells`]).
pub(crate) const STRIKE_CELLS: u16 = 2;
/// What a cell holds before the bitmap: left, top, width, height (2 bytes
/// each) and the advance (4 bytes, as in the glyph record).
pub(crate) const CELL_HEAD: usize = 12;
/// The unit of a cell's size in the flags, in bytes.
pub(crate) const CELL_UNIT: usize = 8;
/// The most units a cell may have (the flags' 14 bits; 128 KiB less 8):
/// a pack whose glyphs need more is made without cells.
const MAX_CELL_UNITS: usize = (u16::MAX >> 2) as usize;
/// Where in the first strike's header the kerning table's offset is.
const KERNING: usize = HEADER + 28;

/// A bitmap font pack.
#[derive(Clone)]
pub struct BitmapFont {
    data: Cow<'static, [u8]>,
    strikes: u16,
    /// Where the bitmaps are, where the pack carries them deflated
    /// (`deflated.rs`).
    #[cfg(feature = "kernel")]
    deflated: Option<Deflated>,
}

impl fmt::Debug for BitmapFont {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BitmapFont")
            .field("bytes", &self.data.len())
            .field("strikes", &self.strikes)
            .finish()
    }
}

/// A view of one strike's header.
#[derive(Debug, Clone, Copy)]
struct Strike {
    size: f32,
    metrics: LineMetrics,
    glyphs: usize,
    glyph_table: usize,
    bitmaps: usize,
}

impl BitmapFont {
    pub fn is_pack(data: &[u8]) -> bool {
        data.starts_with(MAGIC) || data.starts_with(OLD_MAGIC)
    }

    /// Validates the pack's structure.
    pub fn new(data: impl Into<Cow<'static, [u8]>>) -> Result<BitmapFont, FontError> {
        let data = data.into();
        if !Self::is_pack(&data) || data.len() < HEADER {
            return Err(FontError::Invalid);
        }
        let version = data[4] & !VERSION_FLAG;
        if version != VERSION && version != VERSION_TABLES {
            return Err(FontError::UnsupportedVersion);
        }
        // Deflated bitmaps: for a program that inflates them (the kernel's).
        #[cfg(feature = "kernel")]
        let deflated = if data[4] & VERSION_FLAG != 0 {
            Some(Deflated::of(&data).ok_or(FontError::Invalid)?)
        } else {
            None
        };
        #[cfg(not(feature = "kernel"))]
        if data[4] & VERSION_FLAG != 0 {
            return Err(FontError::UnsupportedVersion);
        }
        let strikes = u16_at(&data, 8).ok_or(FontError::Invalid)?;
        let font = BitmapFont {
            data,
            strikes,
            #[cfg(feature = "kernel")]
            deflated,
        };
        if strikes == 0 {
            return Err(FontError::Invalid);
        }
        for i in 0..usize::from(strikes) {
            let strike = font.strike(i).ok_or(FontError::Invalid)?;
            // Checked: on 32-bit chips a large count would wrap.
            let end = strike
                .glyphs
                .checked_mul(RECORD)
                .and_then(|table| table.checked_add(strike.glyph_table));
            if end.is_none_or(|end| end > font.data.len()) || strike.bitmaps > font.data.len() {
                return Err(FontError::Invalid);
            }
        }
        Ok(font)
    }

    /// The slot of the anchors table (see the module's documentation).
    pub const ANCHORS: usize = 0;
    /// The slot of the mark-to-mark anchors table.
    pub const MARK_ANCHORS: usize = 1;
    /// The slot of the scripts table: scripts and their line metrics.
    pub const SCRIPTS: usize = 2;
    /// The slot of the language forms table.
    pub const LANGUAGE_FORMS: usize = 3;
    /// The slot of the contextual substitutions table.
    pub const SUBSTITUTIONS: usize = 4;
    /// The slot of the vertical metrics table.
    pub const VERTICAL: usize = 5;
    /// The slot of the next directory: slots 8 to 15.
    pub const NEXT: usize = 7;

    /// Table `slot` of the pack (see the module's documentation), from
    /// its head to its end, if it has one whole: read in place.
    pub fn table(&self, slot: usize) -> Option<&[u8]> {
        if self.data.get(4).map(|version| version & !VERSION_FLAG) != Some(VERSION_TABLES) {
            return None;
        }
        let mut directory = HEADER.checked_add(usize::from(self.strikes) * STRIKE)?;
        let mut slot = slot;
        // Slots past 7 through the next directories, at most a few.
        for _ in 0..4 {
            if slot < Self::NEXT {
                let at = u32_at(&self.data, directory.checked_add(slot * 4)?)? as usize;
                return table_at(&self.data, at);
            }
            let next = u32_at(&self.data, directory.checked_add(Self::NEXT * 4)?)? as usize;
            if next == 0 || next.checked_add(DIRECTORY)? > self.data.len() {
                return None;
            }
            directory = next;
            slot -= SLOTS;
        }
        None
    }

    /// Available sizes in pixels.
    pub fn sizes(&self) -> impl Iterator<Item = f32> + '_ {
        (0..usize::from(self.strikes)).filter_map(|i| self.strike(i).map(|s| s.size))
    }

    /// The largest size text can be set in, in pixels: of the sizes with
    /// every character (not those made large for a few, a clock's).
    pub fn largest_size(&self) -> Option<f32> {
        let strikes = || (0..usize::from(self.strikes)).filter_map(|i| self.strike(i));
        let full = strikes().map(|s| s.glyphs).max()?;
        strikes()
            .filter(|s| s.glyphs >= full)
            .map(|s| s.size)
            .reduce(f32::max)
    }

    fn strike(&self, index: usize) -> Option<Strike> {
        let base = HEADER + index * STRIKE;
        let d = &self.data;
        Some(Strike {
            size: f32::from(u16_at(d, base)?) / 4.0,
            metrics: LineMetrics {
                ascent: q6(i32_at(d, base + 4)?),
                descent: q6(i32_at(d, base + 8)?),
                line_height: q6(i32_at(d, base + 12)?),
            },
            glyphs: u32_at(d, base + 16)? as usize,
            glyph_table: u32_at(d, base + 20)? as usize,
            bitmaps: u32_at(d, base + 24)? as usize,
        })
    }

    /// The index of the strike closest to `size`, in whole numbers as the
    /// pack keeps sizes (quarter pixels): asked for every character drawn
    /// or measured, on chips that reckon in floats slowly.
    fn nearest_index(&self, size: f32) -> Option<usize> {
        self.nearest_quarters((size * 4.0) as i32)
    }

    /// The index of the strike closest to `wanted` quarter pixels; of two
    /// as close, the smaller, whatever their order in the pack.
    fn nearest_quarters(&self, wanted: i32) -> Option<usize> {
        (0..usize::from(self.strikes))
            .filter_map(|i| Some((i, i32::from(u16_at(&self.data, HEADER + i * STRIKE)?))))
            .min_by_key(|&(_, quarters)| (quarters.abs_diff(wanted), quarters))
            .map(|(i, _)| i)
    }

    /// The strike closest to `wanted` quarter pixels (as
    /// [`BitmapFont::nearest_quarters`]), its number of glyphs and the
    /// largest number any strike has, in one pass over the strikes.
    fn nearest_and_full(&self, wanted: i32) -> Option<(usize, usize, usize)> {
        let mut nearest: Option<(usize, (u32, u16), usize)> = None;
        let mut full = 0;
        for i in 0..usize::from(self.strikes) {
            let base = HEADER + i * STRIKE;
            // `new` read every strike's header: only the count is needed.
            let glyphs = u32_at(&self.data, base + 16).map_or(0, |n| n as usize);
            full = full.max(glyphs);
            let Some(quarters) = u16_at(&self.data, base) else {
                continue;
            };
            // Of two as close, the smaller (as `nearest_quarters`).
            let distance = (i32::from(quarters).abs_diff(wanted), quarters);
            if nearest.is_none_or(|(_, closest, _)| distance < closest) {
                nearest = Some((i, distance, glyphs));
            }
        }
        nearest.map(|(i, _, glyphs)| (i, glyphs, full))
    }

    /// The strike closest to `size`.
    fn nearest(&self, size: f32) -> Option<Strike> {
        self.strike(self.nearest_index(size)?)
    }

    pub fn line_metrics(&self, size: f32) -> LineMetrics {
        self.nearest(size)
            .map_or(LineMetrics::fallback(size), |s| s.metrics)
    }

    /// Where a strike's glyphs are: their number, their table and their
    /// bitmaps (what finding a glyph needs, without the metrics).
    fn tables(&self, index: usize) -> Option<Tables> {
        let base = HEADER + index * STRIKE;
        let d = &self.data;
        Some(Tables {
            size: f32::from(u16_at(d, base)?) / 4.0,
            glyphs: u32_at(d, base + 16)? as usize,
            glyph_table: u32_at(d, base + 20)? as usize,
            bitmaps: u32_at(d, base + 24)? as usize,
            packed: u16_at(d, base + 2)? & STRIKE_PACKED != 0,
        })
    }

    fn record(&self, strike: &Tables, ch: char) -> Option<usize> {
        let target = ch as u32;
        // Most packs start with the printable ASCII characters, one after
        // the other: where the record at the character's place is its own,
        // it is the one the search finds, as codes are sorted and unique.
        if let Some(index) = target.checked_sub(0x20)
            && target < 0x7f
            && (index as usize) < strike.glyphs
        {
            let offset = strike.glyph_table + index as usize * RECORD;
            if u32_at(&self.data, offset) == Some(target) {
                return Some(offset);
            }
        }
        let (mut low, mut high) = (0usize, strike.glyphs);
        while low < high {
            let mid = (low + high) / 2;
            let offset = strike.glyph_table + mid * RECORD;
            let code = u32_at(&self.data, offset)?;
            match code.cmp(&target) {
                core::cmp::Ordering::Less => low = mid + 1,
                core::cmp::Ordering::Greater => high = mid,
                core::cmp::Ordering::Equal => return Some(offset),
            }
        }
        None
    }

    pub fn has_char(&self, ch: char) -> bool {
        self.nearest_quarters(0)
            .and_then(|i| self.tables(i))
            .is_some_and(|strike| self.record(&strike, ch).is_some())
    }

    /// The size `text` is drawn at when asked for `size`, at a strike
    /// that has every character of the pack (the sizes text is drawn at),
    /// or, for a `display` (a clock's time, a number, drawn large alone),
    /// also at a large strike made for a few characters where it has all
    /// of `text`'s: the nearest of those, one size for the whole text.
    pub fn size_for(&self, size: f32, text: &str, display: bool) -> f32 {
        let wanted = (size * 4.0) as i32;
        let Some((nearest, glyphs, full)) = self.nearest_and_full(wanted) else {
            return size;
        };
        // Most strikes have every character: nothing to look up.
        if glyphs >= full {
            return size;
        }
        let count = |i: usize| self.tables(i).map_or(0, |t| t.glyphs);
        let has_all = |i: usize| {
            display
                && self.tables(i).is_some_and(|tables| {
                    text.chars()
                        .all(|ch| ch == ' ' || self.record(&tables, ch).is_some())
                })
        };
        if has_all(nearest) {
            return size;
        }
        (0..usize::from(self.strikes))
            .filter(|&i| has_all(i) || count(i) >= full)
            .filter_map(|i| Some((i, i32::from(u16_at(&self.data, HEADER + i * STRIKE)?))))
            .min_by_key(|&(_, quarters)| quarters.abs_diff(wanted))
            .map_or(size, |(_, quarters)| quarters as f32 / 4.0)
    }

    /// Where marks sit on `ch` at the strike nearest to `size`, the one
    /// its glyph is drawn from (see [`crate::anchors`]): read in place.
    pub(crate) fn anchors(&self, ch: char, size: f32) -> Anchors {
        let Some(table) = self.table(Self::ANCHORS) else {
            return Anchors::NONE;
        };
        let Some((strike, record)) = self.nearest_index(size).and_then(|i| {
            let tables = self.tables(i)?;
            Some((
                i,
                self.record(&tables, ch)?.checked_sub(tables.glyph_table)? / RECORD,
            ))
        }) else {
            return Anchors::NONE;
        };
        anchors::find(table, strike, ch, record)
    }

    /// The strike nearest to `size` that has `ch`, and its record: for a
    /// character a large strike made for a few characters lacks (a
    /// clock's digits, drawn large alone).
    fn nearest_with(&self, size: f32, ch: char) -> Option<(Tables, usize)> {
        let wanted = (size * 4.0) as i32;
        (0..usize::from(self.strikes))
            .filter_map(|i| {
                let quarters = i32::from(u16_at(&self.data, HEADER + i * STRIKE)?);
                let tables = self.tables(i)?;
                let record = self.record(&tables, ch)?;
                Some(((quarters.abs_diff(wanted), quarters), tables, record))
            })
            .min_by_key(|(distance, ..)| *distance)
            .map(|(_, tables, record)| (tables, record))
    }

    /// The glyph for `ch` at the strike nearest to `size`; where that
    /// strike lacks it (a large one made for digits), at the nearest that
    /// has it. Missing characters fall back to U+FFFD, then `?`.
    pub fn glyph(&self, ch: char, size: f32) -> GlyphRef<'_> {
        match self.locate(ch, size) {
            Some(found) => self.glyph_of(found),
            None => GlyphRef {
                format: crate::glyph::COVERAGE4,
                left: 0,
                top: 0,
                width: 0,
                height: 0,
                advance: 0.0,
                data: &[],
            },
        }
    }

    /// The glyph `found` (by [`BitmapFont::locate`]), its bitmap read in
    /// place. A cold glyph of a pack with deflated bitmaps (`deflated.rs`)
    /// has none to give here: the glyph cache inflates it, so that what this
    /// gives of it is its metrics, enough to measure.
    pub(crate) fn glyph_of(&self, found: Located) -> GlyphRef<'_> {
        let data = if found.cold {
            Some(&[][..])
        } else if found.format == crate::glyph::PACKED4 {
            // The data does not bound the decoding, the size does.
            self.data.get(found.start..)
        } else {
            found
                .start
                .checked_add(found.len)
                .and_then(|end| self.data.get(found.start..end))
        };
        match data {
            Some(data) => GlyphRef {
                format: found.format,
                advance: found.advance,
                left: found.left,
                top: found.top,
                width: found.width,
                height: found.height,
                data,
            },
            // Damaged: nothing, as ever.
            None => GlyphRef {
                format: crate::glyph::COVERAGE4,
                left: 0,
                top: 0,
                width: 0,
                height: 0,
                advance: 0.0,
                data: &[],
            },
        }
    }

    /// Where the glyph for `ch` at `size` is (see [`BitmapFont::glyph`] for
    /// the strike and the character it falls back to); `None` where the
    /// pack has none or it is damaged.
    pub(crate) fn locate(&self, ch: char, size: f32) -> Option<Located> {
        let nearest = self.nearest_index(size).and_then(|i| self.tables(i))?;
        let (strike, offset) = match self.record(&nearest, ch) {
            Some(record) => (nearest, record),
            None => self.nearest_with(size, ch).or_else(|| {
                let fallback = ['\u{fffd}', '?']
                    .into_iter()
                    .find_map(|c| self.nearest_with(size, c))?;
                Some(fallback)
            })?,
        };
        let d = &self.data;
        let width = u16_at(d, offset + 12)?;
        let height = u16_at(d, offset + 14)?;
        let at = u32_at(d, offset + 16)?;
        // Cold: in the stream of deflated bitmaps, where the offset says so.
        let cold = self.is_deflated() && at & COLD != 0;
        let start = if cold {
            (at & !COLD) as usize
        } else {
            strike.bitmaps.checked_add(at as usize)?
        };
        let space = if cold { self.cold_len() } else { d.len() };
        // Read in place, a glyph is bounded by the pack; packed or cold it
        // takes memory of the size its record says: no larger than a glyph
        // of its strike may be.
        if (strike.packed || cold)
            && !crate::glyph::fits(usize::from(width), usize::from(height), strike.size)
        {
            return None;
        }
        let (format, len) = if strike.packed {
            // Read in place, a glyph is as long as its data goes; cold, at
            // most a byte for a pixel (a one pixel run takes two nibbles) and
            // what lies before the next cold glyph's bitmap, which follows
            // it in the strike as the builder lays them out.
            let mut most = 0;
            if cold {
                most = (usize::from(width) * usize::from(height)).min(space.saturating_sub(start));
                let following = (offset + RECORD..strike.glyph_table + strike.glyphs * RECORD)
                    .step_by(RECORD)
                    .filter_map(|next| u32_at(d, next + 16))
                    .find(|next| next & COLD != 0);
                if let Some(next) = following.map(|next| (next & !COLD) as usize)
                    && next >= start
                {
                    most = most.min(next - start);
                }
            }
            (crate::glyph::PACKED4, most)
        } else {
            (
                crate::glyph::COVERAGE4,
                usize::from(width).div_ceil(2) * usize::from(height),
            )
        };
        // Past the bitmaps the glyph is not one.
        if start > space || (!strike.packed && start.checked_add(len)? > space) {
            return None;
        }
        Some(Located {
            format,
            advance: q6(i32_at(d, offset + 4)?).max(0.0),
            left: i16_at(d, offset + 8)?,
            top: i16_at(d, offset + 10)?,
            width,
            height,
            start,
            len,
            cold,
        })
    }

    /// The bytes of the cold stream (0 for a pack without deflated bitmaps).
    fn cold_len(&self) -> usize {
        #[cfg(feature = "kernel")]
        if let Some(deflated) = &self.deflated {
            return deflated.len;
        }
        0
    }

    /// Whether the pack's bitmaps are deflated (`deflated.rs`).
    pub(crate) fn is_deflated(&self) -> bool {
        self.data
            .get(4)
            .is_some_and(|version| version & VERSION_FLAG != 0)
    }

    /// The pack's bytes and where its bitmaps are deflated, for a cache that
    /// reads them (`None` for a pack with bitmaps in place).
    #[cfg(feature = "kernel")]
    pub(crate) fn deflated(&self) -> Option<(&Deflated, &[u8])> {
        self.deflated
            .as_ref()
            .map(|deflated| (deflated, &self.data[..]))
    }

    pub fn advance(&self, ch: char, size: f32) -> f32 {
        self.glyph(ch, size).advance
    }

    /// How much the pair `left`, `right` moves the second character, in
    /// pixels at the strike nearest to `size` (negative: closer); 0 for a
    /// pack without kerning. Read in place: no memory.
    pub fn kern(&self, left: char, right: char, size: f32) -> f32 {
        let table = u32_at(&self.data, KERNING).unwrap_or(0) as usize;
        if table == 0 {
            return 0.0;
        }
        let units = kern_table::lookup(&self.data, table, left, right);
        if units == 0 {
            return 0.0;
        }
        let Some(quarters) = self
            .nearest_index(size)
            .and_then(|i| u16_at(&self.data, HEADER + i * STRIKE))
        else {
            return 0.0;
        };
        f32::from(units) * f32::from(quarters) / (4.0 * kern_table::UNITS)
    }
}

/// Where a glyph is: its metrics, and its bitmap's place among the strikes'
/// bitmaps (`start`) and its size (`len`: of a packed glyph, at most).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Located {
    pub(crate) format: u8,
    pub(crate) left: i16,
    pub(crate) top: i16,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) advance: f32,
    pub(crate) start: usize,
    pub(crate) len: usize,
    /// The bitmap is in the stream of deflated bitmaps (`start` its place
    /// there), not in the pack's bytes.
    pub(crate) cold: bool,
}

/// Where a strike's glyphs are (see [`BitmapFont::tables`]).
struct Tables {
    /// Pixels.
    size: f32,
    glyphs: usize,
    glyph_table: usize,
    bitmaps: usize,
    /// The strike's bitmaps are stored packed ([`STRIKE_PACKED`]).
    packed: bool,
}

/// Builds a pack from rasterized glyphs (used by `paperpaw-fontgen`).
#[derive(Debug, Default)]
pub struct PackBuilder {
    strikes: Vec<StrikeData>,
    /// The kerning table, if any (see [`PackBuilder::kerning`]).
    kerning: Vec<u8>,
    /// The tables of slots 0 to 6, with their heads (see
    /// [`PackBuilder::table`]).
    tables: [Vec<u8>; 7],
    /// Store the bitmaps packed where every glyph of a strike can be
    /// ([`PackBuilder::compact`]).
    compact: bool,
    /// Store each strike's glyphs in cells ([`PackBuilder::cells`]).
    cells: bool,
}

#[derive(Debug)]
struct StrikeData {
    size: f32,
    metrics: LineMetrics,
    glyphs: Vec<(char, Glyph)>,
}

impl PackBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores each strike's bitmaps packed (`crate::packed`, about half the
    /// bytes, the same pixels), for the packs a firmware carries; a strike
    /// with a glyph too wide for it stays as it is. Readers that know the
    /// strike flag only: the packs of cards and stores are built without.
    pub fn compact(&mut self) -> &mut Self {
        self.compact = true;
        self
    }

    /// Stores each strike's glyphs in cells of one size, each with the
    /// glyph's metrics and bitmap (padded), the glyph records pointing at
    /// the bitmaps in them as ever: a pack read a glyph at a time from a
    /// card ([`StoredPack`](crate::StoredPack)) finds a glyph's cell by its
    /// place among the characters and reads it in one read, not two.
    /// Worth it for packs of thousands of characters (Hangul, ideographs),
    /// which cost some tenth more on the card; readers that do not know
    /// cells read the same pack through its records. Not for packs stored
    /// packed ([`PackBuilder::compact`]).
    pub fn cells(&mut self) -> &mut Self {
        self.cells = true;
        self
    }

    /// Adds a strike; glyphs may come in any order.
    pub fn add_strike(&mut self, size: f32, metrics: LineMetrics, mut glyphs: Vec<(char, Glyph)>) {
        paperpaw_sort::sort_by_key(&mut glyphs, |(ch, _)| *ch);
        glyphs.dedup_by_key(|(ch, _)| *ch);
        self.strikes.push(StrikeData {
            size,
            metrics,
            glyphs,
        });
    }

    /// Kerns the pack's text with `pairs`: two characters each and how
    /// much the second moves, in ems (negative: closer), as
    /// [`OutlineFont::kerning_pairs`](crate::OutlineFont::kerning_pairs)
    /// finds them. Kept in 1/1024 em; characters from U+10000 on are not
    /// kerned.
    pub fn kerning(&mut self, pairs: &[(char, char, f32)]) {
        self.kerning = kern_table::build(pairs);
    }

    /// Puts `body` in slot `slot` (0 to 6, see [`BitmapFont::ANCHORS`])
    /// as a table of version `version`, its head before it; an empty body
    /// takes it out. A pack with a table is of version 2.
    pub fn table(&mut self, slot: usize, version: u8, body: &[u8]) {
        let Some(table) = self.tables.get_mut(slot) else {
            return;
        };
        table.clear();
        if body.is_empty() {
            return;
        }
        let len = (TABLE_HEAD + body.len()) as u32;
        table.extend_from_slice(&[version, 0, 0, 0]);
        table.extend_from_slice(&len.to_le_bytes());
        table.extend_from_slice(body);
    }

    /// The size of the cells of a strike of `glyphs`, if it is to have
    /// them: the head and the bitmap that 99 of 100 glyphs fit in, to a
    /// multiple of 8; the others follow the cells.
    fn cell_size(&self, glyphs: &[(char, Glyph)], packed: bool) -> Option<usize> {
        if !self.cells
            || packed
            || glyphs.len() < 2
            || glyphs
                .iter()
                .any(|(_, g)| g.format != crate::glyph::COVERAGE4)
        {
            return None;
        }
        let mut lens: Vec<usize> = glyphs.iter().map(|(_, g)| g.data.len()).collect();
        lens.sort_unstable();
        let body = lens[(lens.len() * 99).div_ceil(100) - 1];
        Some((CELL_HEAD + body).next_multiple_of(CELL_UNIT))
            .filter(|&c| c / CELL_UNIT <= MAX_CELL_UNITS)
    }

    pub fn build(&self) -> Vec<u8> {
        let tables = self.tables.iter().any(|t| !t.is_empty());
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        let version = if tables { VERSION_TABLES } else { VERSION };
        out.extend_from_slice(&[version, 0, 0, 0]);
        out.extend_from_slice(&(self.strikes.len() as u16).to_le_bytes());
        out.extend_from_slice(&[0, 0]);

        let strike_table = out.len();
        out.resize(strike_table + self.strikes.len() * STRIKE, 0);
        let directory = out.len();
        if tables {
            out.resize(directory + DIRECTORY, 0);
        }
        for (index, strike) in self.strikes.iter().enumerate() {
            let (size, metrics, glyphs) = (strike.size, strike.metrics, &strike.glyphs);
            let glyph_table = out.len();
            out.resize(glyph_table + glyphs.len() * RECORD, 0);
            let bitmaps = out.len();
            // Every bitmap of the strike packed, or none of them.
            let packed: Option<Vec<Vec<u8>>> = self
                .compact
                .then(|| {
                    glyphs
                        .iter()
                        .map(|(_, glyph)| {
                            (glyph.format == crate::glyph::COVERAGE4)
                                .then(|| {
                                    crate::packed::encode(&glyph.data, glyph.width, glyph.height)
                                })
                                .flatten()
                        })
                        .collect()
                })
                .flatten();
            check_packed(size, glyphs, &packed);
            let cell = self.cell_size(glyphs, packed.is_some());
            let mut overflow = cell.map_or(0, |cell| glyphs.len() * cell);
            let mut spilled = Vec::new();
            for (i, (ch, glyph)) in glyphs.iter().enumerate() {
                let mut data_offset = (out.len() - bitmaps) as u32;
                match (&packed, cell) {
                    (_, Some(cell)) if put_cell(&mut out, glyph, cell) => {
                        data_offset += CELL_HEAD as u32;
                    }
                    (_, Some(_)) => {
                        data_offset = overflow as u32;
                        overflow += glyph.data.len();
                        spilled.extend_from_slice(&glyph.data);
                    }
                    (Some(all), None) => out.extend_from_slice(&all[i]),
                    (None, None) => out.extend_from_slice(&glyph.data),
                }
                let mut record = Vec::with_capacity(RECORD);
                record.extend_from_slice(&(*ch as u32).to_le_bytes());
                record.extend_from_slice(&to_q6(glyph.advance).to_le_bytes());
                record.extend_from_slice(&glyph.left.to_le_bytes());
                record.extend_from_slice(&glyph.top.to_le_bytes());
                record.extend_from_slice(&glyph.width.to_le_bytes());
                record.extend_from_slice(&glyph.height.to_le_bytes());
                record.extend_from_slice(&data_offset.to_le_bytes());
                let at = glyph_table + i * RECORD;
                out[at..at + RECORD].copy_from_slice(&record);
            }
            out.extend_from_slice(&spilled);
            let mut header = Vec::with_capacity(STRIKE);
            header.extend_from_slice(&((size * 4.0 + 0.5) as u16).to_le_bytes());
            let flags = match (&packed, cell) {
                (Some(_), _) => STRIKE_PACKED,
                (None, Some(cell)) => STRIKE_CELLS | ((cell / CELL_UNIT) as u16) << 2,
                (None, None) => 0,
            };
            header.extend_from_slice(&flags.to_le_bytes());
            header.extend_from_slice(&to_q6(metrics.ascent).to_le_bytes());
            header.extend_from_slice(&to_q6(metrics.descent).to_le_bytes());
            header.extend_from_slice(&to_q6(metrics.line_height).to_le_bytes());
            header.extend_from_slice(&(glyphs.len() as u32).to_le_bytes());
            header.extend_from_slice(&(glyph_table as u32).to_le_bytes());
            header.extend_from_slice(&(bitmaps as u32).to_le_bytes());
            header.extend_from_slice(&[0, 0, 0, 0]);
            let at = strike_table + index * STRIKE;
            out[at..at + STRIKE].copy_from_slice(&header);
        }
        if !self.kerning.is_empty() && !self.strikes.is_empty() {
            let table = (out.len() as u32).to_le_bytes();
            out[KERNING..KERNING + 4].copy_from_slice(&table);
            out.extend_from_slice(&self.kerning);
        }
        for (slot, table) in self.tables.iter().enumerate() {
            if !table.is_empty() {
                let at = directory + slot * 4;
                let offset = (out.len() as u32).to_le_bytes();
                out[at..at + 4].copy_from_slice(&offset);
                out.extend_from_slice(table);
            }
        }
        out
    }
}

/// Writes the cell of `glyph`, `cell` bytes: its head and, if it fits, its
/// bitmap (`true`; else the cell has the head only).
fn put_cell(out: &mut Vec<u8>, glyph: &Glyph, cell: usize) -> bool {
    let start = out.len();
    out.extend_from_slice(&glyph.left.to_le_bytes());
    out.extend_from_slice(&glyph.top.to_le_bytes());
    out.extend_from_slice(&glyph.width.to_le_bytes());
    out.extend_from_slice(&glyph.height.to_le_bytes());
    out.extend_from_slice(&to_q6(glyph.advance).to_le_bytes());
    let fits = CELL_HEAD + glyph.data.len() <= cell;
    if fits {
        out.extend_from_slice(&glyph.data);
    }
    out.resize(start + cell, 0);
    fits
}

/// Panics if a strike's `packed` bitmaps (all or none) do not read back as the
/// glyphs were: a pack that does not read back as it was made is not written.
fn check_packed(size: f32, glyphs: &[(char, Glyph)], packed: &Option<Vec<Vec<u8>>>) {
    for ((ch, glyph), bytes) in glyphs.iter().zip(packed.iter().flatten()) {
        let rows = crate::packed::Rows::new(bytes, glyph.width, glyph.height);
        let stride = usize::from(glyph.width).div_ceil(2);
        for y in 0..usize::from(glyph.height) {
            for x in 0..usize::from(glyph.width) {
                let byte = glyph.data.get(y * stride + x / 2).copied().unwrap_or(0);
                let level = if x % 2 == 0 { byte >> 4 } else { byte & 15 };
                assert_eq!(
                    rows.level(x as u32, y as u32),
                    level,
                    "packed glyph {ch:?} at {size}: pixel {x},{y}"
                );
            }
        }
    }
}

fn q6(value: i32) -> f32 {
    value as f32 / 64.0
}

fn to_q6(value: f32) -> i32 {
    let scaled = value * 64.0;
    if scaled < 0.0 {
        (scaled - 0.5) as i32
    } else {
        (scaled + 0.5) as i32
    }
}

fn bytes<const N: usize>(data: &[u8], at: usize) -> Option<[u8; N]> {
    data.get(at..at.checked_add(N)?)?.try_into().ok()
}

/// The table at `at` of `data`, if it fits whole.
fn table_at(data: &[u8], at: usize) -> Option<&[u8]> {
    if at == 0 {
        return None;
    }
    let len = u32_at(data, at.checked_add(4)?)? as usize;
    if len < TABLE_HEAD {
        return None;
    }
    data.get(at..at.checked_add(len)?)
}

fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    bytes(data, at).map(u16::from_le_bytes)
}

fn i16_at(data: &[u8], at: usize) -> Option<i16> {
    bytes(data, at).map(i16::from_le_bytes)
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    bytes(data, at).map(u32::from_le_bytes)
}

fn i32_at(data: &[u8], at: usize) -> Option<i32> {
    bytes(data, at).map(i32::from_le_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glyph::pack_coverage;

    /// A pack with every character at 10 and 20 px, and digits alone at a
    /// large 80 px, as the UI font's are made for a clock.
    fn display_pack() -> BitmapFont {
        let metrics = |size: f32| LineMetrics {
            ascent: size * 0.8,
            descent: size * 0.2,
            line_height: size * 1.25,
        };
        let mut builder = PackBuilder::new();
        for size in [10.0, 20.0] {
            let glyphs = "12:Ab"
                .chars()
                .map(|c| (c, glyph(2, 255, size / 2.0)))
                .collect();
            builder.add_strike(size, metrics(size), glyphs);
        }
        let digits = "12:".chars().map(|c| (c, glyph(2, 255, 40.0))).collect();
        builder.add_strike(80.0, metrics(80.0), digits);
        BitmapFont::new(builder.build()).unwrap()
    }

    #[test]
    fn large_sizes_for_a_few_characters_draw_a_display_of_those_alone() {
        let font = display_pack();
        // Text at the sizes with every character, as before.
        assert_eq!(font.size_for(80.0, "12:21", false), 20.0);
        assert_eq!(font.size_for(80.0, "Ab", false), 20.0);
        assert_eq!(font.size_for(20.0, "12", false), 20.0);
        // A display of digits at the large size, one with letters not.
        assert_eq!(font.size_for(80.0, "12:21", true), 80.0);
        assert_eq!(font.size_for(70.0, "1 2", true), 70.0);
        assert_eq!(font.size_for(80.0, "12 Ab", true), 20.0);
        // A character a large strike lacks comes from the nearest that has
        // it, not as a question mark.
        assert_eq!(font.glyph('A', 80.0).advance, 10.0);
        assert_eq!(font.glyph('1', 80.0).advance, 40.0);
        assert_eq!(font.glyph('€', 80.0).width, 0);
    }

    fn glyph(width: u16, value: u8, advance: f32) -> Glyph {
        let coverage = alloc::vec![value; usize::from(width) * 2];
        Glyph {
            format: crate::glyph::COVERAGE4,
            left: 1,
            top: -2,
            width,
            height: 2,
            advance,
            data: pack_coverage(&coverage, usize::from(width), 2).unwrap(),
        }
    }

    fn pack() -> BitmapFont {
        let metrics = LineMetrics {
            ascent: 8.0,
            descent: 2.0,
            line_height: 12.5,
        };
        let mut builder = PackBuilder::new();
        builder.add_strike(
            10.0,
            metrics,
            alloc::vec![('b', glyph(3, 255, 4.0)), ('a', glyph(2, 136, 3.5))],
        );
        builder.add_strike(20.0, metrics, alloc::vec![('a', glyph(5, 255, 7.0))]);
        BitmapFont::new(builder.build()).unwrap()
    }

    #[test]
    fn round_trips_glyphs_and_metrics() {
        let font = pack();
        assert_eq!(font.sizes().collect::<Vec<_>>(), [10.0, 20.0]);
        let a = font.glyph('a', 11.0);
        assert_eq!((a.width, a.height, a.left, a.top), (2, 2, 1, -2));
        assert_eq!(a.advance, 3.5);
        assert_eq!(a.coverage(1, 1), 136);
        assert_eq!(font.glyph('a', 18.0).width, 5);
        assert_eq!(font.line_metrics(10.0).line_height, 12.5);
        assert!(font.has_char('b'));
    }

    #[test]
    fn records_are_found_with_and_without_all_of_ascii() {
        let mut builder = PackBuilder::new();
        let metrics = LineMetrics::fallback(10.0);
        let strike = |chars: &mut dyn Iterator<Item = char>| {
            chars.map(|c| (c, glyph(1, 255, 1.0))).collect::<Vec<_>>()
        };
        // All of printable ASCII, the same with gaps, and a few letters.
        builder.add_strike(10.0, metrics, strike(&mut (' '..='~').chain(['é', 'Ж'])));
        let gaps = ('!'..='~').filter(|c| !('A'..='F').contains(c));
        builder.add_strike(20.0, metrics, strike(&mut gaps.chain(['é'])));
        builder.add_strike(30.0, metrics, strike(&mut "xyz".chars()));
        let font = BitmapFont::new(builder.build()).unwrap();
        for i in 0..3 {
            let tables = font.tables(i).unwrap();
            let scanned = |ch: char| {
                (0..tables.glyphs)
                    .map(|n| tables.glyph_table + n * RECORD)
                    .find(|&at| u32_at(&font.data, at) == Some(ch as u32))
            };
            for ch in ('\0'..='\u{17f}').chain(['Ж', char::MAX]) {
                assert_eq!(font.record(&tables, ch), scanned(ch), "{i} {ch:?}");
            }
        }
    }

    #[test]
    fn missing_characters_fall_back() {
        let font = pack();
        assert!(font.glyph('z', 10.0).is_empty());
        assert_eq!(font.advance('z', 10.0), 0.0);
    }

    #[test]
    fn tables_are_found_in_their_slots() {
        let metrics = LineMetrics {
            ascent: 8.0,
            descent: 2.0,
            line_height: 10.0,
        };
        let mut builder = PackBuilder::new();
        builder.add_strike(10.0, metrics, alloc::vec![('a', glyph(2, 136, 3.5))]);
        let plain = builder.build();
        assert_eq!(plain[4], VERSION);
        builder.table(BitmapFont::SCRIPTS, 1, &[1, 0, 0, 0, 7]);
        builder.table(9, 1, &[1]);
        let font = BitmapFont::new(builder.build()).unwrap();
        assert_eq!(font.data[4], VERSION_TABLES);
        let table = font.table(BitmapFont::SCRIPTS).unwrap();
        assert_eq!(table.len(), TABLE_HEAD + 5);
        assert_eq!((table[0], table[TABLE_HEAD + 4]), (1, 7));
        for slot in [0, 1, 6, 7, 8, 15, 99] {
            assert!(font.table(slot).is_none());
        }
        // The glyphs read as before; a pack of version 1 has no tables.
        assert_eq!(font.glyph('a', 10.0).advance, 3.5);
        assert!(
            BitmapFont::new(plain)
                .unwrap()
                .table(BitmapFont::SCRIPTS)
                .is_none()
        );
        // A table that says it is longer than the pack is not read.
        let mut data = font.data.into_owned();
        let len = data.len();
        data[len - 9] = 0xFF;
        assert!(
            BitmapFont::new(data)
                .unwrap()
                .table(BitmapFont::SCRIPTS)
                .is_none()
        );
    }

    #[test]
    fn rejects_corrupt_packs() {
        let mut data = pack().data.into_owned();
        assert!(BitmapFont::new(data[..20].to_vec()).is_err());
        data[4] = 9;
        assert_eq!(
            BitmapFont::new(data).unwrap_err(),
            FontError::UnsupportedVersion
        );
        assert!(BitmapFont::new(b"nope".to_vec()).is_err());
    }

    #[test]
    fn negative_advances_read_as_zero() {
        let mut builder = PackBuilder::new();
        let metrics = LineMetrics::fallback(10.0);
        builder.add_strike(10.0, metrics, alloc::vec![('a', glyph(2, 255, -3.0))]);
        let font = BitmapFont::new(builder.build()).unwrap();
        assert_eq!(font.advance('a', 10.0), 0.0);
    }

    #[test]
    fn reads_past_the_address_space_find_nothing() {
        let data = [0u8; 8];
        assert_eq!(u32_at(&data, usize::MAX - 1), None);
        assert_eq!(u16_at(&data, usize::MAX), None);
    }

    #[test]
    fn reads_packs_made_under_the_old_name() {
        let mut data = pack().data.into_owned();
        data[..4].copy_from_slice(OLD_MAGIC);
        assert!(BitmapFont::new(data).unwrap().has_char('b'));
    }

    /// A glyph of `width` x `height` of deterministic levels (empty, full and
    /// edge pixels).
    fn noisy(width: u16, height: u16, seed: u32) -> Glyph {
        let (mut s, mut run, mut level) = (seed, 0, 0u8);
        let levels: Vec<u8> = (0..usize::from(width) * usize::from(height))
            .map(|_| {
                if run == 0 {
                    s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    level = match (s >> 24) % 8 {
                        0..=3 => 0,
                        4..=5 => 15,
                        n => (n * 2) as u8,
                    };
                    run = 1 + (s >> 16) % 24;
                }
                run -= 1;
                level
            })
            .collect();
        let stride = usize::from(width).div_ceil(2);
        let mut data = alloc::vec![0u8; stride * usize::from(height)];
        for (i, v) in levels.iter().enumerate() {
            let (x, y) = (i % usize::from(width), i / usize::from(width));
            data[y * stride + x / 2] |= if x % 2 == 0 { v << 4 } else { *v };
        }
        Glyph {
            format: crate::glyph::COVERAGE4,
            left: -1,
            top: -(height as i16),
            width,
            height,
            advance: f32::from(width) + 1.5,
            data,
        }
    }

    #[test]
    fn one_bit_letters_match_the_coverage_path_with_clipping_and_collisions() {
        use crate::{Font, GlyphCache, TextStyle, ToneCurve, draw_text};
        use paperpaw_graphics::Framebuffer;
        use paperpaw_platform::{Color, PixelFormat, Rect};

        let mut builder = PackBuilder::new();
        builder.compact();
        builder.add_strike(
            20.0,
            LineMetrics::fallback(20.0),
            alloc::vec![
                ('a', noisy(16, 24, 11)),
                ('б', noisy(9, 15, 17)),
                ('Ж', noisy(17, 15, 23)),
                ('!', noisy(1, 12, 49)),
                ('я', noisy(13, 25, 53)),
            ],
        );
        let font = Font::Bitmap(BitmapFont::new(builder.build()).unwrap());
        let mut cached = GlyphCache::new(12 * 1024);
        let mut plain = GlyphCache::new(0);
        for (inverted, level) in [(false, 128), (true, 228), (true, 1)] {
            for dx in -14..16 {
                let draw = |cache: &mut GlyphCache| {
                    let mut frame = Framebuffer::banded(113, 48, 21, PixelFormat::Mono1).unwrap();
                    frame.set_top(9);
                    frame.set_inverted(inverted);
                    frame.set_mono_coverage(level);
                    frame.canvas().clear(Color::WHITE);
                    let style = TextStyle::new(&font, 0, 20.0, Color::BLACK)
                        .curve(ToneCurve::contrast(dx % 3));
                    let width = draw_text(
                        &mut frame
                            .canvas()
                            .clipped(Rect::new(3, 10, 104, 22))
                            .offset(i32::from(dx), -1),
                        cache,
                        &style,
                        0.25,
                        32,
                        "aa!бЖябаa",
                    );
                    (width, frame.into_data())
                };
                assert_eq!(draw(&mut cached), draw(&mut plain), "offset {dx}");
            }
        }
        assert!(cached.bytes() > 0 && cached.bytes() <= cached.capacity());
        cached.trim(0);
        assert_eq!(cached.bytes(), 0);
    }

    #[test]
    fn a_compact_pack_gives_every_pixel_of_the_plain_one() {
        let metrics = LineMetrics::fallback(20.0);
        let strike = |sizes: &[(char, u16, u16)]| -> Vec<(char, Glyph)> {
            sizes
                .iter()
                .enumerate()
                .map(|(i, &(ch, w, h))| (ch, noisy(w, h, i as u32 * 7 + u32::from(w))))
                .collect()
        };
        let strikes = [
            (
                10.0,
                strike(&[('a', 5, 9), ('b', 6, 10), (' ', 0, 0), ('c', 1, 1)]),
            ),
            (
                20.0,
                strike(&[('a', 11, 18), ('b', 150, 20), ('c', 30, 30)]),
            ),
            // A glyph too wide to pack leaves its whole strike plain.
            (40.0, strike(&[('a', 21, 36), ('b', 200, 8)])),
        ];
        let build = |compact: bool| {
            let mut builder = PackBuilder::new();
            if compact {
                builder.compact();
            }
            for (size, glyphs) in &strikes {
                builder.add_strike(*size, metrics, glyphs.clone());
            }
            builder.build()
        };
        let (plain, packed) = (build(false), build(true));
        assert!(packed.len() < plain.len());
        let (plain, packed) = (
            BitmapFont::new(plain).unwrap(),
            BitmapFont::new(packed).unwrap(),
        );
        for (size, glyphs) in &strikes {
            for (ch, _) in glyphs {
                let (a, b) = (plain.glyph(*ch, *size), packed.glyph(*ch, *size));
                assert_eq!(
                    (a.width, a.height, a.left, a.top, a.advance),
                    (b.width, b.height, b.left, b.top, b.advance)
                );
                let (la, lb) = (a.levels(), b.levels());
                for y in 0..a.height {
                    for x in 0..a.width {
                        assert_eq!(a.level(x, y), b.level(x, y), "{ch} {size} {x},{y}");
                        assert_eq!(
                            la(u32::from(x), u32::from(y)),
                            lb(u32::from(x), u32::from(y))
                        );
                    }
                }
                assert_eq!(a.ink_box(), b.ink_box(), "{ch} {size}");
            }
        }
        // Only the strikes that could be packed are.
        assert!(packed.tables(0).unwrap().packed && packed.tables(1).unwrap().packed);
        assert!(!packed.tables(2).unwrap().packed);
    }

    #[test]
    fn a_packed_glyph_of_an_impossible_size_reads_as_empty() {
        let mut builder = PackBuilder::new();
        builder.compact();
        builder.add_strike(
            10.0,
            LineMetrics::fallback(10.0),
            alloc::vec![('a', noisy(6, 8, 3))],
        );
        let mut data = builder.build();
        let font = BitmapFont::new(data.clone()).unwrap();
        assert_eq!(font.glyph('a', 10.0).height, 8);
        let record = font.record(&font.tables(0).unwrap(), 'a').unwrap();
        // A damaged pack: a height no glyph at 10 px has, which the data
        // does not bound, as it bounds a plain bitmap.
        data[record + 14..record + 16].copy_from_slice(&u16::MAX.to_le_bytes());
        let damaged = BitmapFont::new(data).unwrap();
        assert!(damaged.glyph('a', 10.0).is_empty());
    }
}

#[cfg(test)]
mod format_tests;
