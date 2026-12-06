---
name: deskeye-replay
description: Use whenever checking DeskEye behavior, testing detection changes, investigating regressions, or experimenting with replay settings.
---

Replay the detection algorithm without a live camera:

```sh
nix develop -c cargo run --locked -p deskeye-replay -- \
  --scenario tests/fixtures/public/synthetic/medium-semi-close.toml \
  --processing-fps 2 --output-dir tests/fixtures/local/replay-report
```

For a local video, use `--video PATH --initial-position sitting`; use
`--scenario PATH` when you have expected transitions to check. Review the exit
status and `summary.json` and don't change expectations just to make a check pass.
