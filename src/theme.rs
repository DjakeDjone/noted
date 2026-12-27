//! Colors, the UI's zoom, and the settings file that keeps them (and also says whether to caption images).

use gpui::{Pixels, Rgba, WindowBackgroundAppearance, rgba};
use std::{
    fs, io,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed},
};

/// How opaque the window's own background is when the desktop shows through.
const GLASS: f32 = 0.8;

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static TRANSLUCENT: AtomicBool = AtomicBool::new(false);
static CAPTIONS: AtomicBool = AtomicBool::new(false);
static AUTOCOMPLETE: AtomicBool = AtomicBool::new(false);
/// How sure the model must be to show a suggestion, in percent (`complete::confident`).
static THRESHOLD: AtomicU32 = AtomicU32::new(20);
/// Whether autocomplete keeps what you take and drop, and tunes itself to it (`complete::outcome`).
static LEARN: AtomicBool = AtomicBool::new(true);
/// The UI's zoom in percent.
static ZOOM: AtomicU32 = AtomicU32::new(100);

/// `glass` colors are the window's background, which the desktop can show through.
macro_rules! colors {
    (glass: $($glass:ident)*; solid: $($solid:ident)*;) => {
        pub struct Colors { $(pub $glass: u32,)* $(pub $solid: u32,)* }
        $(pub fn $glass() -> Rgba {
            let mut color = rgba(current().colors.$glass);
            if translucent() {
                color.a *= GLASS;
            }
            color
        })*
        $(pub fn $solid() -> Rgba { rgba(current().colors.$solid) })*
    };
}

colors! {
    glass: background sidebar hover active;
    solid: border surface raised selected key outline shade text heading soft muted accent accent_line
        selection code error;
}

pub struct Theme {
    pub name: &'static str,
    pub colors: Colors,
}

pub const THEMES: [Theme; 4] = [
    Theme {
        name: "Dusk",
        colors: Colors {
            background: 0x1b1b22ff,
            sidebar: 0x15151bff,
            hover: 0x21212bff,
            active: 0x302b42ff,
            border: 0x2c2c37ff,
            surface: 0x22222cff,
            raised: 0x2c2c37ff,
            selected: 0x37324aff,
            key: 0xffffff14,
            outline: 0x393946ff,
            shade: 0x0c0c0e80,
            text: 0xdcdae5ff,
            heading: 0xf3f1f8ff,
            soft: 0xb2b0c1ff,
            muted: 0x908da1ff,
            accent: 0xbba6ffff,
            accent_line: 0xbba6ff55,
            selection: 0x8f78ff48,
            code: 0xf0b99aff,
            error: 0xff8d8dff,
        },
    },
    Theme {
        name: "Midnight",
        colors: Colors {
            background: 0x0f1420ff,
            sidebar: 0x0b0f19ff,
            hover: 0x141b2aff,
            active: 0x1c2540ff,
            border: 0x1e2638ff,
            surface: 0x151c2bff,
            raised: 0x1e2638ff,
            selected: 0x243257ff,
            key: 0xffffff14,
            outline: 0x263049ff,
            shade: 0x05070c99,
            text: 0xd3dae8ff,
            heading: 0xeef2faff,
            soft: 0xa0abc2ff,
            muted: 0x8896b1ff,
            accent: 0x7fb4ffff,
            accent_line: 0x7fb4ff55,
            selection: 0x4f8fff40,
            code: 0x9ad7c0ff,
            error: 0xff8d8dff,
        },
    },
    Theme {
        name: "Paper",
        colors: Colors {
            background: 0xf7f6f3ff,
            sidebar: 0xefeee9ff,
            hover: 0xe7e5dfff,
            active: 0xe4e1ecff,
            border: 0xe0ded7ff,
            surface: 0xffffffff,
            raised: 0xf0eef5ff,
            selected: 0xe2dcffff,
            key: 0x0000000f,
            outline: 0xdcd9d2ff,
            shade: 0x2a282633,
            text: 0x2e2c33ff,
            heading: 0x141218ff,
            soft: 0x55525cff,
            muted: 0x706d79ff,
            accent: 0x6b4fd8ff,
            accent_line: 0x6b4fd855,
            selection: 0x7c62ff33,
            code: 0xb4552aff,
            error: 0xc8323aff,
        },
    },
    Theme {
        name: "Sepia",
        colors: Colors {
            background: 0xf4ecd8ff,
            sidebar: 0xebe1c9ff,
            hover: 0xe6dbc0ff,
            active: 0xe0d2b0ff,
            border: 0xdccfb0ff,
            surface: 0xfbf6e9ff,
            raised: 0xefe6d0ff,
            selected: 0xe3d3a8ff,
            key: 0x0000000f,
            outline: 0xd6c8a6ff,
            shade: 0x3a2f1a33,
            text: 0x433a2cff,
            heading: 0x2a2318ff,
            soft: 0x6b5f4bff,
            muted: 0x796d57ff,
            accent: 0xa2582aff,
            accent_line: 0xa2582a55,
            selection: 0xc0803a38,
            code: 0x8a4f9eff,
            error: 0xb83a2eff,
        },
    },
];

