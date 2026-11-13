# Image fixtures

## Public fixtures

`public/sitting_bg_only.jpg` and `public/standing_bg_only.jpg` are the project's
desk-background samples at the two reference positions. The session tests use
them to check transitions in both directions without requiring a camera.

These two images are included in Git and are sufficient for the fixture-based
tests and a single `compare` example. They are not a complete evaluation dataset:
`dy-report` requires at least two images per position.

## Local fixtures

Keep personal captures and larger evaluation collections in `local/`, which is
ignored by Git. Use sitting/standing filename labels as described in the main
README. Never rely on local fixtures for the default test suite. To evaluate
labeled frames, use the standalone `dy-report` command documented in the main
README.

Before adding public images, review visible personal information and embedded
metadata, confirm redistribution rights, and document their provenance and any
separate licensing requirements.
