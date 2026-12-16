//! The page after the one on show, laid out in the quiet time after a turn, and
//! the count of the pages, which waits for the same quiet time.
use super::*;

/// The page after the one on show is laid out this long after a turn (the
/// screen is drawn and refreshing by then), so the next turn only takes it.
pub(super) const KEY: &str = "ahead";
pub(super) const AFTER_MS: u32 = 300;

/// Whether the work `key` is one of the quiet time's steps.
pub(super) fn quiet_key(key: &str) -> bool {
    matches!(
        key,
        KEY | native_index::WORK_KEY | crate::native_view::PICTURES_KEY
    )
}

impl NativeReader {
    /// The place is to be written after the quiet time: declared at every
    /// turn, which replaces the work and starts the time again. Where the host
    /// has no work, the place is written at sleep, stop and close.
    pub(super) fn start_quiet(&mut self, host: &Host<'_>) {
        self.declare_work(host, (QUIET_KEY, WORK_DUE), QUIET_MS);
        self.start_preview(host);
        // Keep the decoder and card available for the adjacent page during
        // a burst of turns. Replace only the reader's pending count.
        if self.screens.top(SCREEN).is_some_and(|view| view.counting()) {
            self.declare_work(
                host,
                (native_index::WORK_KEY, WORK_DUE),
                QUIET_MS + native_index::DELAY_SMALL_MS,
            );
        }
    }

    pub(super) fn start_preview(&mut self, host: &Host<'_>) {
        self.declare_work(host, (KEY, WORK_DUE), AFTER_MS);
    }

    /// The quiet time of the work `key` has come: the next page is laid out,
    /// or a step of the count of the pages is made.
    pub(super) fn quiet_step(&mut self, host: &Host<'_>, key: &str) {
        match key {
            KEY => self.ahead_step(host),
            crate::native_view::PICTURES_KEY => {
                // Covered: an id given now would end with the other screen's
                // frames; the show asks again.
                let covered = self.ui.is_some()
                    && self.stack_top(host).ok().flatten() != self.screens.top_instance(SCREEN);
                if !covered && let (Some(view), Some(docs)) = (self.screens.top(SCREEN), &self.docs)
                {
                    view.fill_pictures(host, docs);
                }
                self.pictures_due(host);
            }
            _ => self.count_step(host),
        }
    }

    /// The step that asks for the missing pictures of the reading screen on
    /// top, where it wants one (#438): after a callback or a draw, never in it.
    pub(super) fn pictures_due(&mut self, host: &Host<'_>) {
        if self.screens.top(SCREEN).is_some_and(View::pictures_due) {
            self.declare_work(
                host,
                (crate::native_view::PICTURES_KEY, WORK_DUE),
                crate::native_view::PICTURES_AFTER_MS,
            );
        }
    }

    /// The next page is laid out now, as the count's steps wait while another
    /// screen covers the reader.
    fn ahead_step(&mut self, host: &Host<'_>) {
        if self.ui.is_some()
            && self.stack_top(host).ok().flatten() != self.screens.top_instance(SCREEN)
        {
            return;
        }
        if let (Some(view), Some(docs)) = (self.screens.top(SCREEN), &self.docs) {
            view.lay_ahead(host, docs, self.library.as_ref());
        }
    }

    /// The pages of the reading screen on top are counted in the background:
    /// a step now, then one after the other.
    pub(super) fn start_count(&mut self, host: &Host<'_>) {
        if self
            .screens
            .top(SCREEN)
            .is_some_and(|view| view.counting() || view.marks_due() || view.packs_due())
        {
            self.declare_work(
                host,
                (native_index::WORK_KEY, WORK_DUE),
                native_index::DELAY_MS,
            );
        }
    }

    /// One step of the count of the pages; the next is declared while pages remain.
    /// The count waits while another screen covers the reading screen: its
    /// layouts would add to that screen's peak (#248, Manager's decision 1).
    /// `reading_shown` starts it again.
    pub(super) fn count_step(&mut self, host: &Host<'_>) {
        if self.ui.is_some()
            && self.stack_top(host).ok().flatten() != self.screens.top_instance(SCREEN)
        {
            return;
        }
        // Work declared in a run is due a second later at the soonest
        // (`work.md` 1.1): the next step is declared as this one begins, so
        // that it is due as this one ends, not a second after it (#506).
        let ahead = self.screens.top(SCREEN).is_some_and(|view| view.counting());
        if ahead {
            self.declare_work(
                host,
                (native_index::WORK_KEY, WORK_DUE),
                native_index::DELAY_MS,
            );
        }
        let more = match (self.screens.top(SCREEN), &self.docs) {
            (Some(view), Some(docs)) => {
                // What the book's text lacks is kept, and the first page's
                // marks are asked, here, after it is shown.
                view.packs_step(host);
                view.marks_step(host, docs);
                view.count_step(host, docs)
            }
            _ => None,
        };
        match (more, ahead) {
            (Some(delay), false) => {
                self.declare_work(host, (native_index::WORK_KEY, WORK_DUE), delay);
            }
            // Counted: the step declared ahead is not needed.
            (None, true) => self.cancel_work(host, native_index::WORK_KEY),
            _ => {}
        }
    }
}
