//! The page count of the open book (view slice R2b): the background steps
//! that lay pages out for `native_index`, and the page numbers the host's
//! report and the status lines carry once the count is complete.

use paperpaw_sdk::document::Locator;
use paperpaw_sdk::native::clock;
use paperpaw_sdk::native::device::DeviceClass;
use paperpaw_sdk::native::files::Files;
use paperpaw_sdk::native::fonts::{Font, FontRole};
use paperpaw_sdk::native::storage::{DataStorage, Root};
use paperpaw_ui_kit::mem::buffer;

use super::{Body, Documents, Host, Open, Setup, View};
use crate::native_chapter::{self, Chapter};
use crate::native_index::{self, Counter, Edition, Laid, Step};

/// What the count of an open book asks the host only once.
#[derive(Debug, Default)]
pub(super) struct Asked {
    /// The device's memory class (none where the host does not tell).
    class: Option<Option<DeviceClass>>,
    /// The book's file and the packs drawn, for the index's name
    /// ([`Edition`]); asked again once a pack came (`packs_changed`).
    file: Option<(u64, Option<u64>)>,
    packs: Option<u64>,
    /// The index was thrown away while the book is open (`distrust_index`).
    mended: bool,
    /// And its count is to be started again (`take_recount`).
    recount: bool,
}

impl Asked {
    /// The book's file and the packs drawn, asked before the book's
    /// document is opened: the stat's buffers then do not add to its peak.
    pub(super) fn for_book(host: &Host<'_>, path: &str) -> Self {
        Self {
            file: Some(book_file(host, path).unwrap_or((0, None))),
            packs: Some(packs_drawn(host)),
            ..Self::default()
        }
    }
}

/// A letter of each pack of letters the store has (`tools/script-pack.py`):
/// which of them the reading font draws, with its fallbacks, tells which packs
/// the pages are laid out with. Asked of the font (`text.covers`, nothing
/// allocated): a listing of the registry would keep about 10 KiB.
const PACK_LETTERS: [char; 29] = [
    'Ɓ', 'ა', 'ա', 'ж', 'α', 'ạ', 'ع', 'א', 'ก', 'ሀ', '한', '们', '們', 'あ', 'ক', 'क', 'ក', 'ກ',
    'က', 'ཀ', 'ક', 'ਕ', 'କ', 'க', 'క', 'ಕ', 'ക', 'ක', '뷁',
];

impl Open {
    /// The count of the layout now: the one open is kept if it is this
    /// layout's, else its file is removed and the layout's own is opened.
    pub(super) fn ensure_counter(&mut self, host: &Host<'_>, setup: &Setup) {
        let key = self.key(setup);
        let display = (key.display.0, key.display.1, key.display.2);
        let Ok(layout) =
            native_index::layout_text(&setup.reading, display, self.whole_pages, key.filtered)
        else {
            return;
        };
        let edition = self.edition(host);
        let Ok(name) = native_index::file_name(&self.path, edition, &layout) else {
            return;
        };
        if self.counter.as_ref().is_some_and(|c| c.name() == name) {
            return;
        }
        let storage = DataStorage::new(host);
        // The file of the layout left stays among the few kept.
        self.counter = None;
        native_index::keep(&storage, &name);
        self.counter = Counter::open(&storage, name).ok();
    }

    /// A book just opened: its pages are to be counted, and (a book of the
    /// library) it is the one read last.
    pub(super) fn begin(&mut self, host: &Host<'_>, library_book: bool) {
        if let Ok(setup) = self.settings.setup(host) {
            self.ensure_counter(host, &setup);
        }
        if library_book {
            crate::native_start::remember(host, &self.path);
        }
    }

