# Fixtures

## Public fixtures

`public/sitting_bg_only.jpg` and `public/standing_bg_only.jpg` are retained
desk-background samples at sitting and standing positions. The current unit tests
use synthetic frames rather than these images; they do not require a camera or
local recordings.

## Local fixtures

Keep personal captures and larger evaluation collections in `local/`, which is
ignored by Git. Never rely on local fixtures for the default test suite. To replay
a complete recording through DeskEye's detection pipeline, use `deskeye-replay`
as documented in the main README; scenarios can name expected transition
positions and time windows in a TOML sidecar. Video recordings and generated
report directories should stay in `local/`.

Before adding public images, review visible personal information and embedded
metadata, confirm redistribution rights, and document their provenance and any
separate licensing requirements.