pub fn current() -> &'static Theme {
    &THEMES[CURRENT.load(Relaxed)]
}

pub fn current_index() -> usize {
    CURRENT.load(Relaxed)
}

pub fn translucent() -> bool {
    TRANSLUCENT.load(Relaxed)
}

/// Whether added images get alt text from `caption`.
pub fn captions() -> bool {
    CAPTIONS.load(Relaxed)
}

/// Whether the editor suggests how a line goes on, with `complete`.
pub fn autocomplete() -> bool {
    AUTOCOMPLETE.load(Relaxed)
}

pub fn set_autocomplete(on: bool) {
    AUTOCOMPLETE.store(on, Relaxed);
}

pub fn threshold() -> f32 {
    THRESHOLD.load(Relaxed) as f32 / 100.
}

pub fn set_threshold(percent: u32) {
    THRESHOLD.store(percent.min(99), Relaxed);
}

pub fn learn() -> bool {
    LEARN.load(Relaxed)
}

pub fn set_learn(on: bool) {
    LEARN.store(on, Relaxed);
}

pub fn zoom() -> f32 {
    ZOOM.load(Relaxed) as f32 / 100.
}

/// Zooms in or out a step, between 50% and 200%.
pub fn step_zoom(steps: i32) {
    set_zoom(ZOOM.load(Relaxed) as i32 + steps * 10);
}

fn set_zoom(percent: i32) {
    ZOOM.store(percent.clamp(50, 200) as u32, Relaxed);
}

/// Every size in the UI goes through here, so it follows the zoom. Shadows `gpui::px`.
pub fn px(value: f32) -> Pixels {
    gpui::px(value * zoom())
}

pub fn set(theme: usize, translucent: bool, captions: bool) {
    CURRENT.store(theme.min(THEMES.len() - 1), Relaxed);
    TRANSLUCENT.store(translucent, Relaxed);
    CAPTIONS.store(captions, Relaxed);
}

/// The compositor blurs what shows through where it can (KDE asks for it, Hyprland does it anyway).
pub fn appearance() -> WindowBackgroundAppearance {
    if translucent() { WindowBackgroundAppearance::Blurred } else { WindowBackgroundAppearance::Opaque }
}

fn path() -> PathBuf {
    crate::notes::drafts_folder().with_file_name("settings")
}

/// Missing or unreadable settings leave the defaults. Tests leave the real file alone.
pub fn load() {
    if cfg!(test) {
        return;
    }
    let (theme, translucent, captions, autocomplete, zoom, threshold, learn) = parse(&fs::read_to_string(path()).unwrap_or_default());
    set(theme, translucent, captions);
    set_autocomplete(autocomplete);
    set_threshold(threshold);
    set_learn(learn);
    set_zoom(zoom);
}

pub fn save() -> io::Result<()> {
    let settings = (current_index(), translucent(), captions(), autocomplete(), ZOOM.load(Relaxed) as i32, THRESHOLD.load(Relaxed), learn());
    crate::notes::replace(&path(), format(settings).as_bytes())
}

fn format((theme, translucent, captions, autocomplete, zoom, threshold, learn): Settings) -> String {
    let name = THEMES[theme].name;
    format!(
        "theme = {name}\ntranslucent = {translucent}\ncaptions = {captions}\nautocomplete = {autocomplete}\nzoom = {zoom}\nthreshold = {threshold}\nlearn = {learn}\n"
    )
}

/// Theme, see-through, captions, autocomplete, zoom, threshold and learning.
type Settings = (usize, bool, bool, bool, i32, u32, bool);

fn parse(text: &str) -> Settings {
    let (mut theme, mut translucent, mut captions, mut autocomplete, mut zoom, mut threshold, mut learn) =
        (0, false, false, false, 100, 20, true);
    for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
        match (key.trim(), value.trim()) {
            ("theme", name) => theme = THEMES.iter().position(|theme| theme.name == name).unwrap_or(0),
            ("translucent", value) => translucent = value == "true",
            ("captions", value) => captions = value == "true",
            ("autocomplete", value) => autocomplete = value == "true",
            ("zoom", value) => zoom = value.parse().unwrap_or(100),
            ("threshold", value) => threshold = value.parse().unwrap_or(20),
            ("learn", value) => learn = value != "false",
            _ => {}
        }
    }
    (theme, translucent, captions, autocomplete, zoom, threshold, learn)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip() {
        assert_eq!(parse(&format((2, true, false, true, 120, 40, false))), (2, true, false, true, 120, 40, false));
        assert_eq!(parse(&format((3, false, true, false, 100, 20, true))), (3, false, true, false, 100, 20, true));
        assert_eq!(parse("theme = Gone\nnonsense\nzoom = big\n"), (0, false, false, false, 100, 20, true));
    }
}
