//! The buttons and the touch screen (the X4 Pro's), read in a timer's
//! interrupt every [`SAMPLE_MS`]: a press is seen while PaperPaw is busy
//! for a second or more (laying out a page, counting a book's pages), and
//! waits in a queue until the main loop takes it ([`next`]). Each keeps
//! the time it came, so a long press stays long.
//!
//! The battery and the clock chip change slowly: the main loop reads and
//! sets them when it needs to ([`percent`], [`keep_time`]), with the parts
//! taken out of the interrupt's hands meanwhile. On the I²C bus of the
//! X4 Pro and the X4 Classic a reading takes a millisecond or two: in the
//! interrupt it would hold off every other one (the radio's too).
//!
//! The same interrupt can note where the processor is each time, for
//! finding out where the time goes ([`profile`]).

#[cfg(feature = "remote")]
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use critical_section::Mutex;
use esp_hal::Blocking;
use esp_hal::gpio::Input;
use esp_hal::handler;
use esp_hal::time::Duration;
use esp_hal::timer::PeriodicTimer;
use paperpaw_x4::buttons::Debouncer;
use paperpaw_x4::changes::{Finger, Queue, Reading};
use paperpaw_x4::escape::{CallWatch, Escape, Step};

use crate::board::Keys;

/// How often the buttons are read.
const SAMPLE_MS: u64 = 5;
/// How often the battery is read at most.
const BATTERY_MS: u64 = 1000;
/// Presses and releases waiting; more are dropped. A finger's moves
/// while the last one waits take its place (see [`Queue::push`]).
const QUEUE: usize = 32;

/// A finger on the touch screen, on the upright screen: down (with where
/// the controller had it, to look into), moved, lifted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(any(feature = "x4-pro", feature = "remote")),
    expect(dead_code, reason = "only the X4 Pro has a touch screen")
)]
pub enum Touch {
    Down(u16, u16, (u16, u16)),
    Move(u16, u16),
    Up(u16, u16),
    /// The home key (a touch key below the X4 Pro's screen) went down or
    /// up: a button.
    #[cfg_attr(
        any(all(feature = "remote", not(feature = "x4-pro")), feature = "picco"),
        expect(dead_code, reason = "only the X4 Pro has a home key")
    )]
    Home(bool),
}

/// What happened, and when (ms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// A button went down (`true`) or up.
    Button(&'static str, bool, u64),
    Touch(Touch, u64),
}

/// What the interrupt reads with, and what it found.
pub struct Sampler {
    timer: PeriodicTimer<'static, Blocking>,
    /// Taken out while the main loop reads the battery or sets the clock
    /// ([`with_keys`]): the interrupt passes over them meanwhile.
    keys: Option<Keys>,
    power: Input<'static>,
    debouncer: Debouncer,
    /// Woken by the power button, it is still down: it counts once let go.
    power_armed: bool,
    /// Power held long enough to get out (timed here, in the interrupt, never
    /// from the main loop).
    escape: Escape,
    /// Which plugin call has run unchanged for how long, for the escape's
    /// reset to blame a call that outlived the grace and no other.
    call: CallWatch,
    queue: Queue<Change, QUEUE>,
}

