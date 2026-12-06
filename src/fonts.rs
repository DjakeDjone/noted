//! Bundled fonts, and system fonts only when a note needs them.
//!
//! On Linux gpui parses every installed font before opening a window, which takes about a
//! second from a cold disk. We hide the system fonts during startup and later ask
//! fontconfig for a single font when text contains a character the bundled ones lack.

use gpui::{App, Application, font, px};
use std::{borrow::Cow, collections::HashSet, sync::Mutex};

pub const TEXT: &str = "Inter";
pub const DISPLAY: &str = "Inter Display";
pub const MONO: &str = "JetBrains Mono";

/// Character groups already looked up. `None` while gpui has the system fonts itself.
static LOOKED_UP: Mutex<Option<HashSet<u32>>> = Mutex::new(None);

#[cfg(target_os = "linux")]
pub fn application() -> Application {
    use std::{env, fs, io::Write, path::Path};

    let path = env::temp_dir().join(format!("noted-fonts-{}.conf", std::process::id()));
    let usable = env::var_os("FONTCONFIG_FILE").is_none()
        && env::var_os("PATH").is_some_and(|path| {
            env::split_paths(&path).any(|dir| Path::new(&dir).join("fc-match").is_file())
        })
        && fs::File::create_new(&path).is_ok_and(|mut file| {
            file.write_all(b"<fontconfig><dir>/nonexistent</dir></fontconfig>").is_ok()
        });
    if !usable {
        return Application::new();
    }
    // SAFETY: nothing else has started a thread yet.
    unsafe { env::set_var("FONTCONFIG_FILE", &path) };
    let app = Application::new();
    // SAFETY: gpui's executor threads exist but are idle. Programs we launch must not inherit this.
    unsafe { env::remove_var("FONTCONFIG_FILE") };
    fs::remove_file(&path).ok();
    *LOOKED_UP.lock().unwrap() = Some(HashSet::new());
    app
}

#[cfg(not(target_os = "linux"))]
pub fn application() -> Application {
    Application::new()
}

pub fn install(cx: &App) {
    let fonts = [
        include_bytes!("../assets/fonts/Inter-Regular.ttf").as_slice(),
        include_bytes!("../assets/fonts/Inter-Italic.ttf"),
        include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
        include_bytes!("../assets/fonts/Inter-SemiBoldItalic.ttf"),
        include_bytes!("../assets/fonts/InterDisplay-SemiBold.ttf"),
        include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
        include_bytes!("../assets/fonts/JetBrainsMono-Italic.ttf"),
        include_bytes!("../assets/fonts/JetBrainsMono-SemiBold.ttf"),
    ];
    cx.text_system()
        .add_fonts(fonts.map(Cow::Borrowed).to_vec())
        .expect("bundled fonts are valid");
}

/// Loads a system font for each script in `text` that the bundled fonts can't draw.
pub fn ensure(text: &str, cx: &App) {
    if text.is_ascii() {
        return;
    }
    let mut looked_up = LOOKED_UP.lock().unwrap();
    let Some(looked_up) = looked_up.as_mut() else { return };
    let system = cx.text_system();
    let bundled = [TEXT, MONO].map(|family| system.resolve_font(&font(family)));
    for c in text.chars().filter(|c| !c.is_ascii() && !c.is_whitespace() && !c.is_control()) {
        let (group, pattern) = match c as u32 {
            // Joiners and variation selectors have no glyph of their own.
            0x200b..=0x200f | 0xfe00..=0xfe0f => continue,
            0x2600..=0x27bf | 0x1f000..=0x1faff => (0x1f600, "emoji".to_string()),
            // One font covers all of CJK; don't look it up per block.
            0x2e80..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x3ffff => (0x4e00, "sans:lang=zh-cn".into()),
            0xac00..=0xd7af => (0xac00, "sans:lang=ko".into()),
            code => (code >> 7, format!("sans:charset={code:x}")),
        };
        if looked_up.contains(&group)
            || bundled.iter().any(|id| system.advance(*id, px(16.), c).is_ok())
        {
            continue;
        }
        looked_up.insert(group);
        let found = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", &pattern])
            .output()
            .and_then(|output| std::fs::read(String::from_utf8_lossy(&output.stdout).as_ref()));
        if let Ok(bytes) = found {
            system.add_fonts(vec![Cow::Owned(bytes)]).ok();
        }
    }
}