    /// One step of the count; the wait before the next one while pages remain.
    pub(super) fn count_step(&mut self, host: &Host<'_>, docs: &Documents) -> Option<u32> {
        let setup = self.settings.setup(host).ok()?;
        self.ensure_counter(host, &setup);
        let mut counter = self.counter.take()?;
        let (pace, delay) = native_index::pace(self.device_class(host));
        let storage = DataStorage::new(host);
        let began = clock::micros(host).ok();
        let mut more = |laid| pace.goes_on(laid, began, clock::micros(host).ok());
        let key = self.key(&setup);
        let mut restore_ink = false;
        let step = counter.step(&storage, &mut more, &mut |at: Locator| {
            let shown = self
                .page
                .as_ref()
                .filter(|p| self.verified && self.laid == Some(key) && p.start == at);
            let prepared = self
                .ahead
                .as_ref()
                .filter(|a| a.matches(self.at, (at.section, at.offset), key));
            if let Some(page) = shown.or_else(|| prepared.map(|a| &a.page)) {
                return Ok(Laid {
                    start: page.start,
                    end: page.end,
                    past_end: page.is_past_end(),
                    unreliable: false,
                });
            }
            // Return the optional pixels before asking for a DEFLATE
            // window. Retain the layouts for a turn in either direction.
            if at.offset == 0
                && at.section != self.at.0
                && matches!(pace, native_index::Pace::Pages(_))
            {
                for preview in [&mut self.ahead, &mut self.reverse].into_iter().flatten() {
                    restore_ink |= preview.ink.take().is_some();
                }
            }
            self.measure(host, docs, &setup, at)
        });
        if counter.retrying() {
            self.forget_previews();
        } else if restore_ink {
            self.prepare_neighbours(host, &setup);
        }
        self.counter = Some(counter);
        match step {
            Step::More => Some(delay),
            Step::Done => {
                // The counters appear: the host is told the page and the pages.
                self.announce(host, docs);
                None
            }
            Step::Stopped => None,
        }
    }

    /// The device's memory class, asked once (none where the host does not
    /// tell: the pace of a small device).
    fn device_class(&mut self, host: &Host<'_>) -> Option<DeviceClass> {
        *self
            .count
            .class
            .get_or_insert_with(|| native_index::device_class(host))
    }

    /// The book's edition for the name of its index, its file and the packs
    /// asked once (a file the card cannot tell of is size 0, as in Beta 3).
    fn edition(&mut self, host: &Host<'_>) -> Edition {
        let path = &self.path;
        let (size, modified) = *self
            .count
            .file
            .get_or_insert_with(|| book_file(host, path).unwrap_or((0, None)));
        let packs = *self.count.packs.get_or_insert_with(|| packs_drawn(host));
        Edition {
            conversion: self.conversion,
            size,
            modified,
            packs,
        }
    }

    /// A forward turn found no page after the one on show though the count
    /// says there are more: the index counted pages this layout does not make
    /// (counted while a letter measured otherwise). As Beta 3's
    /// `distrust_index`, it is thrown away and the pages are counted again,
    /// once while the book is open, so that the count is right and no page is
    /// promised that does not come.
    pub(super) fn distrust_index(&mut self, host: &Host<'_>) {
        let storage = DataStorage::new(host);
        let promised = self
            .counter
            .as_ref()
            .is_some_and(|counter| counter.promises_more(&storage, self.at));
        if self.count.mended || !promised {
            return;
        }
        self.count.mended = true;
        if let Some(counter) = self.counter.take() {
            counter.forget(&storage);
        }
        if let Ok(setup) = self.settings.setup(host) {
            self.ensure_counter(host, &setup);
            self.count.recount = true;
        }
    }

    /// The number of the page on show and of the pages of the book, once the
    /// count is complete and the page starts where one of its pages does.
    pub(super) fn page_numbers(&self, host: &Host<'_>) -> Option<(u32, u32)> {
        let counter = self.counter.as_ref()?;
        counter.page_at(&DataStorage::new(host), self.at)
    }

