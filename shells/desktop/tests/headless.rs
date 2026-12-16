//! The emulator run headless, as CI and bug reports run it: its command
//! line, its script steps (and what a wrong one says), and what the
//! emulated device does beyond drawing: sleeping until the power button
//! wakes it, turning its screen, restarting when a plugin asks, speaking
//! a book aloud.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "tests panic on purpose when something is wrong"
)]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The repository: two folders above this crate.
fn root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .ancestors()
        .nth(2)
        .unwrap_or(manifest)
        .to_path_buf()
}

/// A fresh library named `name` with the sample books, past the setup.
fn library(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperpaw-headless-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    let books = dir.join("books");
    fs::create_dir_all(&books).unwrap();
    for entry in fs::read_dir(root().join("samples/library/books")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), books.join(entry.file_name())).unwrap();
    }
    let setup = dir.join(".paperpaw/plugins/setup");
    fs::create_dir_all(&setup).unwrap();
    fs::write(setup.join("done"), "").unwrap();
    dir
}

/// What a run printed, and how it ended.
struct Run {
    ok: bool,
    stdout: String,
    stderr: String,
}

impl Run {
    /// The screen shown at the end, from the summary line.
    fn screen(&self) -> &str {
        let line = self.stdout.lines().last().unwrap_or_default();
        line.split("screen ")
            .nth(1)
            .and_then(|s| s.split(',').next())
            .unwrap_or_default()
    }
}

impl From<Output> for Run {
    fn from(output: Output) -> Self {
        Self {
            ok: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }
}

fn emulator(args: &[&str]) -> Run {
    Command::new(env!("CARGO_BIN_EXE_paperpaw-emu"))
        .args(args)
        .output()
        .unwrap()
        .into()
}

/// Files under `dir`, all levels.
fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return found;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files_under(&path));
        } else {
            found.push(path);
        }
    }
    found
}

