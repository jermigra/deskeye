use std::io;

use opencv::{core, core::Mat, prelude::MatTraitConst};

use super::AnalysisConfig;

pub(super) struct Tile {
    pub(super) bounds: core::Rect,
    pub(super) pixels: Mat,
}

pub(super) struct TilePair {
    pub(super) reference: Tile,
    pub(super) comparison: Tile,
    pub(super) row: usize,
    pub(super) rows: usize,
    pub(super) image_width: i32,
}

impl TilePair {
    fn has_matching_geometry(&self) -> bool {
        let reference_bounds = self.reference.bounds;
        let comparison_bounds = self.comparison.bounds;
        reference_bounds.x == comparison_bounds.x
            && reference_bounds.y == comparison_bounds.y
            && reference_bounds.width == comparison_bounds.width
            && reference_bounds.height == comparison_bounds.height
            && self.reference.pixels.rows() == self.comparison.pixels.rows()
            && self.reference.pixels.cols() == self.comparison.pixels.cols()
    }
}

#[derive(Clone, Copy)]
struct TilePosition {
    x: i32,
    y: i32,
    row: usize,
}

pub(super) fn split_into_pairs(
    reference: &Mat,
    comparison: &Mat,
    config: &AnalysisConfig,
) -> Result<Vec<TilePair>, Box<dyn std::error::Error>> {
    if reference.size()? != comparison.size()? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reference and comparison images must have the same dimensions",
        )
        .into());
    }

    let image_size = reference.size()?;
    let tile_width = image_size.width / config.base_tile_columns;
    let tile_height = image_size.height / config.base_tile_rows;
    if tile_width < 2 || tile_height < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "images are too small to create useful tiles",
        )
        .into());
    }

    let x_starts = overlapping_starts(image_size.width, tile_width, config.tile_stride_divisor);
    let y_starts = overlapping_starts(image_size.height, tile_height, config.tile_stride_divisor);
    let rows = y_starts.len();
    let positions = y_starts
        .iter()
        .enumerate()
        .flat_map(|(row, &y)| x_starts.iter().map(move |&x| TilePosition { x, y, row }));

    positions
        .map(|position| {
            let bounds = core::Rect::new(position.x, position.y, tile_width, tile_height);
            let reference_tile = extract_tile(reference, bounds)?;
            let comparison_tile = extract_tile(comparison, bounds)?;
            let pair = TilePair {
                reference: reference_tile,
                comparison: comparison_tile,
                row: position.row,
                rows,
                image_width: image_size.width,
            };
            if !pair.has_matching_geometry() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "reference and comparison tiles must have matching dimensions",
                )
                .into());
            }
            Ok(pair)
        })
        .collect()
}

fn extract_tile(image: &Mat, bounds: core::Rect) -> opencv::Result<Tile> {
    let pixels = Mat::roi(image, bounds)?.try_clone()?;
    Ok(Tile { bounds, pixels })
}

fn overlapping_starts(image_extent: i32, tile_extent: i32, stride_divisor: i32) -> Vec<i32> {
    let last_start = image_extent - tile_extent;
    let stride = (tile_extent / stride_divisor).max(1);
    let mut starts = Vec::new();
    let mut start = 0;

    loop {
        starts.push(start);
        if start == last_start {
            break;
        }
        start = (start + stride).min(last_start);
    }

    starts
}

#[cfg(test)]
mod tests {
    use super::split_into_pairs;
    use crate::translation_detection::analysis::AnalysisConfig;
    use opencv::{core, prelude::MatTraitConst};

    #[test]
    fn overlapping_tile_grid_covers_image_edges() -> Result<(), Box<dyn std::error::Error>> {
        let image =
            core::Mat::new_rows_cols_with_default(480, 640, core::CV_8UC1, core::Scalar::all(0.0))?;
        let pairs = split_into_pairs(&image, &image, &AnalysisConfig::default())?;

        assert_eq!(pairs.len(), 21);
        assert!(pairs.iter().all(|pair| pair.has_matching_geometry()));
        assert!(pairs.iter().any(|pair| pair.reference.bounds.x == 480));
        assert!(pairs.iter().any(|pair| pair.reference.bounds.y == 240));
        assert!(pairs.iter().all(|pair| {
            pair.reference.bounds.x + pair.reference.bounds.width <= image.cols()
                && pair.reference.bounds.y + pair.reference.bounds.height <= image.rows()
        }));
        Ok(())
    }
}
