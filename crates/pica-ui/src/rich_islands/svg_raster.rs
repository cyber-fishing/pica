//! Thin re-export of the canonical sandboxed SVG rasterizer in `pica-export`
//! so UI previews and exports share a single process-wide system font database.

pub(crate) use pica_export::svg_raster::{
    MAX_RASTER_SIDE, RasterizedSvg, rasterize_svg_bytes, rasterize_svg_file,
};