/// A run that ends on a wrong argument writes nothing into the library it
/// would have used (the default one, `samples/library`, is relative to the
/// folder the emulator runs in: a test run must not fill the checkout with
/// the English hyphenation pack).
#[test]
fn a_wrong_argument_leaves_the_default_library_alone() {
    let cwd = std::env::temp_dir().join(format!("paperpaw-headless-cwd-{}", std::process::id()));
    let _ = fs::remove_dir_all(&cwd);
    fs::create_dir_all(&cwd).unwrap();
    for args in [
        &["--heap-report"][..],
        &["--script", "confirm"][..],
        &["--headless", "--config", "no/such/paperpaw.ini"][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_paperpaw-emu"))
            .args(args)
            .current_dir(&cwd)
            .output()
            .unwrap();
        assert!(!output.status.success(), "{args:?} ran");
    }
    let written = files_under(&cwd);
    let _ = fs::remove_dir_all(&cwd);
    assert!(written.is_empty(), "wrote {written:?}");
}

/// Runs `script` headless on `profile` in the library `library`, with
/// `args` more. The first-time hints are off, as they were for these tests
/// on interface 6: in a fresh library they open over the first screen shown
/// and, as on a device, take the next button (#2411).
fn run_in(library: &Path, profile: &str, script: &str, args: &[&str]) -> Run {
    Command::new(env!("CARGO_BIN_EXE_paperpaw-emu"))
        .args(["--profile", profile, "--headless", "--library"])
        .arg(library)
        .args(["--set", "help.show=false"])
        .args(["--script", script])
        .args(args)
        .output()
        .unwrap()
        .into()
}

/// The same in a fresh library named `name`, no book open at start.
fn run(name: &str, profile: &str, script: &str, args: &[&str]) -> Run {
    let library = library(name);
    let mut all = vec!["--set", "reader.open-last=false"];
    all.extend_from_slice(args);
    let run = run_in(&library, profile, script, &all);
    let _ = fs::remove_dir_all(&library);
    run
}

/// A PNG's width and height.
fn size(path: &Path) -> (u32, u32) {
    let decoder = png::Decoder::new(std::io::BufReader::new(File::open(path).unwrap()));
    let reader = decoder.read_info().unwrap();
    let info = reader.info();
    (info.width, info.height)
}

/// How many pixels of the PNG are dark (a page of text alone has a few
/// thousand, a picture of rings some tens of thousands more).
fn dark_pixels(path: &Path) -> usize {
    let decoder = png::Decoder::new(std::io::BufReader::new(File::open(path).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut bytes).unwrap();
    let step = frame.color_type.samples();
    bytes[..frame.buffer_size()]
        .chunks(step)
        .filter(|pixel| pixel[0] < 128)
        .count()
}

/// A font size smaller by a few steps brings a picture onto the first page
/// that no page showed before, so it is not decoded yet (#250): the reader asks
/// for it where it lays the page out again, and the picture is drawn.
#[test]
fn a_picture_a_font_change_brings_onto_the_page_is_asked_for_and_drawn() {
    let library = library("reflow-picture");
    let fixtures = root().join("shells/desktop/tests/fixtures-pictures/pictures.epub");
    fs::copy(fixtures, library.join("books/pictures.epub")).unwrap();
    let reader = library.join(".paperpaw/plugins/reader");
    fs::create_dir_all(&reader).unwrap();
    fs::write(
        reader.join("state.ini"),
        "[reader]\nlast = books/pictures.epub\n",
    )
    .unwrap();
    let shot = library.join("shot.png");
    let mut script = String::from("wait:600");
    for _ in 0..6 {
        script.push_str(",run:reader.font-smaller,wait:400");
    }
    let run = run_in(
        &library,
        "xteink-x4",
        &script,
        &[
            "--set",
            "core.font-size=30",
            "--screenshot",
            shot.to_str().unwrap(),
        ],
    );
    assert!(run.ok, "{}", run.stderr);
    let dark = dark_pixels(&shot);
    let _ = fs::remove_dir_all(&library);
    // The page's text alone: about 17,700; with the picture drawn: about 81,900.
    assert!(dark > 40_000, "the picture is missing: {dark} dark pixels");
}

/// What a frame of a book with status lines takes of the heap beyond what is
/// live: its status line makes one reply buffer of 4 KiB, after the registry's
/// answer is read, and a small request buffer (#248); it made two of 4 KiB and
/// a third of 4 KiB for the request, while the answer was read: 16.9 KiB above
/// the live heap before, 9.0 after. Measured by `redraw` between `reset-peak`
/// and `step:` on an X4. The book here has a question over it, and since the
/// reader draws its page then too (#359) the frame is the page's: 12.7 KiB
/// above live (it was an error frame, drawing nothing, before).
#[test]
fn a_frame_of_a_book_with_status_lines_takes_little_heap() {
    let library = library("status-frame");
    let reader = library.join(".paperpaw/plugins/reader");
    fs::create_dir_all(&reader).unwrap();
    fs::write(
        reader.join("state.ini"),
        "[reader]\nlast = books/die-verwandlung.txt\n",
    )
    .unwrap();
    let run = run_in(
        &library,
        "xteink-x4",
        "wait:6000,reset-peak,redraw,wait:300,step:frame",
        &[],
    );
    let _ = fs::remove_dir_all(&library);
    assert!(run.ok, "{}", run.stderr);
    let line = run
        .stdout
        .lines()
        .find(|line| line.starts_with("step frame:"))
        .unwrap_or_else(|| panic!("no step line in {}", run.stdout));
    let number = |after: &str| -> f64 {
        line.split(after)
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("no number after {after:?} in {line}"))
    };
    let above_live = number("peak ") - number("live ");
    assert!(
        above_live < 13.0,
        "a frame peaks {above_live} KiB above live: {line}"
    );
}

#[test]
fn help_and_the_profiles_are_printed() {
    let help = emulator(&["--help"]);
    assert!(help.ok);
    assert!(help.stdout.contains("USAGE:"), "{}", help.stdout);
    assert!(help.stdout.contains("--heap-budget"));
    let profiles = emulator(&["--list-profiles"]);
    assert!(profiles.ok);
    for id in [
        "xteink-x4",
        "xteink-x4-pro",
        "boox-go-7",
        "kobo-libra-colour",
    ] {
        assert!(
            profiles.stdout.lines().any(|l| l.starts_with(id)),
            "{id}: {}",
            profiles.stdout
        );
    }
}

/// Wrong arguments end the run with a message saying what is wrong,
/// before any window could open.
#[test]
fn wrong_arguments_are_errors_that_say_why() {
    let cases: &[(&[&str], &str)] = &[
        (&["--frobnicate"], "unknown argument `--frobnicate`"),
        (
            &["--headless", "--profile", "nope"],
            "unknown profile `nope`",
        ),
        (&["--headless", "--profile"], "--profile requires a value"),
        (
            &["--headless", "--set", "no-value"],
            "--set expects <key>=<value>",
        ),
        (
            &["--headless", "--set", "nosection=1"],
            "--set expects <section>.<key>=<value>",
        ),
        (
            &["--headless", "--heap-budget", "lots"],
            "--heap-budget expects KiB or `none`",
        ),
        (
            &["--headless", "--trace-alloc", "big"],
            "--trace-alloc expects bytes",
        ),
        (&["--heap-report"], "--heap-report requires --headless"),
        (
            &["--script", "confirm"],
            "--script, --screenshot and --repl require --headless",
        ),
        (
            &["--headless", "--config", "no/such/paperpaw.ini"],
            "cannot read no/such/paperpaw.ini",
        ),
    ];
    for (args, says) in cases {
        let run = emulator(args);
        assert!(!run.ok, "{args:?} ran");
        assert!(run.stderr.contains(says), "{args:?}: {}", run.stderr);
    }
}

/// A step the device cannot do, or that is written wrong, stops the
/// script with the step and the reason.
#[test]
fn wrong_script_steps_are_errors_that_name_the_step() {
    let cases = [
        ("xteink-x4", "tap:10:10", "has no touch screen"),
        ("xteink-x4", "swipe:1:1:2:2", "has no touch screen"),
        ("xteink-x4", "menu", "has no button `menu`"),
        ("xteink-x4", "long:home", "has no button `home`"),
        ("xteink-x4", "wait:soon", "`soon` is not a number"),
        ("xteink-x4", "serve:ever", "`ever` is not a number"),
        ("xteink-x4", "a:b:c:d:e:f", "unknown step"),
        ("xteink-x4", "run:Not An Id", "step `run:Not An Id`"),
        ("xteink-x4", "type:hi", "no text field shows"),
        (
            "xteink-x4",
            "open:settings.group:novalue",
            "`novalue` is no key=value",
        ),
        ("boox-go-7", "tap:ten:10", "`ten` is not a number"),
        (
            "boox-go-7",
            "tap-on:Nothing says this",
            "nothing on the screen says",
        ),
    ];
    let library = library("steps");
    for (profile, step, says) in cases {
        let run = run_in(
            &library,
            profile,
            step,
            &["--set", "reader.open-last=false"],
        );
        assert!(!run.ok, "{profile} {step} ran");
        assert!(
            run.stderr.contains(&format!("step `{step}`")),
            "{step}: {}",
            run.stderr
        );
        assert!(run.stderr.contains(says), "{step}: {}", run.stderr);
    }
    let _ = fs::remove_dir_all(&library);
}

/// `shot:` saves the screen in the middle of a script, `--screenshot`
/// at its end; `redraw` draws the same again.
#[test]
fn screenshots_are_taken_during_and_after_a_script() {
    let library = library("shots");
    let during = library.join("out/home.png");
    let after = library.join("menu.png");
    let script = format!("shot:{},redraw,run:core.menu", during.display());
    let run = run_in(
        &library,
        "xteink-x4",
        &script,
        &[
            "--set",
            "reader.open-last=false",
            "--screenshot",
            after.to_str().unwrap(),
        ],
    );
    assert!(run.ok, "{}", run.stderr);
    assert_eq!(run.screen(), "menu.list");
    // The X4 held upright: 480 wide, 800 high.
    assert_eq!(size(&during), (480, 800));
    assert_eq!(size(&after), (480, 800));
    assert_ne!(fs::read(&during).unwrap(), fs::read(&after).unwrap());
    let _ = fs::remove_dir_all(&library);
}

/// The power button puts the device to sleep (the sleep screen shown,
/// plugins told to save); asleep, other buttons do nothing, and power
/// wakes it where it was.
#[test]
fn power_sleeps_and_only_power_wakes() {
    let asleep = run(
        "sleep",
        "xteink-x4",
        "power,wait:500,page-forward,confirm",
        &[],
    );
    assert!(asleep.ok, "{}", asleep.stderr);
    assert!(
        asleep.stderr.contains("xteink-x4: asleep"),
        "{}",
        asleep.stderr
    );
    assert!(!asleep.stderr.contains("awake"));
    assert_eq!(asleep.screen(), "sleep.screen");
    let woken = run(
        "wake",
        "xteink-x4",
        "power,wait:500,page-forward,power,wait:500",
        &[],
    );
    assert!(woken.ok, "{}", woken.stderr);
    assert!(
        woken.stderr.contains("xteink-x4: awake"),
        "{}",
        woken.stderr
    );
    assert_eq!(woken.screen(), "home.dashboard");
}

/// The power button held opens the power menu (#266); its answer reaches the
/// power plugin whatever token it comes with. *Sleep* puts the device to sleep
/// with the sleep screen, *Switch off* (where PaperPaw switches off: the X4s)
/// shows the sleep screen and switches off, *Restart* restarts.
#[test]
fn the_power_menu_sleeps_switches_off_and_restarts() {
    let menu = "long:power,wait:500";
    let sleep = run(
        "power-menu-sleep",
        "xteink-x4",
        &format!("{menu},confirm,wait:1500"),
        &[],
    );
    assert!(sleep.ok, "{}", sleep.stderr);
    assert!(
        sleep.stderr.contains("xteink-x4: asleep"),
        "{}",
        sleep.stderr
    );
    assert_eq!(sleep.screen(), "sleep.screen");
    let off = run(
        "power-menu-off",
        "xteink-x4",
        &format!("{menu},page-forward,confirm,wait:1500"),
        &[],
    );
    assert!(off.ok, "{}", off.stderr);
    assert!(
        off.stderr.contains("xteink-x4: power off"),
        "{}",
        off.stderr
    );
    assert_eq!(off.screen(), "sleep.screen");
    let restart = run(
        "power-menu-restart",
        "xteink-x4",
        &format!("{menu},page-forward,page-forward,confirm,wait:1500"),
        &[],
    );
    assert!(restart.ok, "{}", restart.stderr);
    assert!(
        restart.stderr.contains("xteink-x4: restarting"),
        "{}",
        restart.stderr
    );
    // A device that cannot switch off does not offer it.
    let menu_only = run(
        "power-menu-none",
        "boox-go-7",
        &format!("{menu},describe"),
        &[],
    );
    assert!(
        !menu_only.stdout.contains("Switch off"),
        "{}",
        menu_only.stdout
    );
}

/// The power menu used once does not stop the power settings from opening
/// (the plugin holds one `core.ui`, and uses it for both).
#[test]
fn the_power_settings_open_after_the_power_menu_was_used() {
    let run = run(
        "power-menu-settings",
        "xteink-x4",
        "long:power,wait:500,back,wait:500,run:power.open,wait:500",
        &[],
    );
    assert!(run.ok, "{}", run.stderr);
    assert_eq!(run.screen(), "settings.list", "{}", run.stdout);
}

/// `type:` types into the keyboard shown as if on its keys, umlauts and
/// all; `type-enter:` confirms what was typed, and the keyboard closes.
#[test]
fn text_is_typed_into_the_keyboard_shown() {
    let typed = run(
        "type",
        "xteink-x4",
        "open:keyboard.screen:title=Name,type:Grüße Zoë,describe,type-enter:!",
        &[],
    );
    assert!(typed.ok, "{}", typed.stderr);
    assert!(typed.stdout.contains("Grüße Zoë"), "{}", typed.stdout);
    assert_ne!(typed.screen(), "keyboard.screen", "{}", typed.stdout);
}

/// The keyboard's OK key stands out by its line alone and turns black only
/// while it has the focus, as every key does (#512): it was black always, so
/// its focus could not be seen.
#[test]
fn the_keyboard_ok_key_is_black_only_while_focused() {
    let library = library("ok-focus");
    let before = library.join("before.png");
    let after = library.join("after.png");
    // From the field's Phone button down to the last row, then along it to OK.
    let to_ok = "page-forward,page-forward,page-forward,page-forward,right,right";
    let script = format!(
        "open:keyboard.screen:title=Name,shot:{},{to_ok},describe,shot:{}",
        before.display(),
        after.display()
    );
    let run = run_in(
        &library,
        "xteink-x4",
        &script,
        &["--set", "reader.open-last=false"],
    );
    assert!(run.ok, "{}", run.stderr);
    let line = run
        .stdout
        .lines()
        .find(|line| line.contains("\"OK\" (focused) at "))
        .unwrap_or_else(|| panic!("OK not focused:\n{}", run.stdout));
    let numbers: Vec<u32> = line
        .rsplit(" at ")
        .next()
        .unwrap()
        .split([',', ' ', 'x'])
        .map(|n| n.parse().unwrap())
        .collect();
    // Inside the key, above its label: paper unless the key is filled.
    let (x, y) = (numbers[0] + numbers[2] / 2, numbers[1] + 6);
    let (unfocused, focused) = (luma_at(&before, x, y), luma_at(&after, x, y));
    let _ = fs::remove_dir_all(&library);
    assert!(unfocused > 128, "OK filled without the focus");
    assert!(focused < 128, "OK not filled with the focus");
}

/// The brightness of the pixel at `x`, `y` of the PNG.
fn luma_at(path: &Path, x: u32, y: u32) -> u8 {
    let decoder = png::Decoder::new(std::io::BufReader::new(File::open(path).unwrap()));
    let mut reader = decoder.read_info().unwrap();
    let mut bytes = vec![0; reader.output_buffer_size().unwrap()];
    let frame = reader.next_frame(&mut bytes).unwrap();
    let step = frame.color_type.samples();
    bytes[(y * frame.width + x) as usize * step]
}

/// `run:` reaches an action a native plugin declares, and what the plugin
/// answers (`open` its screen) is done in the call that ran it: the transfer
/// plugin's `transfer.open` opens its screen as `core.menu` opens the menu.
#[test]
fn an_action_a_native_plugin_declares_opens_its_screen() {
    let opened = run(
        "native-action",
        "xteink-x4",
        "run:transfer.open,describe",
        &[],
    );
    assert!(opened.ok, "{}", opened.stderr);
    assert_eq!(opened.screen(), "transfer.screen", "{}", opened.stdout);
}

/// A swipe in a panel of controls turns its pages, up and left on, down and
/// right back, as its pager does (#521); it moved the focus instead.
#[test]
fn swiping_turns_the_pages_of_a_panel() {
    let swiped = run(
        "panel-swipe",
        "xteink-x4-pro",
        "open:menu.panel:menu=core.reader-panel,describe,\
         swipe:100:600:100:300,describe,swipe:100:300:100:600,describe,\
         swipe:360:600:120:600,describe,swipe:120:600:360:600,describe",
        &[],
    );
    assert!(swiped.ok, "{}", swiped.stderr);
    let pages: Vec<&str> = swiped
        .stdout
        .lines()
        .filter_map(|line| line.strip_prefix("Text \"")?.split('"').next())
        .filter(|text| text.ends_with(" / 2"))
        .collect();
    assert_eq!(
        pages,
        ["1 / 2", "2 / 2", "1 / 2", "2 / 2", "1 / 2"],
        "{}",
        swiped.stdout
    );
}

/// The screen turned, by the configuration at start or chosen in the
/// settings while running: the panel trades width and height.
#[test]
fn turning_the_screen_trades_the_panels_width_and_height() {
    let library = library("turned");
    let shot = library.join("shot.png");
    let shot_arg = shot.to_str().unwrap();
    let upright = run_in(
        &library,
        "boox-go-7",
        "",
        &["--set", "reader.open-last=false", "--screenshot", shot_arg],
    );
    assert!(upright.ok, "{}", upright.stderr);
    assert_eq!(size(&shot), (1264, 1680));
    let configured = run_in(
        &library,
        "boox-go-7",
        "",
        &[
            "--set",
            "reader.open-last=false",
            "--set",
            "core.rotation=core.rotation.landscape",
            "--screenshot",
            shot_arg,
        ],
    );
    assert!(configured.ok, "{}", configured.stderr);
    assert_eq!(size(&shot), (1680, 1264));
    let chosen = run_in(
        &library,
        "boox-go-7",
        "open:settings.choose:id=core.rotation,wait:300,tap-on:On its side,wait:300",
        &["--set", "reader.open-last=false", "--screenshot", shot_arg],
    );
    assert!(chosen.ok, "{}", chosen.stderr);
    assert_eq!(size(&shot), (1680, 1264));
    // Kept: written to the configuration on the card.
    let ini = fs::read_to_string(library.join("paperpaw.ini")).unwrap();
    assert!(ini.contains("rotation = core.rotation.landscape"), "{ini}");
    let _ = fs::remove_dir_all(&library);
}

/// A plugin switched on in the plugin manager applies after the restart
/// it offers: the emulated device builds its kernel anew, the plugin on.
/// (Browser is on the first page of the list; About is native and no longer
/// among the plugins of the app, so the list is shorter.)
#[test]
#[ignore = "BLOCKED (#228): the interface-7 plugin manager waits for the host (H1/H3/H4) and has no restart row until the DEV command senders (#342)"]
fn a_plugin_switched_on_applies_after_the_restart() {
    let run = run(
        "restart",
        "boox-go-7",
        "open:plugin-manager.list,wait:300,\
         tap-on:Browser,wait:300,tap-on:Restart now,wait:500,open:plugin-manager.list,wait:300,describe",
        &[],
    );
    assert!(run.ok, "{}", run.stderr);
    assert!(run.stdout.contains("Row \"Browser, On,"), "{}", run.stdout);
    // Asked for no restart again.
    assert!(!run.stdout.contains("Restart now"), "{}", run.stdout);
}

/// Reading aloud where the device speaks: each passage logged, the next
/// spoken when the one before has ended.
#[test]
fn reading_aloud_speaks_passage_after_passage() {
    let library = library("speech");
    let state = library.join(".paperpaw/plugins/reader");
    fs::create_dir_all(&state).unwrap();
    fs::write(
        state.join("state.ini"),
        "[reader]\nlast = books/alice-in-wonderland.txt\n",
    )
    .unwrap();
    let aloud = run_in(
        &library,
        "boox-go-7",
        "run:reader.read-aloud,wait:15000",
        &[],
    );
    let _ = fs::remove_dir_all(&library);
    assert!(aloud.ok, "{}", aloud.stderr);
    assert_eq!(aloud.screen(), "reader.screen");
    let spoken = aloud
        .stderr
        .lines()
        .filter(|l| l.starts_with("speech (en, 100 %"))
        .count();
    assert!(spoken >= 2, "{}", aloud.stderr);
    // The X4 does not speak: nothing is said there.
    let silent = run(
        "silent",
        "xteink-x4",
        "run:reader.read-aloud,wait:3000",
        &[],
    );
    assert!(!silent.stderr.contains("speech ("), "{}", silent.stderr);
}

/// *Read aloud* at the start for a book opened for the first time and still
/// prepared (a UTF-16 text the format converts first) is read once the book
/// opens, in the UI language: a text names none (Beta 3).
#[test]
fn reading_aloud_waits_for_a_book_still_prepared() {
    let library = library("speech-prepared");
    let mut text = String::new();
    for n in 0..200 {
        text.push_str(&format!("Sentence {n} has a few words in it. "));
    }
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    fs::write(library.join("books/sentences.txt"), bytes).unwrap();
    let state = library.join(".paperpaw/plugins/reader");
    fs::create_dir_all(&state).unwrap();
    fs::write(
        state.join("state.ini"),
        "[reader]\nlast = books/sentences.txt\n",
    )
    .unwrap();
    let aloud = run_in(
        &library,
        "boox-go-7",
        "run:reader.read-aloud,wait:15000",
        &["--set", "core.language=de"],
    );
    let _ = fs::remove_dir_all(&library);
    assert!(aloud.ok, "{}", aloud.stderr);
    assert_eq!(aloud.screen(), "reader.screen");
    let spoken = aloud
        .stderr
        .lines()
        .filter(|l| l.starts_with("speech (de, 100 %") && l.contains("Sentence"))
        .count();
    assert!(spoken >= 2, "{}", aloud.stderr);
}

/// A page with a picture shows its text first: the frame of the turn keeps
/// the picture's place empty (it reads none of the picture), and the frame the
/// host draws the picture's box in after reads it (#252). Alice's one picture
/// is its cover: turned away from and back to.
#[test]
#[cfg_attr(
    not(all(feature = "native-linked", target_os = "linux", target_arch = "x86_64")),
    ignore = "needs the native reader (the desktop's `native-linked`, #243)"
)]
fn a_picture_follows_the_text_of_its_page_in_a_frame_of_its_own() {
    let library = library("picture-pass");
    let state = library.join(".paperpaw/plugins/reader");
    fs::create_dir_all(&state).unwrap();
    fs::write(
        state.join("state.ini"),
        "[reader]\nlast = books/alice-in-wonderland.epub\n",
    )
    .unwrap();
    let turned = run_in(
        &library,
        "xteink-x4",
        "wait:8000,page-forward,wait:1000,step:forward,page-back,wait:1000,step:back",
        &["--trace"],
    );
    let _ = fs::remove_dir_all(&library);
    assert!(turned.ok, "{}", turned.stderr);
    // The reading screen's frames of the turn back onto the cover, with the
    // kilobytes each read from the card.
    let back: Vec<u64> = turned
        .stdout
        .lines()
        .skip_while(|l| !l.starts_with("step forward"))
        .take_while(|l| !l.starts_with("step back"))
        .filter(|l| l.starts_with("frame reader.screen"))
        .map(|l| {
            let (_, after) = l.split_once(" reads of ").unwrap();
            after.split(' ').next().unwrap().parse().unwrap()
        })
        .collect();
    assert!(back.len() >= 2, "{}", turned.stdout);
    assert_eq!(
        back[0], 0,
        "the first frame reads no picture: {}",
        turned.stdout
    );
    assert!(
        back[1..].iter().any(|&kb| kb > 100),
        "a frame after draws the picture: {}",
        turned.stdout
    );
}

