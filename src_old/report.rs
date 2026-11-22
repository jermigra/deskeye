use std::{error::Error, fmt::Write as FmtWrite, fs, io, path::Path};

use deskeye_engine::{Analysis, Analyzed, diagnostics::TileBounds};
use opencv::{
    core::{self, Mat, Vector},
    imgcodecs,
    prelude::{MatTraitConst, VectorToVec},
};

pub fn write_html_report(
    analysis: &Analysis<Analyzed>,
    reference_path: &Path,
    comparison_path: &Path,
    output_path: &Path,
) -> Result<(), Box<dyn Error>> {
    let reference = load_grayscale(reference_path)?;
    let comparison = load_grayscale(comparison_path)?;
    let html = render_html(
        &reference,
        &comparison,
        reference_path.display().to_string().as_str(),
        comparison_path.display().to_string().as_str(),
        analysis,
    )?;
    if let Some(parent) = output_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(output_path, html)?;
    Ok(())
}

fn load_grayscale(path: &Path) -> Result<Mat, Box<dyn Error>> {
    let image = imgcodecs::imread(&path.to_string_lossy(), imgcodecs::IMREAD_GRAYSCALE)?;
    if image.empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("could not read report image '{}'", path.display()),
        )
        .into());
    }
    Ok(image)
}

