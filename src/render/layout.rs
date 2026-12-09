//! Sizes derived from the terminal's cell size, so painted text matches the
//! terminal's own text and every image fills whole cells.

pub const REFERENCE_COLS: u16 = 120;
pub const REFERENCE_CELL: (u32, u32) = (17, 40);

const FALLBACK_X_HEIGHT_EM: f32 = 0.5;
const FALLBACK_ADVANCE_EM: f32 = 0.6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FaceMetrics {
    pub advance_em: f32,
    pub x_height_em: f32,
}

pub fn face_metrics(face: &ttf_parser::Face) -> FaceMetrics {
    let advance = face
        .glyph_index('0')
        .and_then(|glyph| face.glyph_hor_advance(glyph));
    metrics_from_units(face.units_per_em(), advance, face.x_height())
}

fn metrics_from_units(units_per_em: u16, advance: Option<u16>, x_height: Option<i16>) -> FaceMetrics {
    let upem = f32::from(units_per_em.max(1));
    FaceMetrics {
        advance_em: advance
            .filter(|a| *a > 0)
            .map_or(FALLBACK_ADVANCE_EM, |a| f32::from(a) / upem),
        x_height_em: x_height
            .filter(|x| *x > 0)
            .map_or(FALLBACK_X_HEIGHT_EM, |x| f32::from(x) / upem),
    }
}

/// Metrics of the installed or bundled face for `family`, or `None` when no
/// face of that family is loaded.
pub fn family_metrics(database: &fontdb::Database, family: &str) -> Option<FaceMetrics> {
    let id = database.query(&fontdb::Query {
        families: &[fontdb::Family::Name(family)],
        ..fontdb::Query::default()
    })?;
    database
        .with_face_data(id, |data, index| {
            ttf_parser::Face::parse(data, index).ok().map(|face| face_metrics(&face))
        })
        .flatten()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sizes {
    pub prose: f32,
    pub h: [f32; 6],
}

impl Default for Sizes {
    fn default() -> Self {
        Self {
            prose: 1.0,
            h: [2.0, 1.6, 1.3, 1.15, 1.0, 1.0],
        }
    }
}

/// Spacing multipliers: horizontal/vertical gaps and list indent are multiples
/// of the prose font size; `line_height` is a multiple of each block's font size.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spacing {
    pub page_margin: f32,
    pub paragraph_gap: f32,
    pub list_item_gap: f32,
    pub list_indent: f32,
    pub line_height: f32,
}

impl Default for Spacing {
    fn default() -> Self {
        Self {
            page_margin: 0.5,
            paragraph_gap: 0.5,
            list_item_gap: 0.25,
            list_indent: 1.2,
            line_height: 1.25,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub cols: u16,
    pub cell_width_px: u32,
    pub cell_height_px: u32,
    pub mono_px: f32,
    pub prose_px: f32,
    pub sizes: Sizes,
    pub spacing: Spacing,
}

impl Layout {
    pub fn page_width_px(&self) -> u32 {
        u32::from(self.cols) * self.cell_width_px
    }

    pub fn heading_px(&self, level: u8) -> f32 {
        let index = usize::from(level.clamp(1, 6) - 1);
        self.prose_px * self.sizes.h[index]
    }

    pub fn indent_cols(&self, indent_px: u32) -> u16 {
        indent_px.div_ceil(self.cell_width_px.max(1)) as u16
    }
}

pub fn mono_font_px(advance_em: f32, cell_width_px: u32) -> f32 {
    cell_width_px as f32 / advance_em
}

pub fn prose_font_px(mono_px: f32, mono: FaceMetrics, prose: FaceMetrics, scale: f32) -> f32 {
    mono_px * mono.x_height_em / prose.x_height_em * scale
}

pub fn pad_to_rows(height_px: u32, cell_height_px: u32) -> u32 {
    let cell = cell_height_px.max(1);
    height_px.max(1).div_ceil(cell) * cell
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(cols: u16, cell: (u32, u32)) -> Layout {
        Layout {
            cols,
            cell_width_px: cell.0,
            cell_height_px: cell.1,
            mono_px: 30.0,
            prose_px: 28.0,
            sizes: Sizes::default(),
            spacing: Spacing::default(),
        }
    }

    fn bundled(path: &str) -> FaceMetrics {
        let data = std::fs::read(path).unwrap();
        face_metrics(&ttf_parser::Face::parse(&data, 0).unwrap())
    }

    #[test]
    fn mono_size_makes_glyph_advance_equal_cell_width() {
        assert_eq!(mono_font_px(0.5, 15), 30.0);
    }

    #[test]
    fn padding_rounds_height_up_to_whole_rows() {
        assert_eq!(pad_to_rows(38, 38), 38);
        assert_eq!(pad_to_rows(39, 38), 76);
        assert_eq!(pad_to_rows(0, 38), 38);
    }

    #[test]
    fn prose_size_matches_monospace_x_height() {
        let mono = FaceMetrics { advance_em: 0.5, x_height_em: 0.5 };
        let prose = FaceMetrics { advance_em: 0.55, x_height_em: 0.52 };
        assert!((prose_font_px(30.0, mono, prose, 1.0) - 28.846).abs() < 0.01);
        assert!((prose_font_px(30.0, mono, prose, 2.0) - 57.692).abs() < 0.01);
    }

    #[test]
    fn reference_geometry_gives_a_2040_pixel_page() {
        assert_eq!(layout(REFERENCE_COLS, REFERENCE_CELL).page_width_px(), 2040);
    }

    #[test]
    fn indent_rounds_up_to_whole_cells() {
        let l = layout(80, (15, 38));
        assert_eq!(l.indent_cols(16), 2);
        assert_eq!(l.indent_cols(15), 1);
        assert_eq!(l.indent_cols(0), 0);
    }

    #[test]
    fn heading_size_multiplies_prose_size() {
        let l = layout(80, (15, 38));
        assert_eq!(l.heading_px(1), 56.0);
        assert_eq!(l.heading_px(6), 28.0);
    }

    #[test]
    fn font_without_x_height_falls_back_to_half_an_em() {
        let m = metrics_from_units(1000, Some(600), None);
        assert_eq!(m.x_height_em, 0.5);
        assert_eq!(m.advance_em, 0.6);
    }

    #[test]
    fn looks_up_metrics_by_family_name() {
        let database = crate::render::fonts::font_database();
        let mono = family_metrics(&database, crate::render::fonts::CODE_FONT_FAMILY).unwrap();
        assert!((mono.advance_em - 0.62).abs() < 0.01, "{mono:?}");
        assert_eq!(family_metrics(&database, "No Such Font 123"), None);
    }

    #[test]
    fn bundled_fonts_have_positive_metrics() {
        for path in ["assets/fonts/MonaSans.ttf", "assets/fonts/MonaspaceNeon.otf"] {
            let m = bundled(path);
            assert!(m.advance_em > 0.0 && m.x_height_em > 0.0, "{path}: {m:?}");
        }
    }
}