/// The pictures a book's pages show are decoded no larger than the screen is
/// long, as Beta 3 decoded them: Alice's cover of 800 x 1,104 pixels is kept
/// as 580 x 800 on the X4 (464 KB on the card where the picture's own size
/// took 883 KB, written in pieces while the book opens, #250) and at its own
/// size on a screen 1,448 pixels long.
#[test]
#[cfg_attr(
    not(all(feature = "native-linked", target_os = "linux", target_arch = "x86_64")),
    ignore = "needs the native reader (the desktop's `native-linked`, #243)"
)]
fn a_page_picture_is_decoded_no_larger_than_the_screen_is_long() {
    for (profile, long, wanted) in [
        ("xteink-x4", 800, (580, 800)),
        ("kobo-clara-bw", 1448, (800, 1104)),
    ] {
        let library = library(&format!("picture-side-{profile}"));
        let state = library.join(".paperpaw/plugins/reader");
        fs::create_dir_all(&state).unwrap();
        fs::write(
            state.join("state.ini"),
            "[reader]\nlast = books/alice-in-wonderland.epub\n",
        )
        .unwrap();
        let opened = run_in(&library, profile, "wait:8000", &[]);
        // The decoded pictures in the book's cache: `PPGI`, width, height.
        let decoded: Vec<(u32, u32, u64)> = files_under(&library.join(".paperpaw/cache"))
            .iter()
            .filter(|path| path.extension().is_some_and(|e| e == "gray"))
            .map(|path| {
                let bytes = fs::read(path).unwrap();
                let side = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
                (side(4), side(8), bytes.len() as u64)
            })
            .collect();
        let _ = fs::remove_dir_all(&library);
        assert!(opened.ok, "{profile}: {}", opened.stderr);
        assert_eq!(opened.screen(), "reader.screen", "{profile}");
        assert_eq!(decoded.len(), 1, "{profile}: the cover alone: {decoded:?}");
        let (width, height, bytes) = decoded[0];
        assert_eq!((width, height), wanted, "{profile}");
        assert!(bytes <= long * long + 12, "{profile}: {bytes} bytes");
    }
}

