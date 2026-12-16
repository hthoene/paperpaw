//! Reuse a layout only while the page, its neighbour and their settings match.
use super::*;

impl Open {
    /// Takes `page`, laid out with `key`, as the page on show. The words (and
    /// with them the marks, the plugins' marks and what can be chosen) are those
    /// of the page before: they are let go of here and made again at the draw,
    /// so a page never shows or saves a mark by another page's words (#265).
    pub(super) fn put_page(&mut self, page: Page, key: LayoutKey) {
        self.ink = None;
        self.page = Some(page);
        self.verified = false;
        self.missing = pictures::Missing::default();
        self.laid = Some(key);
        self.words = Vec::new();
    }

    pub(super) fn forget_previews(&mut self) {
        self.ink = None;
        self.ahead = None;
        self.reverse = None;
    }

    pub(super) fn preview(&mut self, to: (u32, u32), key: LayoutKey) -> Option<Ahead> {
        let wanted = |a: &mut Ahead| a.matches(self.at, to, key);
        self.ahead
            .take_if(wanted)
            .or_else(|| self.reverse.take_if(wanted))
    }

    pub(super) fn show_preview(&mut self, preview: Ahead) {
        self.put_page(preview.page, preview.key);
        self.verified = true;
        self.ink = preview.ink;
        if preview.chapter.is_some() {
            self.chapter = preview.chapter;
        }
    }

    /// Returning to text needs no new layout. Picture handles, on the
    /// other hand, are only valid for the frame that requested them.
    pub(super) fn move_to(&mut self, to: (u32, u32)) {
        self.forget_previews();
        let requested = core::mem::replace(&mut self.at, to);
        if let (Some(page), Some(key)) = (self.page.take(), self.laid)
            && self.verified
            && page.images.is_empty()
        {
            self.reverse = Some(Ahead {
                from: to,
                requested,
                key,
                page,
                chapter: self.chapter.take_if(|c| !c.covers(to)),
                ink: None,
            });
        }
    }
}
