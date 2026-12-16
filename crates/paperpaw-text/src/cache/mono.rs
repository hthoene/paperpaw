//! Small glyphs of a bitmap pack, already thresholded for a one-bit
//! display. Fixed slots use part of the glyph budget. A collision simply
//! replaces a glyph; neither the colour nor the canvas position is cached.
use super::{Font, Lru};
use crate::{TextStyle, glyph_x};
use paperpaw_graphics::Canvas;

const ROWS: usize = 24;
// The cache is also live while browsing the library or using the store.
// Keep its initial allocation below 3 KiB on the X4.
const SLOTS: usize = 32;
const BYTES: usize = SLOTS * size_of::<Option<Stamp>>();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Identity {
    font: u16,
    size: u32,
    ch: char,
    ink: u16,
}

#[derive(Debug, Clone)]
pub(crate) struct Stamp {
    key: Identity,
    left: i16,
    top: i16,
    advance: f32,
    width: u16,
    height: u16,
    rows: [u16; ROWS],
}

impl Stamp {
    pub(crate) fn draw(
        &self,
        canvas: &mut Canvas<'_>,
        style: &TextStyle<'_>,
        pen: f32,
        baseline: i32,
        lone: bool,
    ) -> Option<f32> {
        let x = glyph_x(pen, self.left, lone);
        let y = baseline.saturating_add(i32::from(self.top));
        canvas
            .draw_mono_mask(
                x,
                y,
                self.width,
                &self.rows[..usize::from(self.height)],
                style.color,
            )
            .then_some(self.advance)
    }
}

impl Lru {
    pub(super) fn stamp_for(
        &mut self,
        style: &TextStyle<'_>,
        ch: char,
        ink: u16,
    ) -> Option<&Stamp> {
        let key = Identity {
            font: style.font_index,
            size: style.size.to_bits(),
            ch,
            ink,
        };
        let slot = (ch as usize + usize::from(key.font) * 17) % SLOTS;
        if self.stamps.is_empty() {
            if self.capacity < 2 * BYTES || self.bytes > self.capacity - BYTES {
                return None;
            }
            self.stamps.try_reserve_exact(SLOTS).ok()?;
            self.stamps.resize(SLOTS, None);
            self.bytes += BYTES;
        }
        let entry = &mut self.stamps[slot];
        if entry.as_ref().is_none_or(|stamp| stamp.key != key) {
            let Font::Bitmap(font) = style.font else {
                return None;
            };
            let glyph = font.glyph(style.font.shown(ch), style.size);
            if glyph.width > 16 || usize::from(glyph.height) > ROWS || glyph.data.is_empty() {
                return None;
            }
            let mut rows = [0; ROWS];
            let alphas = core::array::from_fn(|i| u8::from(ink & (1 << i) != 0));
            let source = glyph.alpha_rows(alphas);
            let mut levels = [0; 16];
            let run = &mut levels[..usize::from(glyph.width)];
            for (dy, mask) in rows.iter_mut().take(usize::from(glyph.height)).enumerate() {
                source.fill(dy as u32, 0, run);
                *mask = run
                    .iter()
                    .enumerate()
                    .fold(0, |row, (x, &on)| row | (u16::from(on) << (15 - x)));
            }
            *entry = Some(Stamp {
                key,
                left: glyph.left,
                top: glyph.top,
                width: glyph.width,
                height: glyph.height,
                advance: glyph.advance,
                rows,
            });
        }
        entry.as_ref()
    }

    pub(super) fn drop_stamps(&mut self) {
        if !self.stamps.is_empty() {
            self.stamps = alloc::vec::Vec::new();
            self.bytes -= BYTES;
        }
    }
}