/// The frame that draws a page's picture reads the picture's file once, not
/// once more for every band above the one drawn: Alice's cover on the X4 is
/// 464 KB on the card and its frame of four bands read 1,290 KB (#250).
#[test]
#[cfg_attr(
    not(all(feature = "native-linked", target_os = "linux", target_arch = "x86_64")),
    ignore = "needs the native reader (the desktop's `native-linked`, #243)"
)]
fn a_pictures_frame_reads_its_file_once() {
    let library = library("picture-once");
    let state = library.join(".paperpaw/plugins/reader");
    fs::create_dir_all(&state).unwrap();
    fs::write(
        state.join("state.ini"),
        "[reader]\nlast = books/alice-in-wonderland.epub\n",
    )
    .unwrap();
    let opened = run_in(&library, "xteink-x4", "wait:8000", &["--trace"]);
    let _ = fs::remove_dir_all(&library);
    assert!(opened.ok, "{}", opened.stderr);
    // The kilobytes each of the reading screen's frames read from the card.
    let most = opened
        .stdout
        .lines()
        .filter(|l| l.starts_with("frame reader.screen"))
        .map(|l| {
            let (_, after) = l.split_once(" reads of ").unwrap();
            after.split(' ').next().unwrap().parse::<u64>().unwrap()
        })
        .max()
        .unwrap_or(0);
    assert!(most > 400, "a frame draws the cover: {}", opened.stdout);
    assert!(
        most <= 520,
        "{most} KB read by one frame: {}",
        opened.stdout
    );
}

