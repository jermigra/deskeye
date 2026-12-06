//! Input frame normalization for motion tracking.

use opencv::{
    core::{self, Mat, Size},
    imgproc,
    prelude::MatTraitConst,
};

const TRACK_WIDTH: i32 = 320;

pub(super) fn prepare_frame(frame: &Mat) -> opencv::Result<Mat> {
    if frame.empty() {
        return Err(opencv::Error::new(core::StsBadArg, "motion frame is empty"));
    }
    let mut gray = Mat::default();
    match frame.channels() {
        1 => frame.copy_to(&mut gray)?,
        // Default arguments work with both OpenCV 4.6 and newer AlgorithmHint APIs.
        3 => imgproc::cvt_color_def(frame, &mut gray, imgproc::COLOR_BGR2GRAY)?,
        4 => imgproc::cvt_color_def(frame, &mut gray, imgproc::COLOR_BGRA2GRAY)?,
        channels => {
            return Err(opencv::Error::new(
                core::StsBadArg,
                format!("unsupported motion frame with {channels} channels"),
            ));
        }
    }
    let width = TRACK_WIDTH.min(gray.cols());
    let height = ((f64::from(gray.rows()) * f64::from(width) / f64::from(gray.cols())).round()
        as i32)
        .max(2);
    if width == gray.cols() && height == gray.rows() {
        return Ok(gray);
    }
    let mut resized = Mat::default();
    imgproc::resize(
        &gray,
        &mut resized,
        Size::new(width, height),
        0.0,
        0.0,
        imgproc::INTER_AREA,
    )?;
    Ok(resized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use opencv::core::Scalar;

    #[test]
    fn prepare_frame_converts_bgr_and_bgra_to_gray() -> opencv::Result<()> {
        for image_type in [core::CV_8UC3, core::CV_8UC4] {
            let frame = Mat::new_rows_cols_with_default(
                2,
                3,
                image_type,
                Scalar::new(0.0, 0.0, 255.0, 127.0),
            )?;
            let gray = prepare_frame(&frame)?;
            assert_eq!(gray.typ(), core::CV_8UC1);
            assert_eq!(gray.size()?, frame.size()?);
            assert_eq!(*gray.at_2d::<u8>(0, 0)?, 76);
        }
        Ok(())
    }
}
