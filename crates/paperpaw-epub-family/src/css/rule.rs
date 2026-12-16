//! An index into the stylesheet's existing `selector<TAB>props` lines.
//! Tag and class lengths let the cascade skip a rule without scanning it.
//! Only a match needs the properties at the end of the line.

use super::Props;

#[derive(Debug)]
pub(super) struct Rule {
    start: u32,
    tag_len: u16,
    selector_len: u16,
}

impl Rule {
    pub(super) fn new(start: usize, selector: &str) -> Option<Self> {
        if selector.is_empty()
            || selector
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '>' | '+' | '~' | ':' | '[' | '#' | '*'))
        {
            return None;
        }
        let tag = match selector.split_once('.') {
            Some((tag, class)) if !class.contains('.') => tag,
            Some(_) => return None,
            None => selector,
        };
        // Source selectors fit MAX_PART. A cache line fits 64 KiB including
        // its tab. Keep the conversions checked for damaged input as well.
        Some(Self {
            start: start.try_into().ok()?,
            tag_len: tag.len().try_into().ok()?,
            selector_len: selector.len().try_into().ok()?,
        })
    }

    pub(super) fn lowercase_tag(&self, text: &mut str) {
        let start = self.start as usize;
        text[start..start + usize::from(self.tag_len)].make_ascii_lowercase();
    }

    pub(super) fn specificity(&self) -> u8 {
        u8::from(self.tag_len != 0) + 2 * u8::from(self.tag_len != self.selector_len)
    }

    pub(super) fn selector<'a>(&self, text: &'a str) -> &'a str {
        let start = self.start as usize;
        &text[start..start + usize::from(self.selector_len)]
    }

    pub(super) fn matches(&self, text: &str, tag: &str, classes: &str) -> bool {
        let (element, class) = self.selector(text).split_at(usize::from(self.tag_len));
        (element.is_empty() || element == tag)
            && class.strip_prefix('.').is_none_or(|name| {
                classes
                    .split_ascii_whitespace()
                    .any(|candidate| candidate == name)
            })
    }

    pub(super) fn props(&self, text: &str) -> Props {
        Props::decode(&self.line(text)[usize::from(self.selector_len) + 1..])
    }

    pub(super) fn line<'a>(&self, text: &'a str) -> &'a str {
        text[self.start as usize..]
            .split_inclusive('\n')
            .next()
            .unwrap_or_default()
    }
}