static SAMPLER: Mutex<RefCell<Option<Sampler>>> = Mutex::new(RefCell::new(None));
/// Where the processor was at each reading, while profiling.
#[cfg(feature = "remote")]
static PROFILE: Mutex<RefCell<Option<Vec<u32>>>> = Mutex::new(RefCell::new(None));
/// Places noted at most (4 bytes each): 15 s.
#[cfg(feature = "remote")]
const PROFILE_SAMPLES: usize = 3000;
/// Memory left free for PaperPaw while profiling.
#[cfg(feature = "remote")]
const PROFILE_SPARE: usize = 64 * 1024;
/// The battery's last reading: when (ms since the start), its charge in
/// percent and its voltage in millivolts.
static BATTERY: Mutex<Cell<Option<(u64, u8, u16)>>> = Mutex::new(Cell::new(None));
/// When the readings began (ms since the start).
static STARTED: AtomicU32 = AtomicU32::new(0);
/// The power button is down now (not debounced).
static POWER_DOWN: AtomicBool = AtomicBool::new(false);
/// The escape (G12, `paperpaw_x4::escape`): Power held 8 s asked the main
/// loop to switch off (`ESCAPE_ASKED`); the main loop took it
/// (`ESCAPE_TAKEN`); `ESCAPE_ON` false while the device switches off by
/// itself. Plain loads and stores: the chip has no atomic swaps, and each
/// has one writer (the interrupt sets the first, the main loop the second
/// and the third), only ever from false to true: letting go of the key
/// withdraws nothing. A taken request ends in the power-off or a reset, and
/// a reset starts them all anew.
static ESCAPE_ASKED: AtomicBool = AtomicBool::new(false);
static ESCAPE_TAKEN: AtomicBool = AtomicBool::new(false);
static ESCAPE_ON: AtomicBool = AtomicBool::new(true);
/// Readings so far, and the last ones of the two ladders, to look into.
static SAMPLES: AtomicU32 = AtomicU32::new(0);
static LEVELS: AtomicU32 = AtomicU32::new(0);

fn millis() -> u64 {
    esp_hal::time::Instant::now()
        .duration_since_epoch()
        .as_millis()
}

impl Sampler {
    pub fn new(
        mut timer: PeriodicTimer<'static, Blocking>,
        keys: Keys,
        power: Input<'static>,
    ) -> Self {
        timer.set_interrupt_handler(sample);
        Self {
            timer,
            keys: Some(keys),
            power,
            debouncer: Debouncer::new(),
            power_armed: false,
            escape: Escape::new(),
            call: CallWatch::new(),
            queue: Queue::new(),
        }
    }

    /// One reading of the buttons and the touch screen.
    fn read(&mut self) {
        let Some(keys) = self.keys.as_mut() else {
            return;
        };
        let now = millis();
        let power_down = self.power.is_low();
        POWER_DOWN.store(power_down, Ordering::Relaxed);
        self.power_armed |= !power_down;
        let held = power_down && self.power_armed;
        #[cfg(feature = "ppn5")]
        self.call.observe(now, crate::safe_mode::running_call());
        match self.escape.update(
            now,
            held,
            ESCAPE_ON.load(Ordering::Relaxed),
            ESCAPE_TAKEN.load(Ordering::Relaxed),
        ) {
            Step::Idle => {}
            Step::Ask => ESCAPE_ASKED.store(true, Ordering::Relaxed),
            Step::Force => escape_reset(self.call.blame(now)),
        }
        let (reading, levels) = keys.read(self.power_armed && power_down);
        #[cfg(feature = "remote")]
        let reading = paperpaw_x4::buttons::State(reading.0 | clicked(now).0);
        // Only the interrupt writes it (the X4's chip has no atomic adds).
        SAMPLES.store(
            SAMPLES.load(Ordering::Relaxed).wrapping_add(1),
            Ordering::Relaxed,
        );
        LEVELS.store(levels, Ordering::Relaxed);
        let queue = &mut self.queue;
        let mut push = |change: Change| {
            queue.push(change);
            paperpaw_sdk::native::work::input_waiting(true);
        };
        self.debouncer.update(reading, now, &mut |name, down, at| {
            push(Change::Button(name, down, at));
        });
        keys.touch(&mut |touch| push(Change::Touch(touch, now)));
        #[cfg(feature = "remote")]
        if let Some(touch) = dragged(now) {
            push(Change::Touch(touch, now));
        }
    }
}

impl Reading for Change {
    fn finger(&self) -> Option<Finger> {
        match self {
            Change::Touch(Touch::Down(x, y, _), _) => Some(Finger::Down(*x, *y)),
            Change::Touch(Touch::Move(x, y), _) => Some(Finger::Move(*x, *y)),
            Change::Touch(Touch::Up(..), _) => Some(Finger::Up),
            Change::Touch(Touch::Home(_), _) | Change::Button(..) => None,
        }
    }
}

