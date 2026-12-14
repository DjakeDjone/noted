//! Positions of source lines, including a final boundary after the last line.
//! Offscreen rows have estimated heights until they enter the viewport. Keep a
//! visible line anchored while replacing estimates, especially on upward scroll.
use super::{BOTTOM, Editor, Shaped, TOP, px, theme};
use gpui::{AnyElement, App, AvailableSpace, Bounds, ContentMask, Context, Pixels, Window, point, size};
use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    rc::Rc,
};

#[derive(Default)]
pub(super) struct Viewport {
    pub bounds: Bounds<Pixels>,
    pub offset: Pixels,
    tops: Vec<Pixels>,
    anchor: usize,
    pub shaped: HashMap<usize, Rc<Shaped>>,
    reveal: Option<Range<usize>>,
    suggestion: Option<(usize, String)>,
    theme: usize,
}

impl Viewport {
    pub fn new() -> Self {
        Self { tops: vec![Pixels::ZERO, px(27.)], ..Self::default() }
    }

    pub fn item_count(&self) -> usize {
        self.tops.len().saturating_sub(1)
    }

    pub fn max_offset(&self) -> Pixels {
        (self.tops.last().copied().unwrap_or_default() - self.bounds.size.height).max(Pixels::ZERO)
    }

    pub fn first(&self) -> usize {
        self.tops.partition_point(|top| *top <= self.offset).saturating_sub(1).min(self.item_count().saturating_sub(1))
    }

    pub fn bounds_for_item(&self, ix: usize) -> Option<Bounds<Pixels>> {
        let bottom = *self.tops.get(ix + 1)?;
        let top = self.tops[ix];
        Some(Bounds::new(
            self.bounds.origin + point(Pixels::ZERO, top - self.offset),
            size(self.bounds.size.width, bottom - top),
        ))
    }

    pub fn splice(&mut self, start: usize, end: usize, added: usize) {
        let height = px(27.);
        // The bottom padding belongs to the final line, including after a paste.
        let at_end = end == self.item_count();
        if at_end {
            self.tops[end] -= px(BOTTOM);
        }
        let top = self.tops[start];
        let delta = top + height * added as f32 - self.tops[end];
        self.tops.splice(start + 1..end + 1, (1..=added).map(|i| top + height * i as f32));
        for y in &mut self.tops[start + added + 1..] {
            *y += delta;
        }
        if at_end {
            *self.tops.last_mut().unwrap() += px(BOTTOM);
        }
        if self.anchor >= end {
            self.anchor = self.anchor - (end - start) + added;
            self.offset += delta;
        } else if self.anchor >= start {
            self.anchor = start.min(self.item_count() - 1);
            self.offset = self.tops[self.anchor];
        }
    }

    /// Replace the estimates for this frame and return the change in scroll offset.
    fn record_heights(
        &mut self,
        first: usize,
        top: Pixels,
        rows: &VecDeque<(Option<AnyElement>, Pixels)>,
        window: &mut Window,
    ) -> Pixels {
        let end = first + rows.len();
        let old_end = self.tops[end];
        let mut y = self.tops[first];
        let before = self.offset;
        self.offset = y - top;
        for (i, (_, h)) in rows.iter().enumerate() {
            y += *h;
            self.tops[first + i + 1] = y;
        }
        let delta = y - old_end;
        if delta != Pixels::ZERO {
            window.request_animation_frame();
            for y in &mut self.tops[end + 1..] {
                *y += delta;
            }
        }
        let correction = self.offset - before;
        self.shaped.retain(|ix, _| (first..end).contains(ix));
        self.anchor = self.first();
        // When approaching a pending diagram from below, keep the line beneath
        // it fixed until the background renderer returns its actual height.
        if self.anchor + 1 < end
            && rows.get(self.anchor.saturating_sub(first)).is_some_and(|(row, h)| row.is_none() && *h > Pixels::ZERO)
        {
            self.anchor += 1;
        }
        correction
    }
}

impl Editor {
    pub(super) fn estimate_heights(&mut self) {
        let mut y = Pixels::ZERO;
        let mut tops = Vec::with_capacity(self.doc.lines.len() + 1);
        let width = (f32::from(self.width.0) / theme::zoom()).max(120.);
        for (ix, line) in self.doc.lines.iter().enumerate() {
            tops.push(y);
            if let Some((first, last)) = self.diagram_block(ix)
                && self.collapsed(first, last)
            {
                if ix == last {
                    y += px(240.);
                }
                continue;
            }
            let (font, height, above, below) = self.metrics(ix, line.content == line.end);
            let rows = ((line.end - line.content) as f32 * font * 0.5 / width).ceil().max(1.);
            y += px(height * rows + if ix == 0 && self.field.is_none() { TOP } else { above } + below);
        }
        tops.push(y + if self.field.is_none() { px(BOTTOM) } else { Pixels::ZERO });
        self.list.tops = tops;
    }

