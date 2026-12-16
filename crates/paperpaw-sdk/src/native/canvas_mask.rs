//! Optional one-bit ink prepared by linked plugins. The frame stays owned
//! by the plugin. The host lends its ordinary drawing scope just for the
//! callback, so drawing uses the same handles and clipping as a live pass.
#[cfg(feature = "kernel")]
use super::FrameRect;
use super::{Canvas, Error, Host};
#[cfg(feature = "kernel")]
use core::ffi::c_void;
use paperpaw_graphics::Framebuffer;
#[cfg(feature = "kernel")]
use paperpaw_platform::PixelFormat;

#[cfg(feature = "kernel")]
use core::sync::atomic::{AtomicPtr, Ordering};

/// The shell provides this only for its own linked host table.
#[cfg(feature = "kernel")]
#[doc(hidden)]
#[allow(
    missing_debug_implementations,
    reason = "contains the generated host table"
)]
pub struct MaskHost {
    pub table: &'static paperpaw_native::host_glue::PpHost,
    pub render: unsafe fn(*mut c_void, &mut Framebuffer, &mut dyn FnMut()) -> bool,
    pub paint: unsafe fn(*mut c_void, &Framebuffer) -> bool,
}

#[cfg(feature = "kernel")]
static LINK: AtomicPtr<MaskHost> = AtomicPtr::new(core::ptr::null_mut());

/// # Safety
/// Both callbacks must accept every context of this host table, call
/// synchronously and never retain the framebuffer or callback.
#[cfg(feature = "kernel")]
#[doc(hidden)]
pub unsafe fn install(link: &'static MaskHost) {
    LINK.store(core::ptr::from_ref(link).cast_mut(), Ordering::Release);
}

#[cfg(feature = "kernel")]
fn linked(host: &Host<'_>) -> Option<&'static MaskHost> {
    // SAFETY: only static, shared references are published by install.
    let link = unsafe { LINK.load(Ordering::Acquire).as_ref() }?;
    core::ptr::eq(host.table, link.table).then_some(link)
}

/// A disposable prefix of a monochrome text layer. Other hosts, low
/// memory, and interrupted draws all take the normal rendering path.
#[derive(Debug)]
pub struct Mask(Framebuffer);

impl Mask {
    /// Prepare at most half the screen per neighbour and leave room for
    /// drawing and the next SD read. The rest always uses live glyphs.
    #[cfg(feature = "kernel")]
    pub fn prepare(
        host: &Host<'_>,
        width: u16,
        height: u16,
        mut draw: impl FnMut(&Canvas<'_>, i32) -> Result<(), Error>,
    ) -> Option<Self> {
        let link = linked(host)?;
        let stride = usize::from(width).div_ceil(8);
        let budget = paperpaw_image::heap_free()?
            .saturating_sub(48 * 1024)
            .min(24 * 1024);
        let rows = (budget.checked_div(stride)? as u16).min(height / 2);
        // A refresh in flight can split the available heap into bands.
        // Fall back to a smaller prefix if the full band is fragmented.
        let mut frame = [rows, height / 4]
            .into_iter()
            .filter(|&n| n != 0 && n <= rows && n >= height / 4)
            .find_map(|n| Framebuffer::banded(width, height, n, PixelFormat::Mono1).ok())?;
        let rows = frame.rows();
        let area = FrameRect::new(0, 0, u32::from(width), u32::from(height));
        let clip = FrameRect::new(0, 0, u32::from(width), u32::from(rows));
        let mut ok = false;
        // SAFETY: linked checked this callback's host table. The scope
        // ends before the frame can be moved out of this function.
        let ran = unsafe {
            (link.render)(host.ctx, &mut frame, &mut || {
                ok = draw(&Canvas::from(host, area, clip), i32::from(rows)).is_ok();
            })
        };
        (ran && ok).then_some(Self(frame))
    }

    /// A separately loaded plugin does not share the kernel's drawing scope.
    #[cfg(not(feature = "kernel"))]
    pub fn prepare(
        _: &Host<'_>,
        _: u16,
        _: u16,
        _: impl FnMut(&Canvas<'_>, i32) -> Result<(), Error>,
    ) -> Option<Self> {
        None
    }

    /// Apply just the black pixels. Zero rows means draw normally.
    pub fn paint(&self, canvas: &Canvas<'_>) -> i32 {
        #[cfg(feature = "kernel")]
        if let Some(link) = linked(canvas.host)
            // SAFETY: the live canvas and context belong to this host.
            && unsafe { (link.paint)(canvas.host.ctx, &self.0) }
        {
            return i32::from(self.0.rows());
        }
        let _ = (canvas, &self.0);
        0
    }
}