/// A finger moved by the remote control (`drag`), read as the touch
/// controller's readings are: where it goes, in how many steps, how far
/// apart, the step it is at and when the next is due.
#[cfg(feature = "remote")]
#[derive(Debug, Clone, Copy)]
struct Drag {
    from: (u16, u16),
    to: (u16, u16),
    steps: u32,
    ms: u16,
    step: u32,
    due: u64,
}

#[cfg(feature = "remote")]
static DRAG: Mutex<Cell<Option<Drag>>> = Mutex::new(Cell::new(None));

/// Moves a finger from `from` to `to` in `steps` steps `ms` apart, read in
/// the interrupt as the touch controller's readings are.
#[cfg(feature = "remote")]
pub fn drag(from: (u16, u16), to: (u16, u16), steps: u16, ms: u16) {
    let drag = Drag {
        from,
        to,
        steps: u32::from(steps),
        ms,
        step: 0,
        due: millis(),
    };
    critical_section::with(|cs| DRAG.borrow(cs).set(Some(drag)));
}

/// The finger of the remote control's drag, where a reading is due.
#[cfg(feature = "remote")]
fn dragged(now: u64) -> Option<Touch> {
    critical_section::with(|cs| {
        let cell = DRAG.borrow(cs);
        let mut drag = cell.get().filter(|d| d.due <= now)?;
        let along = |a: u16, b: u16| {
            let (a, b) = (i64::from(a), i64::from(b));
            let (n, i) = (i64::from(drag.steps), i64::from(drag.step));
            (a + (b - a) * i / n) as u16
        };
        let touch = match drag.step {
            0 => Touch::Down(drag.from.0, drag.from.1, drag.from),
            step if step <= drag.steps => {
                Touch::Move(along(drag.from.0, drag.to.0), along(drag.from.1, drag.to.1))
            }
            _ => Touch::Up(drag.to.0, drag.to.1),
        };
        drag.step += 1;
        drag.due = now + u64::from(drag.ms);
        cell.set((drag.step <= drag.steps + 1).then_some(drag));
        Some(touch)
    })
}

/// Clicks of a button by the remote control (`clicks`): which, how many
/// are left, how far apart, held how long, and when the next begins.
#[cfg(feature = "remote")]
#[derive(Debug, Clone, Copy)]
struct Clicks {
    button: &'static str,
    left: u16,
    every: u16,
    held: u16,
    jitter: u16,
    seed: u32,
    next: u64,
}

#[cfg(feature = "remote")]
static CLICKS: Mutex<Cell<Option<Clicks>>> = Mutex::new(Cell::new(None));

/// Clicks `button` `count` times, `every` ms apart (give or take
/// `jitter`), held `held` ms each, read in the interrupt as the button's
/// own readings are.
#[cfg(feature = "remote")]
pub fn clicks(button: &'static str, count: u16, every: u16, held: u16, jitter: u16) {
    let clicks = Clicks {
        button,
        left: count,
        every,
        held,
        jitter,
        seed: 1,
        next: millis(),
    };
    critical_section::with(|cs| CLICKS.borrow(cs).set(Some(clicks)));
}

/// What the remote control's clicks hold down now.
#[cfg(feature = "remote")]
fn clicked(now: u64) -> paperpaw_x4::buttons::State {
    use paperpaw_x4::buttons::{ALL, State};
    critical_section::with(|cs| {
        let cell = CLICKS.borrow(cs);
        let Some(mut clicks) = cell.get() else {
            return State(0);
        };
        if now >= clicks.next + u64::from(clicks.held) {
            // This one let go: the next, if any is left.
            clicks.left = clicks.left.saturating_sub(1);
            let gap = paperpaw_x4::remote::click_gap(clicks.every, clicks.jitter, &mut clicks.seed);
            clicks.next += u64::from(gap);
            cell.set((clicks.left > 0).then_some(clicks));
            return State(0);
        }
        if now < clicks.next {
            return State(0);
        }
        let mut down = [false; ALL.len()];
        if let Some(i) = ALL.iter().position(|b| *b == clicks.button) {
            down[i] = true;
        }
        State::keys(down)
    })
}

