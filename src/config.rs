//! The optional config file, `$XDG_CONFIG_HOME/kitmd/config.toml` or
//! `~/.config/kitmd/config.toml`. Command-line flags override every key.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    pub theme: Option<String>,
    pub syntax_theme: Option<String>,
    pub fonts: FontsConfig,
    pub sizes: SizesConfig,
    pub spacing: SpacingConfig,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct FontsConfig {
    pub prose: Option<String>,
    pub heading: Option<String>,
    pub mono: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SizesConfig {
    pub prose: Option<f32>,
    pub h1: Option<f32>,
    pub h2: Option<f32>,
    pub h3: Option<f32>,
    pub h4: Option<f32>,
    pub h5: Option<f32>,
    pub h6: Option<f32>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SpacingConfig {
    pub page_margin: Option<f32>,
    pub paragraph_gap: Option<f32>,
    pub list_item_gap: Option<f32>,
    pub list_indent: Option<f32>,
    pub line_height: Option<f32>,
}

pub fn config_path() -> Option<PathBuf> {
    let xdg = std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty());
    let home = std::env::var_os("HOME").filter(|value| !value.is_empty());
    config_path_from(xdg.as_deref().map(Path::new), home.as_deref().map(Path::new))
}

fn config_path_from(xdg_config_home: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    let base = match (xdg_config_home, home) {
        (Some(xdg), _) => xdg.to_path_buf(),
        (None, Some(home)) => home.join(".config"),
        (None, None) => return None,
    };
    Some(base.join("kitmd").join("config.toml"))
}

pub fn load_config(path: Option<&Path>) -> Result<Config> {
    let Some(path) = path else {
        return Ok(Config::default());
    };
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(err) => return Err(err).with_context(|| format!("failed to read {}", path.display())),
    };
    toml::from_str(&text).with_context(|| format!("invalid config file {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"
theme = "auto"
syntax_theme = "base16-ocean.dark"

[fonts]
prose = "Mona Sans"
heading = "Mona Sans"
mono = "IosevkaTermSlab Nerd Font Propo"

[sizes]
prose = 1.0
h1 = 2.0
h2 = 1.6
h3 = 1.3
h4 = 1.15
h5 = 1.0
h6 = 1.0

[spacing]
page_margin = 0.5
paragraph_gap = 0.5
list_item_gap = 0.25
list_indent = 1.2
line_height = 1.25
"#;

    fn temp_file(name: &str, contents: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("kitmd-config-test-{}-{name}", std::process::id()));
        std::fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn reads_every_key_of_the_documented_example() {
        let path = temp_file("example.toml", EXAMPLE);
        let config = load_config(Some(&path)).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(config.theme.as_deref(), Some("auto"));
        assert_eq!(config.fonts.mono.as_deref(), Some("IosevkaTermSlab Nerd Font Propo"));
        assert_eq!(config.sizes.h4, Some(1.15));
        assert_eq!(config.spacing.page_margin, Some(0.5));
        assert_eq!(config.spacing.paragraph_gap, Some(0.5));
        assert_eq!(config.spacing.list_item_gap, Some(0.25));
        assert_eq!(config.spacing.list_indent, Some(1.2));
        assert_eq!(config.spacing.line_height, Some(1.25));
    }

    #[test]
    fn a_missing_file_gives_the_defaults() {
        let config = load_config(Some(Path::new("/nonexistent/kitmd/config.toml"))).unwrap();
        assert!(config.fonts.prose.is_none());
        assert!(config.theme.is_none());
    }

    #[test]
    fn invalid_toml_is_an_error_that_names_the_file() {
        let path = temp_file("bad.toml", "theme = [");
        let err = load_config(Some(&path)).unwrap_err();
        std::fs::remove_file(&path).unwrap();
        assert!(format!("{err:#}").contains("bad.toml"), "{err:#}");
    }

    #[test]
    fn xdg_config_home_takes_precedence_over_home() {
        assert_eq!(
            config_path_from(Some(Path::new("/x")), Some(Path::new("/home/u"))),
            Some(PathBuf::from("/x/kitmd/config.toml"))
        );
        assert_eq!(
            config_path_from(None, Some(Path::new("/home/u"))),
            Some(PathBuf::from("/home/u/.config/kitmd/config.toml"))
        );
        assert_eq!(config_path_from(None, None), None);
    }
}
