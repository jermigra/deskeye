# Vertical Translation Detection

This document describes the algorithm currently implemented in `src/translation_detection/`. It estimates the vertical motion of **image content** between two same-sized frames from a camera mounted on a sitting/standing desk. Positive `dy` means image content moved down; negative `dy` means it moved up. This is the image-motion sign, not the physical camera/desk-motion sign.

The result contains a direction-aware signed `dy` and a separate confidence score in `[0, 1]`. Each tile's raw signed measurement remains available; measurements opposing the required expected direction vote as zero in the result. Confidence is a relative reliability score, **not a calibrated probability**. It does not change the reported `dy` or the shift/no-shift decision. In the current code, a result is considered a meaningful shift when `abs(dy) >= 3 px`.

False shift reports are considered more costly than missed shifts for evaluation, but both false positives and missed sitting/standing transitions should be reported. This evaluation preference does not add a confidence cutoff to the runtime decision.

## Current workflow

`compare_frames` prepares both input images privately and calls `analyze_frames` with a required expected direction. Callers that reuse images can prepare them once as opaque `PreparedFrame` values. The analysis:

1. Requires matching image dimensions and rejects images too small to create tiles at least 2 pixels wide and high.
2. Divides each frame into overlapping rectangular tiles. The nominal tile layout is 4 columns by 2 rows, with a stride of half a tile. For a 512×480 frame this yields 7 columns by 3 rows (21 windows); the final start position is adjusted so the last tile reaches the image edge.
3. For each tile, computes:
   - A 2D phase-correlation estimate (`dx`, `dy`, response) using a Hanning window.
   - Up to four vertical-profile estimates. Each tile is split into horizontal strips; each strip is converted to a row-mean profile, normalized, and correlated across vertical shifts. Strip estimates are combined into a tile profile estimate.
4. Keeps each tile's raw signed profile estimate for diagnostics, then converts an estimate opposing the expected direction to a zero-valued vote. These effective votes feed the final weighted median. The 2D `dx` affects tile weight; 2D `dy` and 2D response are diagnostic only.
5. Computes a separate confidence score from weighted support, spatial coverage, overlap discounting, and a small magnitude-spread penalty.
6. Reports the profile-based result and confidence through tracing; debug and trace levels include tile and strip measurements.

There is no clustering stage, hard 2D-response cutoff, minimum number of supporting tiles, or tight magnitude-agreement requirement in the current implementation.

## Profile measurement

For each tile, the code splits its width into up to `PROFILE_STRIPS_PER_TILE` (currently four) strips. In each strip, it averages grayscale pixels across each row to form a one-dimensional profile. Profiles with fewer than two rows, no width, or effectively zero standard deviation are unavailable. Otherwise, each profile is z-score normalized independently.

The two profiles are compared using linear cross-correlation. At each candidate shift, the code computes normalized correlation over the rows that overlap, then multiplies the score by the overlap fraction:

```text
score = normalized_overlap_correlation × (overlap / profile_length)^1
```

Only shifts with at least half the profile rows overlapping are considered; the search range is at most half the profile height in either direction. Each tile is measured across both signs so an opposing estimate can be identified; callers must provide an expected direction (`ExpectedVerticalDirection::Down` or `Up`) for aggregation. An estimate opposing that direction becomes a zero-valued vote, while its raw signed value remains available for diagnostics. The best peak is refined by parabolic interpolation when neighboring candidates are available; the subpixel offset is clamped to ±0.5 px.

The reported `dy` convention is verified by tests that translate image content by known offsets. `dx` from 2D phase correlation does not constrain the profile search; it only changes that tile's weight afterward.

### Combining strips into a tile estimate

Each usable strip gets a response weight based on its profile response and an estimate weight based on that response weight. Strip estimates with `abs(dy) < 3 px` receive the configured near-zero estimate multiplier. The tile's raw profile `dy` is the weighted median of its usable strip shifts. The tile profile response is the median response of its usable strips. If there are no positive-weight strip votes, the tile has no profile estimate. Direction neutralization happens after this strip aggregation, at the tile-vote level.

The fraction of strips with a profile estimate also affects the tile's profile-response weight. Thus a tile with only partial strip coverage remains eligible, but receives less weight.

## Tile weights and final `dy`

Each tile's base weight is:

```text
tile_weight = location_weight × dx_weight × profile_response_weight
```

All factors are soft weights. A tile is not discarded solely because it has high `dx` or a weak positive profile response. A missing/flat profile or a profile response that produces zero weight can, however, leave it without an effective estimate vote.

### Location weight

The horizontal location is determined by the tile center. A tile whose normalized center is within ±0.10 of the image center (approximately the central 20% of the image width) gets the center multiplier; other tiles get the side multiplier. The row multiplier is:

