//! One-bit masks for glyphs and prepared text rows.
use super::{Canvas, Color, Framebuffer};

impl Canvas<'_> {
    /// Composite black ink over an existing background, preserving
    /// highlights. Returns false if the formats, coverage or clip require
    /// drawing the text directly. A fully clipped layer succeeds without
    /// changing the frame.
    pub fn overlay_ink(&mut self, ink: &Framebuffer) -> bool {
        use paperpaw_platform::PixelFormat;
        if self.origin != (0, 0)
            || self.clip.x != 0
            || self.clip.width != ink.width()
            || !ink.width().is_multiple_of(8)
            || ink.format() != PixelFormat::Mono1
            || self.framebuffer.format() != PixelFormat::Mono1
            || self.mono_coverage() != ink.mono_coverage()
            || self.is_blind()
            || self.framebuffer.is_probe()
            || self.is_describing()
            || ink.is_blind()
            || ink.is_inverted()
        {
            return false;
        }
        let Some(rect) = self.clip.intersection(&ink.band()) else {
            return true;
        };
        let inverted = self.framebuffer.is_inverted();
        let (data, stride, top) = self.framebuffer.rows_mut();
        let start = usize::from(rect.y - top) * stride;
        let src = ink.view_rows(rect);
        for (dst, mask) in data[start..]
            .chunks_mut(stride)
            .zip(src.data.chunks(src.stride))
        {
            if inverted {
                for (d, &v) in dst.iter_mut().zip(mask) {
                    *d |= !v;
                }
            } else {
                for (d, &v) in dst.iter_mut().zip(mask) {
                    *d &= v;
                }
            }
        }
        self.framebuffer.mark_dirty(rect);
        true
    }

    /// Draw a narrow one-bit mask, most significant pixel first, on a
    /// monochrome frame. Returns false if the caller should use its original
    /// coverage data instead (grays, probes, or a wider mask).
    pub fn draw_mono_mask(
        &mut self,
        x: i32,
        y: i32,
        width: u16,
        rows: &[u16],
        color: Color,
    ) -> bool {
        if width > 16
            || self.framebuffer.format() != paperpaw_platform::PixelFormat::Mono1
            || self.framebuffer.is_probe()
            || self.framebuffer.is_blind()
        {
            return false;
        }
        let Some(rect) = self.clip_signed(x, y, u32::from(width), rows.len() as u32) else {
            return true;
        };
        let dx = (i64::from(rect.x) - i64::from(x) - i64::from(self.origin.0)) as usize;
        let dy = (i64::from(rect.y) - i64::from(y) - i64::from(self.origin.1)) as usize;
        let ink = if self.framebuffer.encode(color) & 1 == 0 {
            0
        } else {
            0xff
        };
        let (data, stride, top) = self.framebuffer.rows_mut();
        let shift = usize::from(rect.x % 8);
        let width = usize::from(rect.width);
        let visible = (0xffffu16 >> dx) & (0xffffu16 << (16 - width - dx));
        let offset = usize::from(rect.y - top) * stride + usize::from(rect.x / 8);
        let count = (width + shift).div_ceil(8);
        for (&mask, row) in rows[dy..dy + usize::from(rect.height)]
            .iter()
            .zip(data[offset..].chunks_mut(stride))
        {
            let bits = u32::from(mask & visible) << (8 + dx - shift);
            for (dst, bits) in row[..count].iter_mut().zip(&bits.to_be_bytes()[1..]) {
                *dst = (*dst & !bits) | (ink & bits);
            }
        }
        self.framebuffer.mark_dirty(rect);
        true
    }
}
