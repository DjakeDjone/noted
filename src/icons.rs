//! Single-color artwork. GPUI caches the shapes and tints them with the current text color.
use crate::theme::px;
use gpui::{AssetSource, Result, SharedString, Svg, prelude::*, svg};
use std::borrow::Cow;

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let artwork = match path {
            "notebook" => r#"<path fill="black" stroke="none" fill-rule="evenodd" d="M6 2h13a2 2 0 0 1 2 2v14H6a1.5 1.5 0 0 0 0 3h14v1.5H6A3.5 3.5 0 0 1 2.5 19V5.5A3.5 3.5 0 0 1 6 2ZM7 2v14.5h1.5V2Zm5 4v1.5h6V6Z"/><path d="M19 18v3"/>"#,
            "plus" => r#"<path d="M5 12h14M12 5v14"/>"#,
            "search" => r#"<circle cx="10.5" cy="10.5" r="7"/><path d="m16 16 5 5"/>"#,
            "sidebar" => r#"<rect x="2.5" y="4" width="19" height="16" rx="3"/><path d="M9 4v16"/>"#,
            "note" => r#"<path d="M14 2.5H6a2 2 0 0 0-2 2v15a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-11zM14 3v5.5h5.5M8 13h8m-8 4h5"/>"#,
            "draft" => r#"<path d="M4 15 16 3a2.1 2.1 0 0 1 3 0l2 2a2.1 2.1 0 0 1 0 3L9 20l-7 2zM14 5l5 5M4 15l5 5"/>"#,
            "heading" => r#"<path d="M4 5v14M14 5v14M4 12h10M18 14l2-2v7"/>"#,
            "tasks" => r#"<rect x="3" y="3" width="18" height="18" rx="4"/><path d="m7.5 12 3 3 6-6"/>"#,
            "image" => r#"<rect x="2.5" y="3.5" width="19" height="17" rx="3"/><circle cx="8" cy="9" r="1.5"/><path d="m6 20 9-9 6 6"/>"#,
            "settings" => r#"<path d="M3 7h3m5 0h10M3 17h10m5 0h3"/><circle cx="8.5" cy="7" r="2.5"/><circle cx="15.5" cy="17" r="2.5"/>"#,
            _ => return Ok(None),
        };
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">{artwork}</svg>"#
        );
        Ok(Some(Cow::Owned(svg.into_bytes())))
    }

    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

pub fn icon(name: &'static str, size: f32) -> Svg {
    svg().path(name).flex_none().size(px(size))
}