| Tile row | Multiplier |
|---|---:|
| Top row | 1.0 |
| Middle row(s) | 0.20 |
| Bottom row | 0.025 |

The horizontal and vertical multipliers are multiplied together. The constant for the bottom multiplier is named `BOTTOM_TILE_RESPONSE_WEIGHT` in the source, but it is used as part of `location_weight` and therefore affects the tile's overall evidence weight, not just its profile response.

### Horizontal-motion weight

The code uses `abs(dx)` from 2D phase correlation as a soft penalty:

```text
cutoff = 0.04 × tile_width
dx_weight = clamp(1 - (1 - 0.03) × abs(dx) / cutoff, 0.03, 1)
```

At or above the cutoff the weight stays at the nonzero floor of 0.03. A non-finite `dx` also receives the floor.

### Profile-response weight

Profile response is a match-strength score, not a probability. For a finite response, the factor is:

```text
profile_response_weight = clamp(response / 0.55, 0, 1)
```

At the tile level this factor is additionally multiplied by the fraction of strips with usable profile estimates. The response itself is the normalized correlation adjusted for the overlap fraction; it is not a confidence percentage.

### Weighted-median estimate

The final `dy` is the weighted median of available effective tile votes (`dy_vote`), using each tile's base weight with the configured near-zero multiplier for votes inside ±3 px. Raw tile profile estimates opposing the required expected direction are converted to `0` before this vote is weighted. Correct-direction votes preserve subpixel values. The median is robust to outlying tile shifts and does not require similar magnitudes; perspective/parallax can cause background regions at different depths to move by different pixel amounts.

Tile-overlap discounting is **not** applied to this estimate. Overlapping tiles can contribute their measurements to the weighted median; overlap is handled only in confidence.

If no tile provides a usable positive-weight profile vote, `dy` is unavailable (`None`), `has_vertical_shift` is unavailable, and confidence is `0`.

## Shift decision and confidence

The shift decision uses `MIN_MEANINGFUL_VERTICAL_SHIFT_PX`, currently `3.0`:

```text
has_vertical_shift = abs(dy) >= 3 px
```

The threshold is applied to the final estimate, not to rewrite or clamp it. For example, a measured `dy` of 2 px is still returned as 2 px, with `has_vertical_shift = false`.

Tile support is determined separately:

- For a meaningful result, an effective tile vote supports it when it is at least 3 px in magnitude and has the same sign as the final `dy`. The magnitude does not need to match the final estimate closely.
- For a result below 3 px, a tile supports it when its effective vote is also within ±3 px of zero. This includes tiles whose raw estimate opposed the expected direction.

For each tile, the overlap-confidence factor is `1 / N`, where `N` is the number of tile rectangles that overlap it, including itself. This is a count-based discount, not an exact shared-area calculation.

The support ratio is computed as:

```text
support_weight = sum(tile_weight × overlap_factor for supporting tiles)
potential_support_weight = sum(location_weight × overlap_factor for all tiles)
support_ratio = clamp(support_weight / potential_support_weight, 0, 1)
```

The denominator includes tiles even when their profiles are missing or unreliable. Consequently, partial evidence and weak matches reduce confidence. A single usable tile is allowed to produce `dy`; it has no special minimum-support veto, and its confidence depends on how much potential spatial evidence the full tile layout contains.

The code then computes a weighted median absolute deviation of supporting tiles' effective votes from the final `dy`, using tile weights. Its penalty is capped at 10%:

```text
magnitude_spread_penalty = 0.10 × clamp(MAD / tile_height, 0, 1)
confidence = clamp(support_ratio × (1 - magnitude_spread_penalty), 0, 1)
```

This keeps magnitude spread's effect deliberately small. The raw `supporting_tiles` count is reported separately and is not overlap-adjusted; `support_weight` and `potential_support_weight` are the overlap-adjusted values used for confidence.

The analysis also reports unweighted medians of 2D `dy`, 2D response, and tile profile response for diagnostics. The 2D `dy` and response do not feed the final estimate, support, or confidence.

## Required expected direction

Every library and CLI comparison requires an expected image-motion direction. `deskeye compare` requires `--reference-position`; `dy-report` derives the direction from the reference frame's label. The mapping is:

| Reference state | Expected background image motion | Expected `dy` sign |
|---|---|---:|
| Sitting | Camera moves up as the desk rises | Positive |
| Standing | Camera moves down as the desk lowers | Negative |