#[handler]
fn sample() {
    critical_section::with(|cs| {
        #[cfg(feature = "remote")]
        if let Some(places) = PROFILE.borrow_ref_mut(cs).as_mut()
            && places.len() < places.capacity()
        {
            // The place the interrupt came at.
            #[cfg(target_arch = "riscv32")]
            {
                let pc: u32;
                // SAFETY: reads a register, changes nothing.
                unsafe { core::arch::asm!("csrr {0}, mepc", out(reg) pc) };
                places.push(pc);
            }
        }
        if let Some(sampler) = SAMPLER.borrow_ref_mut(cs).as_mut() {
            sampler.timer.clear_interrupt();
            sampler.read();
        }
    });
}

/// The escape's last resort: the main loop did not answer, the processor
/// starts again. RTC memory survives, so the next start knows the place
/// (`power::at::ESCAPE`) and, with `blame` (a plugin's call has run past the
/// grace), which plugin's call was running (`safe_mode`): it is switched off
/// and the plugin manager says why. Without it no plugin is blamed.
fn escape_reset(
    #[cfg_attr(not(feature = "ppn5"), allow(unused_variables))] blame: paperpaw_x4::escape::Blame,
) -> ! {
    #[cfg(feature = "ppn5")]
    crate::safe_mode::escape_reset(blame);
    crate::power::mark(crate::power::at::ESCAPE);
    esp_hal::system::software_reset()
}

/// Whether Power was held long enough to get out and the main loop has not
/// taken it yet: it switches off the way it does when it sleeps for good.
pub fn escape_requested() -> bool {
    ESCAPE_ASKED.load(Ordering::Relaxed) && !ESCAPE_TAKEN.load(Ordering::Relaxed)
}

/// The main loop takes the request: the reset stays off, the clean way goes
/// on (a hang in it is the watchdogs').
pub fn escape_take() {
    ESCAPE_TAKEN.store(true, Ordering::Relaxed);
}

/// The device is switching off by itself: holding Power meanwhile (a sleeve
/// pressing it) must not start it again.
pub fn escape_off() {
    ESCAPE_ON.store(false, Ordering::Relaxed);
}

/// Starts reading in the timer's interrupt.
pub fn start(mut sampler: Sampler) {
    STARTED.store(millis() as u32, Ordering::Relaxed);
    sampler.read();
    let _ = sampler.timer.start(Duration::from_millis(SAMPLE_MS));
    sampler.timer.listen();
    critical_section::with(|cs| SAMPLER.replace(cs, Some(sampler)));
}

/// Reads the buttons now, e.g. after a light sleep, in which the timer
/// that reads them stops.
pub fn sample_now() {
    critical_section::with(|cs| {
        if let Some(sampler) = SAMPLER.borrow_ref_mut(cs).as_mut() {
            sampler.read();
        }
    });
}

/// Whether a press or release is under way, not counted yet (it has to
/// hold, see `buttons::Debouncer`): the main loop stays awake meanwhile,
/// so that the readings every [`SAMPLE_MS`] count it at once.
pub fn settling() -> bool {
    critical_section::with(|cs| {
        SAMPLER
            .borrow_ref(cs)
            .as_ref()
            .is_some_and(|s| s.debouncer.settling())
    })
}

/// Whether a press or release waits for the main loop.
pub fn waiting() -> bool {
    critical_section::with(|cs| {
        SAMPLER
            .borrow_ref(cs)
            .as_ref()
            .is_some_and(|s| !s.queue.is_empty())
    })
}

/// The next press or release, oldest first.
pub fn next() -> Option<Change> {
    critical_section::with(|cs| {
        let mut sampler = SAMPLER.borrow_ref_mut(cs);
        let queue = &mut sampler.as_mut()?.queue;
        let change = queue.pop();
        paperpaw_sdk::native::work::input_waiting(!queue.is_empty());
        change
    })
}

