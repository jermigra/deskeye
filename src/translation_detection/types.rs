#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpectedVerticalDirection {
    Down,
    Up,
}

pub const MIN_MEANINGFUL_VERTICAL_SHIFT_PX: f64 = 3.0;

#[derive(Debug, Clone)]
pub struct TileMeasurement {
    pub row: usize,
    pub column: usize,
    pub x: i32,
    pub y: i32,
    /// Horizontal shift from 2D phase correlation; used only to downweight the tile.
    pub dx: f64,
    /// Vertical shift from 2D phase correlation; diagnostic only.
    pub dy: f64,
    /// 2D phase-correlation response; diagnostic only.
    pub response: f64,
    /// Unmodified signed vertical-profile measurement.
    pub profile_dy: Option<f64>,
    /// Value used as this tile's vote after neutralizing estimates opposing the expected direction.
    pub dy_vote: Option<f64>,
    pub profile_response: Option<f64>,
    pub profile_strips: Vec<ProfileStripMeasurement>,
    pub location_weight: f64,
    pub dx_weight: f64,
    pub profile_response_weight: f64,
    /// Product of location, dx, and profile-response weights before neutral-vote discount.
    pub weight: f64,
    /// Weight used for the weighted-median estimate after reducing near-zero votes.
    pub dy_estimate_weight: f64,
    /// Overlap factor used to avoid inflating confidence with overlapping windows.
    pub overlap_confidence_weight: f64,
    pub supports_result: bool,
}

#[derive(Debug, Clone)]
pub struct ProfileStripMeasurement {
    pub index: usize,
    pub x: i32,
    pub width: i32,
    pub profile_dy: Option<f64>,
    pub profile_response: Option<f64>,
    pub response_weight: f64,
    pub estimate_weight: f64,
}

#[derive(Debug)]
pub struct FrameAnalysis {
    pub tile_width: i32,
    pub tile_height: i32,
    pub columns: usize,
    pub rows: usize,
    pub tiles: Vec<TileMeasurement>,
    /// Weighted-median vertical-profile estimate. `None` means no usable profile votes.
    pub dy: Option<f64>,
    /// `None` when `dy` is unavailable; otherwise uses the configured shift threshold.
    pub has_vertical_shift: Option<bool>,
    /// Relative reliability score in [0, 1], not a probability.
    pub confidence: f64,
    pub supporting_tiles: usize,
    pub support_weight: f64,
    pub potential_support_weight: f64,
    /// 2D phase-correlation values are retained for diagnostics only.
    pub median_2d_dy: Option<f64>,
    pub median_2d_response: Option<f64>,
    pub median_profile_response: Option<f64>,
}