The profile matcher measures signed shifts in both directions internally. Each tile's raw profile `dy` is retained, but an estimate with the wrong sign is converted to a zero-valued `dy_vote`. The ordinary near-zero estimate weight then applies. Same-position pairs also use the reference state's expected direction; opposite-sign tile evidence is neutral rather than treated as movement in the expected direction.

The pair and tile CSVs report the aggregate based on effective votes and retain the raw tile profile estimates. Pair-level expected-sign and opposite-sign tile-weight totals provide diagnostics for meaningful raw votes. The optional response-filtered CSV also uses effective votes. The old `--opposite-direction-weight` option and separate direction-prior estimate have been removed.

## Current implementation constants

| Setting in `src/translation_detection/` | Current value/behavior |
|---|---:|
| `BASE_TILE_COLUMNS`, `BASE_TILE_ROWS` | `4`, `2` |
| `TILE_STRIDE_DIVISOR` | `2` (half-tile stride) |
| `PROFILE_STRIPS_PER_TILE` | `4` maximum |
| `CENTER_REGION_HALF_WIDTH_FRACTION` | `0.10` (central 20% total width) |
| `SIDE_REGION_WEIGHT`, `CENTER_REGION_WEIGHT` | `1.0`, `0.25` |
| `TOP_TILE_WEIGHT`, `MIDDLE_TILE_WEIGHT` | `1.0`, `0.20` |
| `BOTTOM_TILE_RESPONSE_WEIGHT` | `0.025` (applied as location multiplier) |
| `MAX_HORIZONTAL_DX_FRACTION`, `DX_WEIGHT_FLOOR` | `0.04`, `0.03` |
| `PROFILE_FULL_WEIGHT_RESPONSE` | `0.55` |
| `MIN_NONZERO_VERTICAL_SHIFT_PX` | `3.0 px` |
| `NEAR_ZERO_DY_ESTIMATE_WEIGHT` | `0.4` |
| `MIN_MEANINGFUL_VERTICAL_SHIFT_PX` | `3.0 px` |
| `MAX_PROFILE_SHIFT_FRACTION` | `0.5` of profile height |
| `MIN_PROFILE_OVERLAP_FRACTION` | `0.5` |
| `PROFILE_OVERLAP_SCORE_EXPONENT` | `1.0` |
| `SUBPIXEL_OFFSET_LIMIT` | `0.5 px` |
| `MAX_MAGNITUDE_SPREAD_CONFIDENCE_PENALTY` | `0.10` |
| Profile flatness test | Standard deviation must be finite and greater than `f64::EPSILON` |
| 2D phase-correlation window | Hanning window |

The old settings for 2D-response rejection, hard profile-response rejection, tight `dy` clustering, spatially separated tile minimums, and minimum cluster support are not part of the current algorithm.

## Historical data and evaluation

The historical exploratory report cited during algorithm development used:

```text
target/release/dy-report --frames-dir tests/fixtures/frames/from_video/ \
  --response-percentile 20 --output dy-report.csv \
  --filtered-output dy-filtered-report.csv
```

That historical run contained 53 images (30 sitting, 23 standing) and 1,378 pairs. After removing byte-identical duplicates, the local `from_video/` collection contained 52 exact-unique images (30 sitting, 22 standing), which produce 1,326 exhaustive pairs; the local `full-set/` collection contained 335 images (192 sitting, 143 standing). These development collections and historical paths are not included in the repository. Images are reused across pairs, so pair-level counts are exploratory rather than independent statistical validation. The report's `--response-percentile 20` is an evaluation/report filter; it is not the runtime profile-response weighting rule described above.

The report recorded these median absolute shifts:

| Pair category | 2D estimate | Unconstrained profile estimate |
|---|---:|---:|
| Same position | `0.16 px` | `0.10 px` |
| Sitting → standing | `7.63 px` | `16.50 px` |

With the report's P20 response filter, profile medians were `0.07 px` for same-position pairs and `16.23 px` for sitting-to-standing pairs. These historical results motivated using profile `dy` as the primary measurement. They do not, by themselves, establish the accuracy of every current weighting and confidence choice. Evaluation should report both false shifts and missed transitions.

After adding direction-aware zero votes, `dy-report` was run on the local 52-frame `from_video/` set (30 sitting, 22 standing; 1,326 pairs) with `--response-percentile 20`. The same-position median `|dy|` was `0.00 px`; the sitting-to-standing median was `46.50 px`. The P20 filtered medians were `0.00 px` and `35.27 px`, respectively. At the 3 px threshold, this run reported 0 false shifts, 0 missed transitions, and 0 unavailable pairs. The pooled P20 response cutoff was `0.6818`, retaining 15,576 of 27,846 supporting tile estimates. These are exploratory pair-level results because frames and overlapping tiles are reused.
