use std::{error::Error, io};

use opencv::{
    core::{self, Mat},
    imgproc,
    prelude::MatTraitConst,
};

#[derive(Clone, Copy)]
pub(super) struct Translation {
    pub(super) dx: f64,
    pub(super) dy: f64,
    pub(super) response: f64,
}

pub(super) fn estimate_translation(
    reference: &Mat,
    comparison: &Mat,
) -> Result<Translation, Box<dyn Error>> {
    if reference.size()? != comparison.size()? {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reference and comparison images must have the same dimensions",
        )
        .into());
    }

    let mut reference_float = Mat::default();
    reference.convert_to(&mut reference_float, core::CV_32F, 1.0, 0.0)?;

    let mut comparison_float = Mat::default();
    comparison.convert_to(&mut comparison_float, core::CV_32F, 1.0, 0.0)?;

    let mut window = Mat::default();
    imgproc::create_hanning_window(&mut window, reference_float.size()?, core::CV_32F)?;

    let mut response = 0.0;
    let shift =
        imgproc::phase_correlate(&reference_float, &comparison_float, &window, &mut response)?;

    Ok(Translation {
        dx: shift.x,
        dy: shift.y,
        response,
    })
}
