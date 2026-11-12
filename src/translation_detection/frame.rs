use std::{error::Error, io, path::Path};

use opencv::{
    core::{AlgorithmHint, Mat},
    imgcodecs, imgproc,
    prelude::MatTraitConst,
};

/// An image prepared for translation analysis. Pixel representation is private.
pub struct PreparedFrame {
    grayscale: Mat,
}

impl PreparedFrame {
    pub fn width(&self) -> opencv::Result<i32> {
        Ok(self.grayscale.cols())
    }

    pub fn height(&self) -> opencv::Result<i32> {
        Ok(self.grayscale.rows())
    }

    pub fn from_mat(image: &Mat) -> Result<Self, Box<dyn Error>> {
        if image.empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "image is empty").into());
        }

        let mut grayscale = Mat::default();
        match image.channels() {
            1 => image.copy_to(&mut grayscale)?,
            3 => imgproc::cvt_color(
                image,
                &mut grayscale,
                imgproc::COLOR_BGR2GRAY,
                0,
                AlgorithmHint::ALGO_HINT_DEFAULT,
            )?,
            4 => imgproc::cvt_color(
                image,
                &mut grayscale,
                imgproc::COLOR_BGRA2GRAY,
                0,
                AlgorithmHint::ALGO_HINT_DEFAULT,
            )?,
            channels => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unsupported image with {channels} color channels"),
                )
                .into())
            }
        }
        Ok(Self { grayscale })
    }

    pub fn load(path: &Path) -> Result<Self, Box<dyn Error>> {
        let color_image = imgcodecs::imread(&path.to_string_lossy(), imgcodecs::IMREAD_COLOR)?;
        if color_image.empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("could not read an image from '{}'", path.display()),
            )
            .into());
        }
        Self::from_mat(&color_image)
    }

    pub(super) fn grayscale(&self) -> &Mat {
        &self.grayscale
    }
}
