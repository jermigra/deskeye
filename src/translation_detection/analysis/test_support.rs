use super::*;

#[cfg(test)]
mod tests {
    use super::*;
    use opencv::{
        core::Scalar,
        imgproc,
        prelude::{MatTrait, MatTraitConst},
    };

    fn textured_image(width: i32, height: i32) -> Result<Mat, Box<dyn Error>> {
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

    fn row_patterned_image(width: i32, height: i32) -> Result<Mat, Box<dyn Error>> {
        let mut image =
            Mat::new_rows_cols_with_default(height, width, core::CV_8UC1, Scalar::all(0.0))?;
        for y in 0..height {
            let row_level = (y * 73 + y * y * 19) % 180 + 30;
            for x in 0..width {
                let horizontal_texture = (x * 13 + y * 7) % 31;
                *image.at_2d_mut::<u8>(y, x)? = (row_level + horizontal_texture) as u8;
            }
        }
        Ok(image)
    }

    fn translate_image(reference: &Mat, dx: i32, dy: i32) -> Result<Mat, Box<dyn Error>> {
        let transform = Mat::from_slice_2d(&[[1.0_f64, 0.0, dx as f64], [0.0, 1.0, dy as f64]])?;
        let size = reference.size()?;
        let mut comparison = Mat::default();
        imgproc::warp_affine(
            reference,
            &mut comparison,
            &transform,
            size,
            imgproc::INTER_NEAREST,
            core::BORDER_REFLECT_101,
            Scalar::all(0.0),
        )?;
        Ok(comparison)
    }

    #[allow(clippy::too_many_arguments)]
    fn test_tile(
        row: usize,
        column: usize,
        x: i32,
        y: i32,
        tile_width: i32,
        _tile_height: i32,
        image_width: i32,
        tile_rows: usize,
        dx: f64,
        profile_dy: Option<f64>,
        response: f64,
    ) -> TileTranslation {
        let location_weight = tile_location_weight(x, row, tile_width, image_width, tile_rows);
        let dx_weight = horizontal_motion_weight(dx, tile_width);
        let profile_response_weight = profile_dy
            .map(|_| profile_response_weight(response))
            .unwrap_or(0.0);
        let weight = location_weight * dx_weight * profile_response_weight;
        let dy_estimate_weight = profile_dy
            .map(|dy| estimate_vote_weight(dy, weight))
            .unwrap_or(0.0);
        TileTranslation {
            row,
            column,
            x,
            y,
            translation: Translation {
                dx,
                dy: 0.0,
                response: 0.0,
            },
            profile_translation: profile_dy.map(|dy| ProfileTranslation { dy, response }),
            dy_vote: profile_dy,
            profile_strips: Vec::new(),
            location_weight,
            dx_weight,
            profile_response_weight,
            weight,
            dy_estimate_weight,
            overlap_confidence_weight: 1.0,
            supports_result: false,
        }
    }

    #[test]
    fn estimates_known_2d_translation_for_dx_diagnostics() -> Result<(), Box<dyn Error>> {
        let reference = textured_image(256, 192)?;
        let comparison = translate_image(&reference, 14, -9)?;
        let shift = estimate_translation(&reference, &comparison)?;

        assert!((shift.dy + 9.0).abs() < 1.0);
        assert!((shift.dx - 14.0).abs() < 1.0);
        assert!(shift.response.is_finite());
        assert!(shift.response > 0.0);
        Ok(())
    }

    #[test]
    fn profile_estimate_preserves_direction_and_subpixel_precision() -> Result<(), Box<dyn Error>> {
        let reference = row_patterned_image(256, 192)?;
        for (dx, dy) in [(0, 11), (17, -8)] {
            let comparison = translate_image(&reference, dx, dy)?;
            let estimate = estimate_vertical_profile_translation(&reference, &comparison)?
                .expect("patterned row profile should be measurable");
            assert!(
                (estimate.dy - f64::from(dy)).abs() < 1.5,
                "expected dy {dy}, got {} for dx {dx}",
                estimate.dy
            );
        }
        Ok(())
    }

    #[test]
    fn strip_consensus_rejects_one_moving_foreground_strip() {
        let shifts = [12.0, 13.0, 14.0, -30.0];
        let strips: Vec<_> = shifts
            .iter()
            .enumerate()
            .map(|(index, dy)| ProfileStripTranslation {
                index,
                x: index as i32 * 10,
                width: 10,
                translation: Some(ProfileTranslation {
                    dy: *dy,
                    response: 0.95,
                }),
                response_weight: 1.0,
                estimate_weight: estimate_vote_weight(*dy, 1.0),
            })
            .collect();

        let estimate = summarize_profile_strips(&strips).unwrap();
        assert_eq!(estimate.dy, 12.5);
    }

    #[test]
    fn frame_analysis_uses_profile_estimate_and_preserves_tile_layout() -> Result<(), Box<dyn Error>>
    {
        let reference = row_patterned_image(512, 480)?;
        let comparison = translate_image(&reference, 5, -12)?;
        let analysis =
            analyze_grayscale_frames(&reference, &comparison, ExpectedVerticalDirection::Up)?;

        assert_eq!(analysis.tile_width, 128);
        assert_eq!(analysis.tile_height, 240);
        assert_eq!(analysis.columns, 7);
        assert_eq!(analysis.rows, 3);
        assert_eq!(analysis.tiles.len(), 21);
        assert!((analysis.dy.expect("profile dy should be available") + 12.0).abs() < 1.5);
        assert_eq!(analysis.has_vertical_shift, Some(true));
        assert!((0.0..=1.0).contains(&analysis.confidence));
        assert!(analysis.median_2d_dy.is_some());
        Ok(())
    }

    #[test]
    fn wrong_direction_tile_estimates_vote_as_zero() -> Result<(), Box<dyn Error>> {
        let reference = row_patterned_image(256, 192)?;
        let downward = translate_image(&reference, 0, 12)?;
        let upward = translate_image(&reference, 0, -10)?;

        let down = estimate_vertical_profile_translation(&reference, &downward)?.unwrap();
        let up = estimate_vertical_profile_translation(&reference, &upward)?.unwrap();
        assert!((down.dy - 12.0).abs() < 1.5);
        assert!((up.dy + 10.0).abs() < 1.5);
        assert_eq!(
            direction_adjusted_dy(down.dy, ExpectedVerticalDirection::Up),
            0.0
        );
        assert_eq!(
            direction_adjusted_dy(up.dy, ExpectedVerticalDirection::Up),
            up.dy
        );
        assert_eq!(
            direction_adjusted_dy(up.dy, ExpectedVerticalDirection::Down),
            0.0
        );
        assert_eq!(
            direction_adjusted_dy(down.dy, ExpectedVerticalDirection::Down),
            down.dy
        );
        assert_eq!(
            estimate_vote_weight(
                direction_adjusted_dy(down.dy, ExpectedVerticalDirection::Up),
                1.0
            ),
            NEAR_ZERO_DY_ESTIMATE_WEIGHT
        );

        let analysis =
            analyze_grayscale_frames(&reference, &downward, ExpectedVerticalDirection::Up)?;
        assert_eq!(analysis.dy, Some(0.0));
        assert!(analysis
            .tiles
            .iter()
            .filter_map(|tile| tile.profile_dy)
            .any(|dy| dy >= MIN_MEANINGFUL_VERTICAL_SHIFT_PX));
        assert!(analysis
            .tiles
            .iter()
            .filter(|tile| tile
                .profile_dy
                .is_some_and(|dy| dy >= MIN_MEANINGFUL_VERTICAL_SHIFT_PX))
            .all(|tile| tile.dy_vote == Some(0.0)));
        Ok(())
    }

    #[test]
    fn flat_profile_is_unavailable() -> Result<(), Box<dyn Error>> {
        let flat = Mat::new_rows_cols_with_default(64, 64, core::CV_8UC1, Scalar::all(80.0))?;
        assert!(row_mean_profile(&flat)?.is_none());
        assert!(estimate_vertical_profile_translation(&flat, &flat)?.is_none());
        Ok(())
    }

    #[test]
    fn high_dx_is_softly_downweighted_not_rejected() {
        let cutoff = 128.0 * MAX_HORIZONTAL_DX_FRACTION;
        assert_eq!(horizontal_motion_weight(0.0, 128), 1.0);
        assert!((horizontal_motion_weight(cutoff, 128) - DX_WEIGHT_FLOOR).abs() < 1e-12);
        assert!((horizontal_motion_weight(cutoff * 4.0, 128) - DX_WEIGHT_FLOOR).abs() < 1e-12);
        assert_eq!(horizontal_motion_weight(f64::NAN, 128), DX_WEIGHT_FLOOR);
    }

    #[test]
    fn response_weight_is_linear_below_full_weight_response() {
        assert_eq!(profile_response_weight(PROFILE_FULL_WEIGHT_RESPONSE), 1.0);
        assert_eq!(profile_response_weight(0.95), 1.0);
        assert!((profile_response_weight(PROFILE_FULL_WEIGHT_RESPONSE / 2.0) - 0.5).abs() < 1e-12);
        assert_eq!(profile_response_weight(0.0), 0.0);
        assert_eq!(profile_response_weight(-0.2), 0.0);
    }

    #[test]
    fn spatial_weights_favor_sides_and_reduce_bottom_influence() {
        let side_top = tile_location_weight(0, 0, 128, 512, 3);
        let center_top = tile_location_weight(192, 0, 128, 512, 3);
        let side_middle = tile_location_weight(0, 1, 128, 512, 3);
        let center_middle = tile_location_weight(192, 1, 128, 512, 3);
        let side_bottom = tile_location_weight(0, 2, 128, 512, 3);
        let center_bottom = tile_location_weight(192, 2, 128, 512, 3);
        assert_eq!(side_top, SIDE_REGION_WEIGHT * TOP_TILE_WEIGHT);
        assert_eq!(center_top, CENTER_REGION_WEIGHT * TOP_TILE_WEIGHT);
        assert_eq!(side_middle, SIDE_REGION_WEIGHT * MIDDLE_TILE_WEIGHT);
        assert_eq!(center_middle, CENTER_REGION_WEIGHT * MIDDLE_TILE_WEIGHT);
        assert_eq!(side_bottom, SIDE_REGION_WEIGHT * BOTTOM_TILE_WEIGHT);
        assert_eq!(center_bottom, CENTER_REGION_WEIGHT * BOTTOM_TILE_WEIGHT);
    }

    #[test]
    fn weighted_median_is_robust_to_parallax_magnitude_spread() {
        let mut tiles = vec![
            test_tile(0, 0, 0, 0, 128, 64, 1024, 3, 0.0, Some(12.0), 0.95),
            test_tile(0, 1, 600, 0, 128, 64, 1024, 3, 0.0, Some(20.0), 0.95),
            test_tile(0, 2, 800, 0, 128, 64, 1024, 3, 0.0, Some(35.0), 0.95),
        ];
        let summary = summarize_tiles(&mut tiles, 128, 64);
        assert_eq!(summary.dy, Some(20.0));
        assert_eq!(summary.has_vertical_shift, Some(true));
        assert_eq!(summary.supporting_tiles, 3);
        assert!(summary.confidence > 0.8);
    }

    #[test]
    fn near_zero_votes_reduce_confidence_without_dragging_dy_to_zero() {
        let mut neutral = test_tile(0, 0, 0, 0, 128, 64, 1024, 3, 0.0, Some(0.0), 0.95);
        let mut moving = test_tile(0, 1, 800, 0, 128, 64, 1024, 3, 0.0, Some(12.0), 0.95);

        neutral.weight = 1.0;
        neutral.dy_estimate_weight = estimate_vote_weight(0.0, neutral.weight);
        moving.weight = 0.75;
        moving.dy_estimate_weight = moving.weight;

        let mut tiles = vec![neutral, moving];
        let summary = summarize_tiles(&mut tiles, 128, 64);

        assert_eq!(summary.dy, Some(12.0));
        assert_eq!(summary.has_vertical_shift, Some(true));
        assert_eq!(summary.supporting_tiles, 1);
        assert!(summary.confidence > 0.0 && summary.confidence < 0.5);
    }

    #[test]
    fn confident_near_zero_result_is_not_reported_as_shift() {
        let mut tiles = vec![
            test_tile(0, 0, 0, 0, 128, 64, 512, 3, 0.0, Some(0.5), 0.95),
            test_tile(0, 2, 128, 0, 128, 64, 512, 3, 0.0, Some(-1.0), 0.95),
            test_tile(0, 4, 256, 0, 128, 64, 512, 3, 0.0, Some(2.0), 0.95),
        ];
        let summary = summarize_tiles(&mut tiles, 128, 64);
        assert!(summary.dy.unwrap().abs() < MIN_MEANINGFUL_VERTICAL_SHIFT_PX);
        assert_eq!(summary.has_vertical_shift, Some(false));
        assert_eq!(summary.supporting_tiles, 3);
        assert!(summary.confidence > 0.8);
    }

    #[test]
    fn one_usable_tile_produces_low_nonzero_confidence() {
        let tile_width = 128;
        let tile_height = 240;
        let x_starts = [0, 64, 128, 192, 256, 320, 384];
        let y_starts = [0, 120, 240];
        let mut tiles = Vec::new();
        for (row, y) in y_starts.into_iter().enumerate() {
            for (column, x) in x_starts.into_iter().enumerate() {
                let profile_dy = (row == 0 && column == 0).then_some(18.0);
                tiles.push(test_tile(
                    row,
                    column,
                    x,
                    y,
                    tile_width,
                    tile_height,
                    512,
                    3,
                    0.0,
                    profile_dy,
                    0.95,
                ));
            }
        }
        let summary = summarize_tiles(&mut tiles, tile_width, tile_height);
        assert_eq!(summary.dy, Some(18.0));
        assert_eq!(summary.supporting_tiles, 1);
        assert!(summary.confidence > 0.0);
        assert!(summary.confidence < 0.25);
    }

    #[test]
    fn overlapping_duplicate_measurements_do_not_inflate_confidence() {
        let mut single = vec![test_tile(
            0,
            0,
            0,
            0,
            128,
            64,
            512,
            1,
            0.0,
            Some(18.0),
            0.95,
        )];
        let single_summary = summarize_tiles(&mut single, 128, 64);

        let mut duplicates = vec![
            test_tile(0, 0, 0, 0, 128, 64, 512, 1, 0.0, Some(18.0), 0.95),
            test_tile(0, 1, 0, 0, 128, 64, 512, 1, 0.0, Some(18.0), 0.95),
        ];
        let duplicate_summary = summarize_tiles(&mut duplicates, 128, 64);

        assert_eq!(single_summary.dy, duplicate_summary.dy);
        assert!((single_summary.confidence - duplicate_summary.confidence).abs() < 1e-12);
        assert!(duplicates
            .iter()
            .all(|tile| (tile.overlap_confidence_weight - 0.5).abs() < 1e-12));
    }

    #[test]
    fn no_usable_profiles_returns_unavailable_and_zero_confidence() {
        let mut tiles = vec![
            test_tile(0, 0, 0, 0, 128, 64, 512, 1, 0.0, None, 0.0),
            test_tile(0, 2, 128, 0, 128, 64, 512, 1, 0.0, None, 0.0),
        ];
        let summary = summarize_tiles(&mut tiles, 128, 64);
        assert_eq!(summary.dy, None);
        assert_eq!(summary.has_vertical_shift, None);
        assert_eq!(summary.confidence, 0.0);
        assert_eq!(summary.supporting_tiles, 0);
    }

    #[test]
    fn rejects_images_with_different_dimensions() -> Result<(), Box<dyn Error>> {
        let reference = Mat::new_rows_cols_with_default(32, 32, core::CV_8UC1, Scalar::all(0.0))?;
        let comparison = Mat::new_rows_cols_with_default(32, 31, core::CV_8UC1, Scalar::all(0.0))?;
        assert!(estimate_tile_translations(
            &reference,
            &comparison,
            ExpectedVerticalDirection::Down
        )
        .is_err());
        Ok(())
    }
}