/// The card files' library with two decks' files in a folder.
fn card_files_library(name: &str) -> PathBuf {
    let library = library(name);
    let folder = library.join("Flashcards");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("German.tsv"),
        "front\tback\texample\nKatze\tcat\tDie Katze schläft.\nHund\tdog\n\tno front\nHaus\thouse\n",
    )
    .unwrap();
    fs::write(folder.join("Spanish.csv"), "casa;house\ngato;cat\n").unwrap();
    library
}

/// The flash cards' update from the files on the card draws its screen (it
/// was blank: the screen was never noted as the one on top) and steps.
#[test]
#[ignore = "needs native activation (the native flash cards, #243)"]
fn the_card_files_screen_is_drawn_while_it_updates() {
    let library = card_files_library("card-files-draw");
    let shown = run_in(
        &library,
        "xteink-x4",
        "run:vocabulary.flash-cards,wait:900,describe",
        &["--set", "reader.open-last=false"],
    );
    let _ = fs::remove_dir_all(&library);
    assert!(shown.ok, "{}", shown.stderr);
    assert_eq!(shown.screen(), "vocabulary.sd-card", "{}", shown.stdout);
    assert!(
        shown.stdout.contains("Heading \"Cards on the SD card\"")
            && shown.stdout.contains("Reading "),
        "{}",
        shown.stdout
    );
}

