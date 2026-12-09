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

pub const DEFAULT_CONFIG_TOML: &str = r#"# kitmd configuration
# Command-line flags override keys in this file.

theme = "auto" # "auto", "dark", or "light"
# syntax_theme = "base16-ocean.dark" # defaults to "base16-ocean.dark" (dark) or "InspiredGitHub" (light)

[fonts]
prose = "Mona Sans"
heading = "Mona Sans"
# Set mono to your terminal's font so inline code matches code blocks.
mono = "Monaspace Neon"

[sizes]
prose = 1.0
h1 = 2.0
h2 = 1.6
h3 = 1.3
h4 = 1.15
h5 = 1.0
h6 = 1.0

[spacing]
# Multiples of the body text size (0 is allowed for margins and gaps).
page_margin = 0.5
paragraph_gap = 0.5
list_item_gap = 0.25
list_indent = 1.2
# Multiple of each block's font size.
line_height = 1.25
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteConfigOutcome {
    pub path: PathBuf,
    pub backup: Option<PathBuf>,
}

pub fn write_default_config(path: &Path) -> Result<WriteConfigOutcome> {
    if path.is_dir() {
        anyhow::bail!("config path is a directory: {}", path.display());
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory {}", parent.display()))?;
    }

    let backup = if path.symlink_metadata().is_ok() {
        let backup_path = next_backup_path(path)?;
        std::fs::rename(path, &backup_path).with_context(|| {
            format!(
                "failed to back up {} to {}",
                path.display(),
                backup_path.display()
            )
        })?;
        Some(backup_path)
    } else {
        None
    };

    std::fs::write(path, DEFAULT_CONFIG_TOML)
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(WriteConfigOutcome {
        path: path.to_path_buf(),
        backup,
    })
}

fn next_backup_path(path: &Path) -> Result<PathBuf> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow::anyhow!("invalid config path {}", path.display()))?;
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let first = parent.join(format!("{file_name}.bak"));
    if matches!(first.symlink_metadata(), Err(err) if err.kind() == std::io::ErrorKind::NotFound) {
        return Ok(first);
    }
    for index in 1u32.. {
        let candidate = parent.join(format!("{file_name}.bak.{index}"));
        match candidate.symlink_metadata() {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Err(err) => {
                return Err(err).with_context(|| {
                    format!("failed to inspect backup path {}", candidate.display())
                });
            }
            Ok(_) => continue,
        }
    }
    unreachable!()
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

    #[test]
    fn default_config_template_parses_and_matches_runtime_defaults() {
        let config: Config = toml::from_str(DEFAULT_CONFIG_TOML).unwrap();
        let bundled = crate::render::fonts::FontSet::bundled();
        let sizes = crate::render::layout::Sizes::default();
        let spacing = crate::render::layout::Spacing::default();

        assert_eq!(config.theme.as_deref(), Some("auto"));
        assert!(config.syntax_theme.is_none());
        assert_eq!(config.fonts.prose.as_deref(), Some(bundled.prose.as_str()));
        assert_eq!(
            config.fonts.heading.as_deref(),
            Some(bundled.heading.as_str())
        );
        assert_eq!(config.fonts.mono.as_deref(), Some(bundled.mono.as_str()));
        assert_eq!(config.sizes.prose, Some(sizes.prose));
        assert_eq!(config.sizes.h1, Some(sizes.h[0]));
        assert_eq!(config.sizes.h2, Some(sizes.h[1]));
        assert_eq!(config.sizes.h3, Some(sizes.h[2]));
        assert_eq!(config.sizes.h4, Some(sizes.h[3]));
        assert_eq!(config.sizes.h5, Some(sizes.h[4]));
        assert_eq!(config.sizes.h6, Some(sizes.h[5]));
        assert_eq!(config.spacing.page_margin, Some(spacing.page_margin));
        assert_eq!(config.spacing.paragraph_gap, Some(spacing.paragraph_gap));
        assert_eq!(config.spacing.list_item_gap, Some(spacing.list_item_gap));
        assert_eq!(config.spacing.list_indent, Some(spacing.list_indent));
        assert_eq!(config.spacing.line_height, Some(spacing.line_height));
    }

    #[test]
    fn write_default_config_creates_parents_and_writes_valid_toml() {
        let dir = std::env::temp_dir().join(format!("kitmd-write-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("kitmd").join("config.toml");

        let outcome = write_default_config(&path).unwrap();
        assert_eq!(outcome.path, path);
        assert!(outcome.backup.is_none());
        let loaded = load_config(Some(&path)).unwrap();
        assert_eq!(loaded.theme.as_deref(), Some("auto"));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn write_default_config_backs_up_existing_file_without_clobbering_prior_backups() {
        let dir = std::env::temp_dir().join(format!("kitmd-write-bak-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");

        std::fs::write(&path, "theme = \"light\"\n").unwrap();
        let first = write_default_config(&path).unwrap();
        assert_eq!(first.backup, Some(dir.join("config.toml.bak")));
        assert_eq!(
            std::fs::read_to_string(dir.join("config.toml.bak")).unwrap(),
            "theme = \"light\"\n"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_CONFIG_TOML);

        std::fs::write(&path, "theme = \"dark\"\n").unwrap();
        let second = write_default_config(&path).unwrap();
        assert_eq!(second.backup, Some(dir.join("config.toml.bak.1")));
        assert_eq!(
            std::fs::read_to_string(dir.join("config.toml.bak")).unwrap(),
            "theme = \"light\"\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("config.toml.bak.1")).unwrap(),
            "theme = \"dark\"\n"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), DEFAULT_CONFIG_TOML);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