    /// The pages after page `page` (of `pages`, from 1) in `chapter`, once the
    /// count is complete; `None` for a chapter without a title (the host takes
    /// no count without a chapter).
    pub(super) fn chapter_left(
        &self,
        host: &Host<'_>,
        chapter: &Chapter,
        (page, pages): (u32, u32),
    ) -> Option<u32> {
        let counter = self.counter.as_ref()?;
        if chapter.title().is_empty() {
            return None;
        }
        let next = match chapter.next() {
            Some(at) => Some(counter.locate(&DataStorage::new(host), at)?),
            None => None,
        };
        native_chapter::pages_left(page, pages, next)
    }

    /// Whether pages remain to be counted.
    pub(super) fn counting(&self) -> bool {
        self.counter.as_ref().is_some_and(Counter::counting)
    }
}

impl View {
    /// One step of the count of the book on show: the wait before the next
    /// step, if pages remain.
    pub fn count_step(&mut self, host: &Host<'_>, docs: &Documents) -> Option<u32> {
        match &mut self.body {
            Body::Open(open) => open.count_step(host, docs),
            Body::Message(_) | Body::Preparing(_) => None,
        }
    }

    /// The page after the one on show is laid out for the next turn.
    pub fn lay_ahead(
        &mut self,
        host: &Host<'_>,
        docs: &Documents,
        library: Option<&super::Library>,
    ) {
        if let Body::Open(open) = &mut self.body {
            if core::mem::take(&mut open.save_pending) {
                open.save(host, library, super::When::Turn);
            }
            open.lay_ahead(host, docs);
        }
    }

    /// A pack of letters came: the packs are asked again for the name of the
    /// index, so that the pages are counted with the letters there are now.
    pub fn packs_changed(&mut self) {
        if let Body::Open(open) = &mut self.body {
            open.count.packs = None;
        }
    }

    /// Whether the count was started again by the last input (its index
    /// thrown away, `distrust_index`): its steps are to be asked for. Asked
    /// once.
    pub fn take_recount(&mut self) -> bool {
        match &mut self.body {
            Body::Open(open) => core::mem::take(&mut open.count.recount),
            Body::Message(_) | Body::Preparing(_) => false,
        }
    }

    /// Whether this screen's pages still need counting.
    #[must_use]
    pub fn counting(&self) -> bool {
        matches!(&self.body, Body::Open(open) if open.counting())
    }

    /// The pages are to be counted for the layout now (a new book, a changed
    /// layout).
    pub fn prepare_count(&mut self, host: &Host<'_>) {
        if let Body::Open(open) = &mut self.body
            && let Ok(setup) = open.settings.setup(host)
        {
            open.ensure_counter(host, &setup);
        }
    }
}

/// The size and time of the book's file on the card.
fn book_file(host: &Host<'_>, path: &str) -> Option<(u64, Option<u64>)> {
    let files = Files::open(host).ok()?;
    // The stat answers up to 4,096 bytes and the host asks for room for it.
    let found = match (buffer(1024), buffer(4096)) {
        (Ok(mut input), Ok(mut out)) => files
            .stat(host, Root::Files, path, &mut input, &mut out)
            .ok()
            .map(|entry| (entry.size(), entry.modified())),
        _ => None,
    };
    files.release(host).ok();
    found
}

/// Which packs of letters the reading font draws ([`PACK_LETTERS`], a bit
/// each): another pack, other widths. 0 where the font cannot tell.
fn packs_drawn(host: &Host<'_>) -> u64 {
    let Ok(font) = Font::acquire_role(host, FontRole::Reading) else {
        return 0;
    };
    let mut drawn = 0u64;
    for (at, letter) in PACK_LETTERS.iter().enumerate() {
        let mut bytes = [0u8; 4];
        let letter = letter.encode_utf8(&mut bytes);
        if font
            .covers(&*letter)
            .is_ok_and(|covered| covered == letter.len())
        {
            drawn |= 1 << at;
        }
    }
    font.release().ok();
    drawn
}