/// Starts noting where the processor is (`true`), or stops and gives what
/// was noted.
#[cfg(feature = "remote")]
pub fn profile(start: bool) -> Option<Vec<u32>> {
    critical_section::with(|cs| {
        let mut profile = PROFILE.borrow_ref_mut(cs);
        if start {
            let mut places = Vec::new();
            if esp_alloc::HEAP.free() > PROFILE_SAMPLES * 4 + PROFILE_SPARE {
                let _ = places.try_reserve_exact(PROFILE_SAMPLES);
            }
            *profile = Some(places);
            None
        } else {
            profile.take()
        }
    })
}

/// Runs `work` on the parts the interrupt reads with, taken out of its
/// hands for the time (it passes over them), so slow work on them holds
/// no interrupt off. From the main loop only.
fn with_keys<R>(work: impl FnOnce(&mut Keys) -> R) -> Option<R> {
    let mut keys = critical_section::with(|cs| SAMPLER.borrow_ref_mut(cs).as_mut()?.keys.take())?;
    let done = work(&mut keys);
    critical_section::with(|cs| {
        if let Some(s) = SAMPLER.borrow_ref_mut(cs).as_mut() {
            s.keys = Some(keys);
        }
    });
    Some(done)
}

/// Gives the clock chip the time (on the X4 Pro and X4 Classic; the X4
/// has none).
pub fn keep_time(unix_ms: i64) {
    with_keys(|keys| keys.set_clock(unix_ms));
}

/// Shows the Picco's front light (`light_picco`): brightness and warmth in
/// percent, or off. Its driver is on the touch screen's bus.
#[cfg(feature = "picco")]
pub fn light(show: Option<(u8, u8)>) {
    with_keys(|keys| keys.light(show));
}

/// The battery's charge in percent and its voltage in millivolts (0 until
/// read), read again when the last reading is [`BATTERY_MS`] old.
fn battery() -> (u8, u16) {
    let now = millis();
    let last = critical_section::with(|cs| BATTERY.borrow(cs).get());
    if let Some((at, percent, millivolts)) = last
        && now - at < BATTERY_MS
    {
        return (percent, millivolts);
    }
    match with_keys(Keys::battery).flatten() {
        Some((percent, millivolts)) => {
            critical_section::with(|cs| BATTERY.borrow(cs).set(Some((now, percent, millivolts))));
            (percent, millivolts)
        }
        None => last.map_or((0, 0), |(_, percent, millivolts)| (percent, millivolts)),
    }
}

/// A fresh reading of the battery's charge in percent, `None` if it could
/// not be read: never the last one kept, which a failing reading would
/// leave in place for good (a sleeping reader must notice a battery it
/// cannot read).
#[cfg(feature = "asleep-light")]
pub fn percent_now() -> Option<u8> {
    let (percent, millivolts) = with_keys(Keys::battery).flatten()?;
    if millivolts == 0 {
        return None;
    }
    critical_section::with(|cs| {
        BATTERY
            .borrow(cs)
            .set(Some((millis(), percent, millivolts)))
    });
    Some(percent)
}

/// The battery's voltage, in millivolts.
pub fn millivolts() -> u16 {
    battery().1
}

/// The battery's charge, in percent.
pub fn percent() -> u8 {
    battery().0
}

/// Readings so far, and the last readings of the front and side ladders.
#[cfg(feature = "remote")]
pub fn stats() -> (u32, u16, u16) {
    let levels = LEVELS.load(Ordering::Relaxed);
    (
        SAMPLES.load(Ordering::Relaxed),
        (levels >> 16) as u16,
        levels as u16,
    )
}

