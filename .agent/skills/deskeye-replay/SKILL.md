---
name: deskeye-replay
description: Use whenever checking DeskEye behavior, testing detection changes, investigating regressions, or experimenting with replay settings.
---

Run from the repository root:

```sh
cargo run --locked -p deskeye-replay -- \
  --scenario tests/fixtures/public/synthetic/medium-semi-close.toml \
  --output-dir tests/fixtures/local/report
```

Check the exit status and `summary.json`; report the evaluation, transitions,
and failures. Exit codes: 0 = completed, 1 = expectation mismatch, 2 = error.
This committed scenario is available in a fresh checkout; unevaluated runs are
not a pass.

When requested, vary `--processing-fps` (1–2, default 2),
`--minimum-motion-duration` (1–6 seconds, default 4),
`--stability-duration` (1–3 seconds, default 3), or `--source-fps` (FPS
override). Keep the baseline command unchanged and use a separate output
directory for experiments. Never adjust expectations just to make a check pass.

Replay tests detection, not the UI or live camera. Consult `--help` for other
supported options.
