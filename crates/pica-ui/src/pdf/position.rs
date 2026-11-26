//! Capturing and restoring a PDF view's page and zoom, for reopening a
//! workspace where it was left.

use gpui::Context;
use pica_settings::{PdfPosition, PdfZoom};

use super::PdfView;
use super::zoom::{ZoomMode, clamp_scale};

fn setting_of(mode: ZoomMode) -> PdfZoom {
    match mode {
        ZoomMode::FitWidth => PdfZoom::FitWidth,
        ZoomMode::FitPage => PdfZoom::FitPage,
        ZoomMode::Manual(scale) => PdfZoom::Scale(clamp_scale(scale)),
    }
}

fn mode_of(zoom: PdfZoom) -> ZoomMode {
    match zoom {
        PdfZoom::FitWidth => ZoomMode::FitWidth,
        PdfZoom::FitPage => ZoomMode::FitPage,
        PdfZoom::Scale(scale) => ZoomMode::Manual(clamp_scale(scale)),
    }
}

impl PdfView {
    /// The page at the top of the viewport and the zoom.
    #[must_use]
    pub fn view_position(&self) -> PdfPosition {
        let index = self.requested_page.unwrap_or_else(|| {
            self.layout
                .page_at_center(self.scroll_top, 0.0)
                .unwrap_or(self.current_page)
        });
        PdfPosition {
            page: u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX),
            zoom: setting_of(self.zoom),
        }
    }

    /// Shows `position`: its zoom, then its page (clamped to the document,
    /// also while the document is still loading).
    pub fn restore_view_position(&mut self, position: &PdfPosition, cx: &mut Context<Self>) {
        self.zoom = mode_of(position.zoom);
        self.relayout();
        self.show_page(usize::try_from(position.page).unwrap_or(usize::MAX), cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::zoom::{MAX_SCALE, MIN_SCALE};

    #[test]
    fn every_zoom_survives_a_round_trip() {
        for zoom in [PdfZoom::FitWidth, PdfZoom::FitPage, PdfZoom::Scale(1.5)] {
            assert_eq!(setting_of(mode_of(zoom)), zoom);
        }
    }

    #[test]
    fn a_stored_scale_is_kept_within_the_supported_range() {
        assert_eq!(
            setting_of(mode_of(PdfZoom::Scale(1000.0))),
            PdfZoom::Scale(MAX_SCALE)
        );
        assert_eq!(
            setting_of(mode_of(PdfZoom::Scale(0.0))),
            PdfZoom::Scale(MIN_SCALE)
        );
        assert_eq!(
            setting_of(mode_of(PdfZoom::Scale(f32::NAN))),
            PdfZoom::Scale(1.0)
        );
    }
}