/// Whether `button` is held now (the X4 Pro's home key as one), once the
/// readings since the start had time to settle: for keys held at
/// power-on.
pub fn held(button: &str) -> bool {
    // A few readings past the debouncing.
    let settled = paperpaw_x4::buttons::DEBOUNCE_MS + 4 * SAMPLE_MS + 2 * SAMPLE_MS;
    while millis() < STARTED.load(Ordering::Relaxed) as u64 + settled {
        core::hint::spin_loop();
    }
    critical_section::with(|cs| {
        SAMPLER.borrow_ref(cs).as_ref().is_some_and(|s| {
            s.debouncer.is_down(button)
                || (button == paperpaw_platform::buttons::HOME
                    && s.keys.as_ref().is_some_and(Keys::home_down))
        })
    })
}

/// Whether the power button is down now.
pub fn power_down() -> bool {
    POWER_DOWN.load(Ordering::Relaxed)
}

/// Stops the readings but keeps the sampler, for a light sleep that only
/// the power button or the clock ends ([`power_nap`]); [`resume`] goes on.
#[cfg(feature = "asleep-light")]
pub fn pause() {
    critical_section::with(|cs| {
        if let Some(sampler) = SAMPLER.borrow_ref_mut(cs).as_mut() {
            sampler.timer.unlisten();
            let _ = sampler.timer.cancel();
        }
    });
}

/// Goes on reading after [`pause`]. The press of the power button that
/// ended the sleep, still down, counts once it is let go, not as a press.
#[cfg(feature = "asleep-light")]
pub fn resume() {
    critical_section::with(|cs| {
        if let Some(sampler) = SAMPLER.borrow_ref_mut(cs).as_mut() {
            sampler.power_armed = false;
            sampler.read();
            let _ = sampler.timer.start(Duration::from_millis(SAMPLE_MS));
            sampler.timer.listen();
        }
    });
}

/// Forgets the presses and releases since the readings went on (the sleep
/// screen drawn again while asleep, [`resume`]): none reaches the kernel
/// after the sleep, and the readings start anew as at a wake, a button held
/// now counting once it is let go. Whether the power button was pressed
/// among them.
#[cfg(feature = "asleep-light")]
pub fn forget_presses() -> bool {
    critical_section::with(|cs| {
        let mut sampler = SAMPLER.borrow_ref_mut(cs);
        let Some(sampler) = sampler.as_mut() else {
            return false;
        };
        let mut power = false;
        while let Some(change) = sampler.queue.pop() {
            power |= matches!(
                change,
                Change::Button(paperpaw_platform::buttons::POWER, true, _)
            );
        }
        paperpaw_sdk::native::work::input_waiting(false);
        sampler.debouncer = Debouncer::new();
        sampler.power_armed = false;
        power
    })
}

/// Runs `sleep`, a light sleep, with the power button as a source that ends
/// it, and says whether the button is down after it. With the readings
/// paused: nothing else runs while it sleeps, interrupts are held off, so
/// that the button's interrupt is neither taken nor left pending.
#[cfg(feature = "asleep-light")]
pub fn power_nap(sleep: impl FnOnce()) -> bool {
    critical_section::with(|cs| {
        let mut sampler = SAMPLER.borrow_ref_mut(cs);
        let Some(sampler) = sampler.as_mut() else {
            return false;
        };
        sampler.power.listen(esp_hal::gpio::Event::LowLevel);
        sleep();
        sampler.power.unlisten();
        sampler.power.clear_interrupt();
        sampler.power.is_low()
    })
}

/// Whether the power button is down, read from the pin (the readings may
/// be paused).
#[cfg(feature = "asleep-light")]
pub fn power_pin_low() -> bool {
    critical_section::with(|cs| {
        SAMPLER
            .borrow_ref(cs)
            .as_ref()
            .is_some_and(|sampler| sampler.power.is_low())
    })
}

/// Stops reading and gives back the power button, e.g. to wake the X4
/// from its deep sleep.
pub fn stop() -> Option<Input<'static>> {
    // The Picco's touch controller sleeps with it.
    #[cfg(feature = "picco")]
    with_keys(Keys::sleep_touch);
    critical_section::with(|cs| {
        let mut sampler = SAMPLER.borrow_ref_mut(cs).take()?;
        sampler.timer.unlisten();
        let _ = sampler.timer.cancel();
        Some(sampler.power)
    })
}
