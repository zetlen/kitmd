use std::sync::Arc;

use fontdb::{Database, Family, Query, Source};

use crate::config::FontsConfig;

pub const PROSE_FONT_FAMILY: &str = "Mona Sans";
pub const CODE_FONT_FAMILY: &str = "Monaspace Neon";

const MONA_SANS: &[u8] = include_bytes!("../../assets/fonts/MonaSans.ttf");
const MONASPACE_NEON: &[u8] = include_bytes!("../../assets/fonts/MonaspaceNeon.otf");

pub fn bundled_font_sources() -> Vec<Source> {
    vec![
        Source::Binary(Arc::new(MONA_SANS.to_vec())),
        Source::Binary(Arc::new(MONASPACE_NEON.to_vec())),
    ]
}

pub fn load_bundled_fonts(database: &mut Database) {
    database.load_font_data(MONA_SANS.to_vec());
    database.load_font_data(MONASPACE_NEON.to_vec());
}

/// The families text is drawn in. Each falls back to a bundled family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontSet {
    pub prose: String,
    pub heading: String,
    pub mono: String,
}

impl FontSet {
    pub fn bundled() -> Self {
        Self {
            prose: PROSE_FONT_FAMILY.to_string(),
            heading: PROSE_FONT_FAMILY.to_string(),
            mono: CODE_FONT_FAMILY.to_string(),
        }
    }
}

/// System fonts first, then the bundled ones, so a configured family can be
/// any installed font and a missing one still has a fallback.
pub fn font_database() -> Database {
    let mut database = Database::new();
    database.load_system_fonts();
    load_bundled_fonts(&mut database);
    database
}

pub fn resolve_fonts(database: &Database, fonts: &FontsConfig) -> (FontSet, Vec<String>) {
    let mut warnings = Vec::new();
    let mut pick = |requested: &Option<String>, fallback: &str| match requested {
        Some(family) if has_family(database, family) => family.clone(),
        Some(family) => {
            warnings.push(format!(
                "font family \"{family}\" is not installed; using \"{fallback}\""
            ));
            fallback.to_string()
        }
        None => fallback.to_string(),
    };
    let set = FontSet {
        prose: pick(&fonts.prose, PROSE_FONT_FAMILY),
        heading: pick(&fonts.heading, PROSE_FONT_FAMILY),
        mono: pick(&fonts.mono, CODE_FONT_FAMILY),
    };
    (set, warnings)
}

fn has_family(database: &Database, family: &str) -> bool {
    database
        .query(&Query {
            families: &[Family::Name(family)],
            ..Query::default()
        })
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_family_that_is_not_installed_warns_and_uses_the_bundled_font() {
        let database = font_database();
        let (set, warnings) = resolve_fonts(
            &database,
            &FontsConfig {
                prose: Some("No Such Font 123".to_string()),
                heading: None,
                mono: Some(CODE_FONT_FAMILY.to_string()),
            },
        );
        assert_eq!(set.prose, PROSE_FONT_FAMILY);
        assert_eq!(set.mono, CODE_FONT_FAMILY);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("No Such Font 123"));
    }

    #[test]
    fn bundled_fonts_expose_expected_families() {
        let mut database = Database::new();
        load_bundled_fonts(&mut database);

        assert!(has_family(&database, PROSE_FONT_FAMILY));
        assert!(has_family(&database, CODE_FONT_FAMILY));
    }
}