fn render_html(
    reference: &Mat,
    comparison: &Mat,
    reference_label: &str,
    comparison_label: &str,
    analysis: &Analysis<Analyzed>,
) -> Result<String, Box<dyn Error>> {
    let diagnostics = analysis.diagnostics();
    let tiles = &diagnostics.tiles;
    let reference_grid = tile_grid(reference, tiles, "Reference image with tile boundaries")?;
    let comparison_grid = tile_grid(comparison, tiles, "Comparison image with tile boundaries")?;
    let total_weight: f64 = tiles.iter().map(|tile| tile.vote.estimate_weight).sum();
    let estimate = analysis.estimate();
    let shift_threshold = estimate.minimum_meaningful_shift_px();
    let shift_threshold = if shift_threshold.fract() == 0.0 {
        format!("{shift_threshold:.0}")
    } else {
        shift_threshold.to_string()
    };
    let mut html = String::with_capacity(32_768);
    html.push_str(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <title>DeskEye pair diagnostics</title><style>\
         body{font:14px system-ui,sans-serif;margin:1.25rem;color:#202124}h1,h2{margin:.8em 0 .4em}summary{cursor:pointer}table{border-collapse:collapse;width:100%;margin:1rem 0}th,td{border:1px solid #bbb;padding:.35rem .5rem;text-align:left;vertical-align:top}th{background:#f2f4f7;position:sticky;top:0}td.num{text-align:right;font-variant-numeric:tabular-nums}.images{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:1rem}.tile-map{position:relative}.tile-map img{display:block;width:100%;height:auto;border:1px solid #aaa}.tile-map svg{position:absolute;inset:0;width:100%;height:100%;overflow:visible}.tile-boundary{fill:transparent;stroke:#fff;stroke-width:2;opacity:0;vector-effect:non-scaling-stroke;pointer-events:all}.tile-boundary:focus{outline:none;opacity:1;stroke:#00a4ff}.tile-region:hover .tile-boundary{opacity:1}.tile-marker{fill:#202124;stroke:#fff;stroke-width:2;vector-effect:non-scaling-stroke}.tile-number{fill:#fff;font:bold 14px system-ui,sans-serif;text-anchor:middle;dominant-baseline:central;pointer-events:none}.crop{display:flex;gap:.5rem;flex-wrap:wrap}.crop img{width:min(240px,45vw);height:auto;border:1px solid #aaa}.muted{color:#62676d}.badge{padding:.2rem .45rem;background:#edf2ff;border-radius:.25rem}details{margin:.2rem 0}code{overflow-wrap:anywhere}</style></head><body>\
         <h1>DeskEye pair diagnostics</h1>",
    );
    write!(
        html,
        "<p><b>Reference:</b> <code>{}</code><br><b>Comparison:</b> <code>{}</code><br>\
         <b>Expected direction:</b> {:?}</p><p><span class=\"badge\">dy: {}</span>\
         <span class=\"badge\">confidence: {:.3}</span>\
         <span class=\"badge\">meaningful shift: {}</span>\
         <span class=\"badge\">meaningful-shift threshold: {} px</span></p>\
         <p class=\"muted\">Confidence is a relative score, not a probability. Tile windows overlap; their weights are correlated evidence, not independent votes.</p>",
        escape_html(reference_label),
        escape_html(comparison_label),
        diagnostics.expected_direction,
        format_option(estimate.dy, 3),
        estimate.confidence,
        estimate
            .has_vertical_shift()
            .map(|value| value.to_string())
            .unwrap_or_else(|| "unavailable".to_owned()),
        shift_threshold,
    )?;

    write!(
        html,
        "<h2>Tile grid</h2><p class=\"muted\">{} overlapping tiles per image. Numbered markers identify tiles; hover over or focus a marker to show its boundary.</p><div class=\"images\"><div><p>Reference</p>{}</div><div><p>Comparison</p>{}</div></div>",
        tiles.len(),
        reference_grid,
        comparison_grid,
    )?;
    html.push_str(
        "<h2>Engine tile diagnostics</h2><p>Measurements and vote weights are exposed by the engine from the analysis that produced the estimate.</p><div style=\"overflow:auto\"><table><thead><tr><th>Tile</th><th>Bounds x,y,w,h</th><th>Profile dy / response</th><th>Adjusted vote dy</th><th>Phase dx / dy / response</th><th>Location</th><th>Horizontal</th><th>Profile match</th><th>Near-zero</th><th>Evidence weight</th><th>Estimate weight</th><th>Influence</th><th>Profile strips</th></tr></thead><tbody>",
    );

    for (index, tile) in tiles.iter().enumerate() {
        let bounds = tile.bounds;
        let influence = if total_weight > 0.0 {
            100.0 * tile.vote.estimate_weight / total_weight
        } else {
            0.0
        };
        write!(
            html,
            "<tr><td>{}</td><td>{},{},{},{}</td><td class=\"num\">{} / {}</td><td class=\"num\">{}</td><td class=\"num\">{:.2} / {:.2} / {:.3}</td><td class=\"num\">{:.4}</td><td class=\"num\">{:.4}</td><td class=\"num\">{:.4}</td><td class=\"num\">{:.3}</td><td class=\"num\">{:.5}</td><td class=\"num\">{:.5}</td><td class=\"num\">{:.1}%</td><td>{} strip(s)</td></tr>",
            index,
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            tile.profile
                .map(|profile| format_option(Some(profile.dy), 3))
                .unwrap_or_else(|| "n/a".to_owned()),
            tile.profile
                .map(|profile| format_option(Some(profile.response), 4))
                .unwrap_or_else(|| "n/a".to_owned()),
            format_option(tile.vote.dy, 3),
            tile.phase.dx,
            tile.phase.dy,
            tile.phase.response,
            tile.vote.location_weight,
            tile.vote.horizontal_motion_weight,
            tile.vote.profile_match_weight,
            tile.vote.near_zero_weight,
            tile.vote.evidence_weight,
            tile.vote.estimate_weight,
            influence,
            tile.profile_strips.len(),
        )?;
        for (strip_index, strip) in tile.profile_strips.iter().enumerate() {
            let strip_bounds = strip.bounds;
            let reference_crop = crop(reference, strip_bounds)?;
            let comparison_crop = crop(comparison, strip_bounds)?;
            let reference_uri = encode_jpeg(&reference_crop)?;
            let comparison_uri = encode_jpeg(&comparison_crop)?;
            write!(
                html,
                "<tr><td colspan=\"13\"><details><summary>Tile {} strip {} — bounds {},{},{},{}; profile dy {}; response {}</summary><div class=\"crop\"><figure><img alt=\"Reference profile strip\" src=\"data:image/jpeg;base64,{}\"><figcaption>reference</figcaption></figure><figure><img alt=\"Comparison profile strip\" src=\"data:image/jpeg;base64,{}\"><figcaption>comparison</figcaption></figure></div></details></td></tr>",
                index,
                strip_index,
                strip_bounds.x,
                strip_bounds.y,
                strip_bounds.width,
                strip_bounds.height,
                strip
                    .profile
                    .map(|profile| format_option(Some(profile.dy), 3))
                    .unwrap_or_else(|| "n/a".to_owned()),
                strip
                    .profile
                    .map(|profile| format_option(Some(profile.response), 4))
                    .unwrap_or_else(|| "n/a".to_owned()),
                reference_uri,
                comparison_uri,
            )?;
        }
    }
    html.push_str("</tbody></table></div></body></html>\n");
    Ok(html)
}

fn tile_grid(
    image: &Mat,
    tiles: &[deskeye_engine::diagnostics::TileDiagnostic],
    alt: &str,
) -> Result<String, Box<dyn Error>> {
    let image_uri = encode_jpeg(image)?;
    let mut html = String::new();
    write!(
        html,
        "<div class=\"tile-map\"><img alt=\"{}\" src=\"data:image/jpeg;base64,{}\"><svg viewBox=\"0 0 {} {}\" preserveAspectRatio=\"none\" role=\"group\" aria-label=\"Numbered tile boundaries\">",
        escape_html(alt),
        image_uri,
        image.cols(),
        image.rows()
    )?;
    for (index, tile) in tiles.iter().enumerate() {
        let bounds = tile.bounds;
        let center_x = bounds.x + bounds.width / 2;
        let center_y = bounds.y + bounds.height / 2;
        write!(
            html,
            "<g class=\"tile-region\"><rect class=\"tile-boundary\" x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" tabindex=\"0\" aria-label=\"Tile {} boundary\"/><circle class=\"tile-marker\" cx=\"{}\" cy=\"{}\" r=\"13\"/><text class=\"tile-number\" x=\"{}\" y=\"{}\">{}</text></g>",
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            index,
            center_x,
            center_y,
            center_x,
            center_y,
            index,
        )?;
    }
    html.push_str("</svg></div>");
    Ok(html)
}

fn crop(image: &Mat, bounds: TileBounds) -> opencv::Result<Mat> {
    Mat::roi(
        image,
        core::Rect::new(bounds.x, bounds.y, bounds.width, bounds.height),
    )?
    .try_clone()
}

fn encode_jpeg(image: &Mat) -> Result<String, Box<dyn Error>> {
    let mut encoded = Vector::<u8>::new();
    let params = Vector::from_iter([imgcodecs::IMWRITE_JPEG_QUALITY, 82]);
    if !imgcodecs::imencode(".jpg", image, &mut encoded, &params)? {
        return Err(io::Error::other("OpenCV failed to encode a report image").into());
    }
    Ok(base64_encode(&encoded.to_vec()))
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = chunk.get(1).copied().map(u32::from).unwrap_or(0);
        let third = chunk.get(2).copied().map(u32::from).unwrap_or(0);
        let bits = (first << 16) | (second << 8) | third;
        encoded.push(TABLE[((bits >> 18) & 0x3f) as usize] as char);
        encoded.push(TABLE[((bits >> 12) & 0x3f) as usize] as char);
        encoded.push(if chunk.len() > 1 {
            TABLE[((bits >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            TABLE[(bits & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    encoded
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn format_option(value: Option<f64>, precision: usize) -> String {
    value
        .filter(|value| value.is_finite())
        .map(|value| format!("{value:.precision$}"))
        .unwrap_or_else(|| "n/a".to_owned())
}

#[cfg(test)]
mod tests {
    use super::{base64_encode, render_html};
    use deskeye_engine::{Analysis, ImagesLoaded, VerticalPixelDirection};
    use opencv::core;

    #[test]
    fn base64_encodes_padding_correctly() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
    }

    #[test]
    fn html_embeds_images_and_engine_diagnostics() -> Result<(), Box<dyn std::error::Error>> {
        let image =
            core::Mat::new_rows_cols_with_default(480, 640, core::CV_8UC1, core::Scalar::all(0.0))?;
        let analysis = Analysis::<ImagesLoaded>::from_mats(&image, &image)?
            .analyze(VerticalPixelDirection::Down)?;
        let html = render_html(&image, &image, "reference.jpg", "comparison.jpg", &analysis)?;

        assert!(html.contains("data:image/jpeg;base64,"));
        assert!(html.contains("Engine tile diagnostics"));
        assert!(html.contains("Tile 0 strip 0"));
        assert!(html.contains("meaningful-shift threshold: 3 px"));
        Ok(())
    }

    #[test]
    fn html_escapes_file_labels() -> Result<(), Box<dyn std::error::Error>> {
        let image =
            core::Mat::new_rows_cols_with_default(480, 640, core::CV_8UC1, core::Scalar::all(0.0))?;
        let analysis = Analysis::<ImagesLoaded>::from_mats(&image, &image)?
            .analyze(VerticalPixelDirection::Up)?;
        let html = render_html(&image, &image, "<ref&>", "comparison", &analysis)?;
        assert!(html.contains("&lt;ref&amp;&gt;"));
        Ok(())
    }
}
