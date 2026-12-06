//! Input frame normalization for motion tracking.

use opencv::{
    core::{self, AlgorithmHint, Mat, Size},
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
        3 => imgproc::cvt_color(
            frame,
            &mut gray,
            imgproc::COLOR_BGR2GRAY,
            0,
            AlgorithmHint::ALGO_HINT_DEFAULT,
        )?,
        4 => imgproc::cvt_color(
            frame,
            &mut gray,
            imgproc::COLOR_BGRA2GRAY,
            0,
            AlgorithmHint::ALGO_HINT_DEFAULT,
        )?,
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