/// The files on the card update the decks, and the screen that says what the
/// update did tells a line that is no card, and each deck what it got.
#[test]
#[ignore = "needs native activation (the native flash cards, #243) and the card's files on the storage slots (root 1, #1401)"]
fn the_card_files_screen_says_what_the_update_did() {
    let library = card_files_library("card-files");
    let shown = run_in(
        &library,
        "xteink-x4",
        "run:vocabulary.flash-cards,wait:9000,describe",
        &["--set", "reader.open-last=false"],
    );
    let _ = fs::remove_dir_all(&library);
    assert!(shown.ok, "{}", shown.stderr);
    assert_eq!(shown.screen(), "vocabulary.sd-card", "{}", shown.stdout);
    assert!(shown.stdout.contains("3 added"), "{}", shown.stdout);
    assert!(shown.stdout.contains("2 added"), "{}", shown.stdout);
    assert!(shown.stdout.contains("1 line left out"), "{}", shown.stdout);
}

/// The flash cards' screen offers *Edit with your phone*, as Beta 3 did, and
/// the screen of a device with no network says so instead of failing.
#[test]
#[ignore = "needs native activation (the native flash cards, #243)"]
fn the_phone_row_is_offered_and_its_screen_says_there_is_no_network() {
    let library = library("phone-row");
    let rows = run_in(
        &library,
        "xteink-x4",
        "run:vocabulary.flash-cards,wait:300,describe",
        &["--set", "reader.open-last=false"],
    );
    assert!(rows.ok, "{}", rows.stderr);
    assert!(
        rows.stdout.contains("Edit with your phone"),
        "{}",
        rows.stdout
    );
    let shown = run_in(
        &library,
        "xteink-x4",
        "open:vocabulary.phone,wait:300,describe",
        &["--set", "reader.open-last=false"],
    );
    let _ = fs::remove_dir_all(&library);
    assert!(shown.ok, "{}", shown.stderr);
    assert_eq!(shown.screen(), "vocabulary.phone", "{}", shown.stdout);
    assert!(
        shown.stdout.contains("Not connected to a networ"),
        "{}",
        shown.stdout
    );
}

