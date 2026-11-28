//! The asset source of the application: the library's default icons plus the
//! few chrome glyphs it does not bundle.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        FileOutput,
        FilePlus,
        FolderPlus,
        Pencil,
        Trash,
        ListTree,
        Files,
        Bot,
        TextSearch,
        Columns2,
        Regex,
        WholeWord,
        ReplaceAll,
        ListCollapse,
        GitBranch,
        Github,
        LogOut
    ]
);

/// Serves every [`Icon`](super::Icon): the extra glyphs first, then the
/// library's default set, which its own components also draw from.
#[derive(Clone, Copy, Debug, Default)]
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::Icon;

    #[test]
    fn every_icon_has_an_svg() {
        for icon in Icon::ALL {
            let bytes = Assets
                .load(&icon.path())
                .expect("loading never fails")
                .unwrap_or_else(|| panic!("{icon:?} has no asset at {}", icon.path()));
            assert!(
                bytes.starts_with(b"<svg"),
                "{icon:?} is not an SVG document"
            );
        }
    }

    #[test]
    fn the_listing_contains_the_extra_glyphs_once() {
        let listing = Assets.list("icons/").expect("listing never fails");
        let pencil = Icon::Pencil.path();
        assert_eq!(listing.iter().filter(|path| **path == pencil).count(), 1);
        assert!(listing.contains(&Icon::Search.path()));
    }
}
