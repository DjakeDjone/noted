use gpui::{Rgba, rgb, rgba};

macro_rules! colors {
    ($($name:ident = $value:expr;)*) => { $(pub fn $name() -> Rgba { $value })* };
}

colors! {
    background = rgb(0x1b1b1f);
    sidebar = rgb(0x151518);
    border = rgb(0x2a2a31);
    hover = rgb(0x1f1f24);
    active = rgb(0x2a2832);
    surface = rgb(0x232329);
    raised = rgb(0x2a2a31);
    selected = rgb(0x37324a);
    key = rgba(0xffffff14);
    outline = rgb(0x36363f);
    shade = rgba(0x0c0c0e80);
    text = rgb(0xd9d8df);
    heading = rgb(0xf3f1f8);
    soft = rgb(0xa9a7b4);
    muted = rgb(0x777583);
    accent = rgb(0xb3a1ff);
    accent_line = rgba(0xb3a1ff55);
    selection = rgba(0x8f78ff48);
    code = rgb(0xf0b99a);
    error = rgb(0xff8d8d);
}
