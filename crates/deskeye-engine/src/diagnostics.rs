//! Read-only measurements produced while the engine analyzes a frame pair.

use crate::VerticalPixelDirection;

#[derive(Debug, Clone, PartialEq)]
pub struct AnalysisDiagnostics {
    pub expected_direction: VerticalPixelDirection,
    pub tiles: Vec<TileDiagnostic>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TileDiagnostic {
    pub bounds: TileBounds,
    pub phase: PhaseMeasurement,
    pub profile: Option<ProfileMeasurement>,
    pub profile_strips: Vec<ProfileStripMeasurement>,
    pub vote: VoteMeasurement,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TileBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhaseMeasurement {
    pub dx: f64,
    pub dy: f64,
    pub response: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileMeasurement {
    pub dy: f64,
    pub response: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfileStripMeasurement {
    pub bounds: TileBounds,
    pub profile: Option<ProfileMeasurement>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoteMeasurement {
    pub dy: Option<f64>,
    pub location_weight: f64,
    pub horizontal_motion_weight: f64,
    pub profile_match_weight: f64,
    pub evidence_weight: f64,
    pub near_zero_weight: f64,
    pub estimate_weight: f64,
}
