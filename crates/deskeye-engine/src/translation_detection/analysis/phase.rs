use opencv::{
    core::{self, Mat},
    imgproc,
    prelude::MatTraitConst,
};

use super::{PhaseTranslation, tile::TilePair};

pub(super) fn estimate_phase_translation(tile_pair: &TilePair) -> opencv::Result<PhaseTranslation> {
    let mut reference_float = Mat::default();
    tile_pair
        .reference
        .pixels
        .convert_to(&mut reference_float, core::CV_32F, 1.0, 0.0)?;

    let mut comparison_float = Mat::default();
    tile_pair
        .comparison
        .pixels
        .convert_to(&mut comparison_float, core::CV_32F, 1.0, 0.0)?;

    let mut window = Mat::default();
    imgproc::create_hanning_window(&mut window, reference_float.size()?, core::CV_32F)?;

    let mut response = 0.0;
    let shift =
        imgproc::phase_correlate(&reference_float, &comparison_float, &window, &mut response)?;

    Ok(PhaseTranslation {
        dx: shift.x,
        dy: shift.y,
        response,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::translation_detection::analysis::tile::Tile;
    use opencv::{
        core::Scalar,
        imgproc,
        prelude::{MatTrait, MatTraitConst},
    };

    fn textured_image(width: i32, height: i32) -> opencv::Result<Mat> {
        let mut image =
            Mat::new_rows_cols_with_default(height, width, core::CV_8UC1, Scalar::all(0.0))?;
        let mut state = 0x1234_5678_u32;
        for y in 0..height {
            for x in 0..width {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                *image.at_2d_mut::<u8>(y, x)? = (state >> 24) as u8;
            }
        }
        Ok(image)
    }

    fn translate_image(reference: &Mat, dx: i32, dy: i32) -> opencv::Result<Mat> {
        let transform = Mat::from_slice_2d(&[[1.0_f64, 0.0, dx as f64], [0.0, 1.0, dy as f64]])?;
        let mut comparison = Mat::default();
        imgproc::warp_affine(
            reference,
            &mut comparison,
            &transform,
            reference.size()?,
            imgproc::INTER_NEAREST,
            core::BORDER_REFLECT_101,
            Scalar::all(0.0),
        )?;
        Ok(comparison)
    }

    #[test]
    fn phase_correlation_estimates_signed_translation() -> opencv::Result<()> {
        let reference = textured_image(256, 192)?;
        let comparison = translate_image(&reference, 14, -9)?;
        let bounds = core::Rect::new(0, 0, 256, 192);
        let pair = TilePair {
            reference: Tile {
                bounds,
                pixels: reference,
            },
            comparison: Tile {
                bounds,
                pixels: comparison,
            },
            row: 0,
            rows: 1,
            image_width: bounds.width,
        };

        let translation = estimate_phase_translation(&pair)?;
        assert!((translation.dx - 14.0).abs() < 1.0);
        assert!((translation.dy + 9.0).abs() < 1.0);
        assert!(translation.response.is_finite());
        assert!(translation.response > 0.0);
        Ok(())
    }
}
