//! Choosing which documents the published website shows (#231): the "Manage…"
//! dialog of the export and publish previews, and the pure tree model behind
//! it. The list itself lives in `.pica-site.toml`, read and written by
//! `pica-workspace`.

mod model;
mod reason;
mod view;

pub(crate) use reason::Reason;
pub(crate) use view::open as manage;

gpui::actions!(
    site_visibility,
    [
        /// Hides the current document from the published website, or shows it again.
        ToggleSiteVisibility,
    ]
);
