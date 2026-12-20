//! Right-to-left text (Hebrew, Arabic letters without joining) for egui,
//! which lays every character out left to right. A finished galley is
//! rearranged: glyphs move to their visual place, brackets inside
//! right-to-left runs are mirrored, and right-to-left paragraphs are
//! aligned to the right. Works for labels and, through a layouter, for text
//! fields, where the caret follows the reading direction.

use std::sync::Arc;

use eframe::egui::{Galley, Rect, pos2};
use unicode_bidi::{BidiClass, BidiInfo, Level, bidi_class};

pub fn has_rtl(text: &str) -> bool {
    text.chars().any(is_rtl)
}

fn is_rtl(c: char) -> bool {
    matches!(bidi_class(c), BidiClass::R | BidiClass::AL)
}

/// Whether a paragraph reads right to left: its first letter decides.
fn base_is_rtl(text: &str) -> bool {
    text.chars()
        .find_map(|c| match bidi_class(c) {
            BidiClass::R | BidiClass::AL => Some(true),
            BidiClass::L => Some(false),
            _ => None,
        })
        .unwrap_or(false)
}

const MIRRORED: &str = "()[]{}<>«»";

/// Rearranges `galley`; `width` is the space right-to-left paragraphs are
/// aligned in. Returned as it is when it has no right-to-left text.
pub fn arrange(galley: Arc<Galley>, width: f32) -> Arc<Galley> {
    if !has_rtl(&galley.job.text) {
        return galley;
    }
    let mut g = (*galley).clone();
    let width = if width.is_finite() {
        width
    } else {
        g.rect.width()
    };
    let mut first = 0;
    while first < g.rows.len() {
        // The rows of one paragraph share its direction.
        let mut last = first;
        while last + 1 < g.rows.len() && !g.rows[last].row.ends_with_newline {
            last += 1;
        }
        let paragraph: String = g.rows[first..=last]
            .iter()
            .flat_map(|r| r.row.glyphs.iter().map(|g| g.chr))
            .collect();
        let rtl = base_is_rtl(&paragraph);
        if rtl || has_rtl(&paragraph) {
            for placed in &mut g.rows[first..=last] {
                let row = Arc::make_mut(&mut placed.row);
                let used = arrange_row(row, rtl);
                if rtl {
                    placed.pos.x = (width - used).max(0.0);
                }
            }
        }
        first = last + 1;
    }
    let all = Rect::from_min_max(g.rect.min, pos2(width.max(g.rect.max.x), g.rect.max.y));
    g.rect = all;
    g.mesh_bounds = all.expand(2.0);
    Arc::new(g)
}

/// Returns the width of the row's text.
fn arrange_row(row: &mut eframe::egui::epaint::text::Row, rtl: bool) -> f32 {
    let text: String = row.glyphs.iter().map(|g| g.chr).collect();
    if text.is_empty() {
        row.size.x = 0.0;
        return 0.0;
    }
    let base = if rtl { Level::rtl() } else { Level::ltr() };
    let info = BidiInfo::new(&text, Some(base));
    // Levels are per byte; one per character here.
    let levels: Vec<Level> = text.char_indices().map(|(i, _)| info.levels[i]).collect();
    let order = BidiInfo::reorder_visual(&levels);
    let mut x = 0.0;
    let mut end = 0.0;
    for logical in order {
        let glyph = &mut row.glyphs[logical];
        let (dx, level) = (x - glyph.pos.x, levels[logical]);
        if !glyph.uv_rect.is_nothing() {
            let v = glyph.first_vertex as usize;
            if let Some(quad) = row.visuals.mesh.vertices.get_mut(v..v + 4) {
                for vertex in quad.iter_mut() {
                    vertex.pos.x += dx;
                }
                if level.is_rtl() && MIRRORED.contains(glyph.chr) {
                    let uv = [quad[0].uv, quad[1].uv, quad[2].uv, quad[3].uv];
                    (quad[0].uv, quad[1].uv) = (uv[1], uv[0]);
                    (quad[2].uv, quad[3].uv) = (uv[3], uv[2]);
                }
            }
        }
        let right = x + glyph.advance_width;
        // From here `pos.x` only places the caret: before a right-to-left
        // character is its right side.
        glyph.pos.x = if level.is_rtl() { right } else { x };
        if logical + 1 == levels.len() {
            end = if level.is_rtl() { x } else { right };
        }
        x = right;
    }
    row.size.x = end; // the caret after the last character
    row.visuals.mesh_bounds = Rect::from_min_max(pos2(-2.0, -2.0), pos2(x + 2.0, row.size.y + 2.0));
    x
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{self, Color32, FontId};

    fn layout(text: &str, width: f32) -> Arc<Galley> {
        let ctx = egui::Context::default();
        let mut out = None;
        let _ = ctx.run(Default::default(), |ctx| {
            out = Some(ctx.fonts_mut(|f| {
                f.layout(text.into(), FontId::monospace(14.0), Color32::WHITE, width)
            }));
        });
        out.unwrap()
    }

    /// The left edge of each character's shape, in logical order.
    fn lefts(g: &Galley) -> Vec<f32> {
        let row = &g.rows[0].row;
        row.glyphs
            .iter()
            .filter(|c| !c.uv_rect.is_nothing())
            .map(|c| row.visuals.mesh.vertices[c.first_vertex as usize].pos.x)
            .collect()
    }

    #[test]
    fn latin_text_is_untouched() {
        let g = layout("plain (text)", 400.0);
        assert!(Arc::ptr_eq(&arrange(g.clone(), 400.0), &g));
    }

    #[test]
    fn hebrew_runs_right_to_left_and_keeps_numbers() {
        let g = arrange(layout("אבג 12", 400.0), 400.0);
        let x = lefts(&g);
        assert!(x[0] > x[1] && x[1] > x[2], "letters go leftwards: {x:?}");
        assert!(x[3] < x[4], "digits still go rightwards: {x:?}");
        assert!(x[4] < x[2], "the number is left of the word: {x:?}");
        assert!(g.rows[0].pos.x > 300.0, "aligned to the right");
        let row = &g.rows[0].row;
        assert!(
            row.x_offset(0) > row.x_offset(1),
            "the caret moves leftwards"
        );
    }

    #[test]
    fn a_latin_paragraph_with_hebrew_stays_left() {
        let g = arrange(layout("run אב now", 400.0), 400.0);
        let x = lefts(&g);
        assert_eq!(g.rows[0].pos.x, 0.0);
        assert!(x[3] > x[4], "only the Hebrew word is reversed: {x:?}");
        assert!(x[0] < x[1] && x[5] > x[3]);
    }
}