    fn prepare_viewport(&mut self, bounds: Bounds<Pixels>, window: &mut Window) {
        let width = (self.column(window), theme::zoom());
        if self.width != width
            || self.list.theme != theme::current_index()
            || self.list.reveal != self.reveal
            || self.list.suggestion != self.suggestion
        {
            self.list.shaped.clear();
            self.list.theme = theme::current_index();
            self.list.reveal.clone_from(&self.reveal);
            self.list.suggestion.clone_from(&self.suggestion);
        }
        if self.width != width {
            let first = self.list.first();
            let within = self.list.offset - self.list.tops[first];
            self.width = width;
            self.estimate_heights();
            self.list.offset = self.list.tops[first] + within;
            self.list.anchor = first;
        }
        if self.list.bounds.size != bounds.size {
            window.request_animation_frame();
        }
        self.list.bounds = bounds;
        self.list.offset = self.list.offset.clamp(Pixels::ZERO, self.list.max_offset());
    }

    pub(super) fn layout_lines(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.prepare_viewport(bounds, window);
        let height = bounds.size.height;
        let count = self.doc.lines.len();
        let mut first = self.list.first();
        // Measure up from the previous anchor so a newly visible wrapped line or
        // diagram grows upwards. Large jumps seek directly by the estimated tops.
        if self.list.offset > Pixels::ZERO
            && self.list.anchor > first
            && self.list.tops[self.list.anchor] - self.list.offset < height
        {
            first = self.list.anchor;
        }
        let mut top = self.list.tops[first] - self.list.offset;
        if self.thumb_drag.is_some() && self.list.offset > Pixels::ZERO && self.list.offset == self.list.max_offset() {
            first = count;
            top = height;
        }
        let space = size(AvailableSpace::Definite(bounds.size.width), AvailableSpace::MinContent);
        // Start nearby previews before a swipe brings them into view. Resolve each
        // block once per frame, even when its source spans hundreds of lines.
        let mut previews = HashMap::new();
        let mut ix = self.list.tops.partition_point(|y| *y < self.list.offset - height).saturating_sub(1);
        while ix < count && self.list.tops[ix] < self.list.offset + height * 2. {
            if let Some((_, last)) = self.diagram_block(ix) {
                previews.insert(last, self.drawn(last, window, cx));
                ix = last + 1;
            } else {
                ix += 1;
            }
        }
        if let Some((start, last)) = self.diagram_block(first)
            && (previews.get(&last).is_some_and(|(_, valid)| !valid) || !self.collapsed(start, last))
            && self.list.tops[start] == self.list.tops[first]
        {
            first = start;
        }
        let mut rows = VecDeque::new();
        let mut bottom = top;
        let mut measure = |ix| {
            let mut diagram = None;
            let mut collapsed = false;
            if let Some((start, last)) = self.diagram_block(ix) {
                let (drawn, valid) = previews.entry(last).or_insert_with(|| self.drawn(last, window, cx));
                collapsed = *valid && self.collapsed(start, last);
                if ix == last {
                    diagram = drawn.clone();
                    if collapsed && diagram.is_none() {
                        // Only show content below a new preview once its height is known.
                        return (None, height);
                    }
                } else if collapsed {
                    return (None, Pixels::ZERO);
                }
            }
            let mut element = self.render_line(ix, diagram, collapsed, window, cx);
            let h = element.layout_as_root(space, window, cx).height;
            (Some(element), h)
        };
        for ix in first..count {
            if bottom >= height {
                break;
            }
            let row = measure(ix);
            bottom += row.1;
            rows.push_back(row);
        }
        if bottom < height {
            top += height - bottom;
        }
        while top > Pixels::ZERO && first > 0 {
            first -= 1;
            let row = measure(first);
            top -= row.1;
            rows.push_front(row);
        }
        top = top.min(Pixels::ZERO);
        let correction = self.list.record_heights(first, top, &rows, window);
        if let Some(super::Coast::Glide { from, to, .. }) = &mut self.coast {
            *from += correction;
            *to += correction;
        }
        self.coast_at += correction;
        let mut visible = Vec::with_capacity(rows.len());
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for (element, h) in rows {
                if h > Pixels::ZERO
                    && top + h > Pixels::ZERO
                    && top < height
                    && let Some(mut element) = element
                {
                    element.prepaint_at(bounds.origin + point(Pixels::ZERO, top), window, cx);
                    visible.push(element);
                }
                top += h;
            }
        });
        visible
    }
}

pub(super) fn paint_lines(bounds: Bounds<Pixels>, rows: Vec<AnyElement>, window: &mut Window, cx: &mut App) {
    window.with_content_mask(Some(ContentMask { bounds }), |window| {
        for mut row in rows {
            row.paint(window, cx);
        }
    });
}
