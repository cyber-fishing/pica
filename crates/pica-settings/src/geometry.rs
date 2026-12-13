//! Automatic layout updates are independent of explicit preference saves.
use std::path::Path;

use toml_edit::{DocumentMut, Item, Table, Value};

use crate::{SETTINGS_VERSION, Settings, SettingsError, store::write_if_current};

/// Fields changed by a sidebar toggle, splitter or page handle. An absent
/// field keeps its latest value on disk, including edits made by the CLI.
#[derive(Clone, Copy, Debug, Default)]
pub struct GeometryUpdate {
    /// Expanded file sidebar width, in logical pixels.
    pub sidebar_width: Option<f32>,
    /// Whether the file sidebar is collapsed.
    pub sidebar_collapsed: Option<bool>,
    /// Document margin, in logical pixels.
    pub page_margin: Option<f32>,
    /// Reading column width, in logical pixels.
    pub max_line_width: Option<f32>,
}

impl GeometryUpdate {
    /// Merge later gestures without queuing full settings snapshots.
    pub fn merge(&mut self, next: Self) {
        self.sidebar_width = next.sidebar_width.or(self.sidebar_width);
        self.sidebar_collapsed = next.sidebar_collapsed.or(self.sidebar_collapsed);
        self.page_margin = next.page_margin.or(self.page_margin);
        self.max_line_width = next.max_line_width.or(self.max_line_width);
    }

    /// Apply the changed fields to either the committed or preview value.
    pub fn apply(self, settings: &mut Settings) {
        self.apply_sections(&mut settings.layout, &mut settings.typography);
    }

    pub(crate) fn apply_sections(
        self,
        layout: &mut crate::LayoutSettings,
        typography: &mut crate::TypographySettings,
    ) {
        if let Some(width) = self.sidebar_width {
            layout.sidebar_width = width;
        }
        if let Some(collapsed) = self.sidebar_collapsed {
            layout.sidebar_collapsed = collapsed;
        }
        if let Some(margin) = self.page_margin {
            typography.page_margin = margin;
        }
        if let Some(width) = self.max_line_width {
            typography.max_line_width = width;
        }
    }

    /// Patch only changed keys in a validated file and preserve user comments.
    ///
    /// # Errors
    ///
    /// Returns a validation or I/O error without replacing unreadable, invalid,
    /// newer-version, or repeatedly changing files with fallback defaults.
    pub fn save(self, path: &Path) -> Result<(), SettingsError> {
        for _ in 0..3 {
            let original = read(path)?;
            let current = original
                .as_deref()
                .map(Settings::from_toml)
                .transpose()?
                .unwrap_or_default();
            let mut next = current.clone();
            self.apply(&mut next);
            if next == current {
                return Ok(());
            }
            next.validate()?;
            let mut doc = if let Some(raw) = &original {
                raw.parse::<DocumentMut>()
                    .map_err(|_| invalid("cannot preserve the original TOML"))?
            } else {
                let mut doc = DocumentMut::new();
                doc["version"] = toml_edit::value(i64::from(SETTINGS_VERSION));
                doc
            };
            for (section, key, value) in [
                ("layout", "sidebar_width", self.sidebar_width.map(number)),
                (
                    "layout",
                    "sidebar_collapsed",
                    self.sidebar_collapsed.map(Value::from),
                ),
                ("typography", "page_margin", self.page_margin.map(number)),
                (
                    "typography",
                    "max_line_width",
                    self.max_line_width.map(number),
                ),
            ] {
                let Some(mut value) = value else {
                    continue;
                };
                let table = doc
                    .entry(section)
                    .or_insert(Item::Table(Table::new()))
                    .as_table_like_mut()
                    .ok_or_else(|| invalid("expected a TOML table"))?;
                if let Some(prior) = table.get_mut(key).and_then(Item::as_value_mut) {
                    *value.decor_mut() = prior.decor().clone();
                    *prior = value;
                } else {
                    table.insert(key, Item::Value(value));
                }
            }
            let encoded = doc.to_string();
            if Settings::from_toml(&encoded)? != next {
                return Err(invalid("could not preserve existing settings"));
            }
            if write_if_current(path, encoded.as_bytes(), || Ok(read(path)? == original))? {
                return Ok(());
            }
        }
        Err(invalid("settings changed while saving the layout"))
    }
}

fn number(value: f32) -> Value {
    Value::from(f64::from(value))
}

fn read(path: &Path) -> Result<Option<String>, SettingsError> {
    match std::fs::read_to_string(path) {
        Ok(raw) => Ok(Some(raw)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(SettingsError::Io {
            action: "read",
            path: path.to_owned(),
            source,
        }),
    }
}

fn invalid(reason: &'static str) -> SettingsError {
    SettingsError::InvalidValue {
        field: "layout",
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn latest_drag_updates_only_touched_fields_and_preserves_comments() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("settings.toml");
        let raw = "# local preferences\nlayout = { sidebar_width = 330.0, sidebar_collapsed = true }\n[typography]\npage_margin = 40.0 # keep me\nfont_size = 18.0\n";
        std::fs::write(&path, raw).expect("seed");
        let mut update = GeometryUpdate {
            sidebar_width: Some(290.),
            page_margin: Some(48.),
            ..GeometryUpdate::default()
        };
        update.merge(GeometryUpdate {
            sidebar_width: Some(310.),
            ..GeometryUpdate::default()
        });
        update.save(&path).expect("layout update");
        let got = std::fs::read_to_string(path).expect("read");
        assert_eq!(got, raw.replace("330.0", "310.0").replace("40.0", "48.0"));
    }

    #[test]
    fn a_background_update_never_repairs_an_unreadable_file() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("settings.toml");
        let update = GeometryUpdate {
            sidebar_width: Some(356.),
            ..GeometryUpdate::default()
        };
        for raw in [
            "version = 9999",
            "theme = [broken",
            "[typography]\nfont_size=500.0",
        ] {
            std::fs::write(&path, raw).expect("seed");
            assert!(update.save(&path).is_err());
            assert_eq!(std::fs::read_to_string(&path).expect("read"), raw);
        }
        std::fs::remove_file(&path).expect("remove fixture");
        update.save(&path).expect("new file");
        let raw = std::fs::read_to_string(&path).expect("read");
        assert_eq!(
            Settings::from_toml(&raw)
                .expect("valid")
                .layout
                .sidebar_width,
            356.
        );
        assert!(write_if_current(&path, b"older", || Ok(false)).is_ok_and(|changed| !changed));
        assert_eq!(std::fs::read_to_string(&path).expect("read"), raw);
    }
}