/// The Wi-Fi transfer screen of a device with no network says so, as Beta 3
/// did, and does not say the transfer "could not start".
#[test]
#[ignore = "needs native activation (the native transfer, #243)"]
fn the_transfer_screen_without_a_network_says_there_is_no_wifi() {
    let library = library("transfer-no-wifi");
    let shown = run_in(
        &library,
        "xteink-x4",
        "run:transfer.open,wait:300,describe",
        &["--set", "reader.open-last=false"],
    );
    let _ = fs::remove_dir_all(&library);
    assert!(shown.ok, "{}", shown.stderr);
    assert!(shown.stdout.contains("No Wi-Fi"), "{}", shown.stdout);
    assert!(
        !shown.stdout.contains("could not start"),
        "{}",
        shown.stdout
    );
}

/// A configuration file (`--config`) is read, and `--set` wins over it.
#[test]
fn the_configuration_file_is_read_and_set_wins_over_it() {
    let library = library("config");
    let config = library.join("user.ini");
    fs::write(&config, "[core]\nlanguage = de\nnight-mode = on\n").unwrap();
    let config_arg = config.to_str().unwrap();
    let german = run_in(
        &library,
        "boox-go-7",
        "run:core.menu,describe",
        &["--set", "reader.open-last=false", "--config", config_arg],
    );
    assert!(german.ok, "{}", german.stderr);
    assert!(
        german.stdout.contains("Row \"Einstellungen\""),
        "{}",
        german.stdout
    );
    assert!(
        german.stdout.contains("(on)"),
        "night mode on: {}",
        german.stdout
    );
    let english = run_in(
        &library,
        "boox-go-7",
        "run:core.menu,describe",
        &[
            "--set",
            "reader.open-last=false",
            "--config",
            config_arg,
            "--set",
            "core.language=en",
        ],
    );
    assert!(english.ok, "{}", english.stderr);
    assert!(
        english.stdout.contains("Row \"Settings\""),
        "{}",
        english.stdout
    );
    let _ = fs::remove_dir_all(&library);
}

/// `--wifi online` (the workshop's): the reader starts in a network, stays
/// in it when nothing uses it, and Wi-Fi switches off and on in the
/// settings as on a device. Without it the radio starts off.
#[test]
#[cfg_attr(
    all(feature = "native-linked", target_os = "linux", target_arch = "x86_64"),
    ignore = "native Wi-Fi: switched on again it stays \"On, not connected\" (#243, to fix)"
)]
fn online_from_the_start_with_wifi_online() {
    let connected = "Wi-Fi, Connected to Workshop Wi-Fi";
    let online = run(
        "wifi-online",
        "xteink-x4",
        "run:wifi.open,describe,run:core.home,wait:120000,run:wifi.open,describe,\
         confirm,wait:3000,describe,confirm,wait:6000,describe",
        &["--wifi", "online"],
    );
    assert!(online.ok, "{}", online.stderr);
    let states: Vec<&str> = online
        .stdout
        .lines()
        .filter(|line| line.starts_with("Row \"Wi-Fi, "))
        .collect();
    assert_eq!(states.len(), 4, "{}", online.stdout);
    assert!(states[0].contains(connected), "at once: {}", states[0]);
    assert!(
        states[1].contains(connected),
        "two minutes on: {}",
        states[1]
    );
    assert!(
        states[2].contains("Wi-Fi, Off"),
        "switched off: {}",
        states[2]
    );
    assert!(states[3].contains(connected), "switched on: {}", states[3]);

    let off = run("wifi-off", "xteink-x4", "run:wifi.open,describe", &[]);
    assert!(off.ok, "{}", off.stderr);
    assert!(off.stdout.contains("Row \"Wi-Fi, Off\""), "{}", off.stdout);
}

/// `--wifi online` before `--stdio`, as the workshop passes it: the
/// devices it starts are online; the help names it so the workshop can
/// tell.
#[test]
fn wifi_online_holds_for_the_devices_stdio_starts() {
    use std::io::Write;
    let help = emulator(&["--help"]);
    assert!(
        help.stdout
            .lines()
            .any(|l| l.trim_start().starts_with("--wifi <state>")),
        "{}",
        help.stdout
    );
    let library = library("wifi-stdio");
    let path = paperpaw_core::sdk::json::string(&library.display().to_string());
    let mut child = Command::new(env!("CARGO_BIN_EXE_paperpaw-emu"))
        .args(["--wifi", "online", "--stdio"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let lines = format!(
        "{{\"op\": \"start\", \"profile\": \"xteink-x4\", \"library\": {path}}}\n\
         {{\"op\": \"open\", \"screen\": \"wifi.page\"}}\n\
         {{\"op\": \"describe\"}}\n\
         {{\"op\": \"quit\"}}\n"
    );
    child
        .stdin
        .take()
        .unwrap()
        .write_all(lines.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let _ = fs::remove_dir_all(&library);
    assert!(
        stdout.contains("Connected to Workshop Wi-Fi"),
        "{}",
        stdout
            .lines()
            .filter(|l| !l.contains("\"frame\""))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// The height of the first row of the settings list and how many rows it
/// shows on the first screen, on the X4 with the interface text set to
/// `size` points (the default, 8, where `None`).
fn settings_rows(size: Option<u32>) -> (u32, usize) {
    let set = size.map(|n| format!("core.ui-size={n}"));
    let args: Vec<&str> = set.iter().flat_map(|s| ["--set", s.as_str()]).collect();
    let run = run(
        "rows",
        "xteink-x4",
        "run:core.settings,wait:300,describe",
        &args,
    );
    assert!(run.ok, "{}", run.stderr);
    // `Row "…" at x,y WxH`
    let heights: Vec<u32> = run
        .stdout
        .lines()
        .filter(|l| l.starts_with("Row "))
        .filter_map(|l| l.rsplit_once(" at ")?.1.rsplit_once('x')?.1.parse().ok())
        .collect();
    (heights[0], heights.len())
}

/// Smaller interface text never makes rows taller: the fonts come in steps
/// and the least line of one is as high as a size above it, which once
/// made the rows of 8 pt (73 px on the X4) taller than those of 9 pt (63),
/// and the list show fewer rows with smaller text (#119).
#[test]
fn rows_do_not_grow_as_the_interface_text_gets_smaller() {
    let rows: Vec<(u32, (u32, usize))> = (7..=24).map(|n| (n, settings_rows(Some(n)))).collect();
    for pair in rows.windows(2) {
        let ((small, (low, _)), (large, (high, _))) = (pair[0], pair[1]);
        assert!(
            low <= high,
            "rows of {small} pt ({low} px) are taller than of {large} pt ({high} px): {rows:?}"
        );
    }
    // The default is 8 pt, and it shows at least as many rows as 9 pt.
    let default = settings_rows(None);
    assert_eq!(default, rows[1].1, "the default is 8 pt: {rows:?}");
    assert!(default.1 >= rows[2].1.1, "{rows:?}");
    // From 10 pt up the rows are as they were: 24 pt (whose font steps)
    // keeps its 153 px, not the 118 px of the two least lines.
    assert_eq!(rows[17].1.0, 153, "{rows:?}");
    eprintln!("settings rows (height, count) by size: {rows:?}");
}

/// On a fresh card the first-time hint opens over Home and a button closes it
/// (Beta 3: Select). A button comes to the hint as a key first; swallowed there,
/// it never became the action that closes it, and no button left the hint.
#[test]
fn the_first_time_hint_is_closed_by_a_button() {
    for button in ["confirm", "back", "long:confirm"] {
        let card = library("hint-button");
        let script = format!("wait:2500,{button},wait:2000,describe");
        let run: Run = Command::new(env!("CARGO_BIN_EXE_paperpaw-emu"))
            .args(["--profile", "xteink-x4", "--headless", "--library"])
            .arg(&card)
            .args(["--script", &script])
            .output()
            .unwrap()
            .into();
        let shown = library("hint-open");
        let opened: Run = Command::new(env!("CARGO_BIN_EXE_paperpaw-emu"))
            .args(["--profile", "xteink-x4", "--headless", "--library"])
            .arg(&shown)
            .args(["--script", "wait:2500,describe"])
            .output()
            .unwrap()
            .into();
        let _ = fs::remove_dir_all(&card);
        let _ = fs::remove_dir_all(&shown);
        assert_eq!(
            opened.screen(),
            "help.overlay",
            "no hint over Home: {}",
            opened.stdout
        );
        assert!(run.ok, "{}", run.stderr);
        assert_eq!(
            run.screen(),
            "home.dashboard",
            "{button} left the hint: {}",
            run.stdout
        );
    }
}

/// *Show hints again* closes with a button too: Select, Back or Left (it
/// swallowed the keys, and only power left it).
#[test]
fn the_show_hints_again_message_is_closed_by_a_button() {
    let screen_after = |name: &str, script: &str| {
        let card = library(name);
        let run: Run = Command::new(env!("CARGO_BIN_EXE_paperpaw-emu"))
            .args(["--profile", "xteink-x4", "--headless", "--library"])
            .arg(&card)
            .args(["--set", "help.show=false", "--script", script])
            .output()
            .unwrap()
            .into();
        let _ = fs::remove_dir_all(&card);
        assert!(run.ok, "{}", run.stderr);
        (run.screen().to_string(), run.stdout)
    };
    let (open, shown) = screen_after("again-open", "wait:2500,open:help.again,wait:800");
    assert_eq!(open, "help.again", "the message did not open: {shown}");
    for button in ["confirm", "back", "left"] {
        let script = format!("wait:2500,open:help.again,wait:800,{button},wait:1500");
        let (screen, out) = screen_after("again-button", &script);
        assert_eq!(screen, "home.dashboard", "{button} left the message: {out}");
    }
}

/// A keyboard paired on the X4 Pro types at once (#456): the pretend
/// remote's down key moves the search's focus, its escape key goes back to
/// the Bluetooth page, which shows its keys switched on.
#[test]
fn a_keyboard_paired_on_the_bluetooth_page_types_at_once() {
    let paired = run(
        "bluetooth-pair",
        "xteink-x4-pro",
        "open:bluetooth.page,tap-on:Add a device,wait:6000,tap-on:PaperPaw Remote,wait:3000,\
         tap-on:Pair,wait:4000,ble-key:down,wait:1000,describe,ble-key:escape,wait:1000,describe",
        &[],
    );
    assert!(paired.ok, "{}", paired.stderr);
    assert!(
        paired.stdout.contains("Row \"Pulse HR, Sensor\" (focused)"),
        "{}",
        paired.stdout
    );
    assert_eq!(paired.screen(), "bluetooth.page", "{}", paired.stdout);
    assert!(
        paired
            .stdout
            .contains("Row \"PaperPaw Remote, On, Keyboard · connected\""),
        "{}",
        paired.stdout
    );
}

#[test]
fn wifi_shows_search_until_the_first_result_and_on_refresh() {
    let run = run(
        "wifi-search",
        "xteink-x4",
        "run:wifi.open,wait:700,confirm,wait:400,describe,wait:2500,describe,\
         open:wifi.networks,wait:500,left,wait:200,confirm,wait:400,describe,wait:2500,describe",
        &["--network", "fixtures", "--set", "wifi.on-demand=off"],
    );
    assert!(run.ok, "{}", run.stderr);
    let output = &run.stdout;
    assert!(!output.contains("No networks found"), "{output}");
    assert!(
        output.contains("Networks, Looking for networks"),
        "{output}"
    );
    assert!(output.contains("Networks, 3 in reach"), "{output}");
    assert!(
        output.contains("Look for networks again, Looking for networks"),
        "{output}"
    );
    assert!(output.contains("Look for networks again\""), "{output}");
}
