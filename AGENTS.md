# Agent instructions

Build the workspace with Nix:

```sh
nix develop -c cargo build --locked --workspace
```

At the end of each task, before opening a pull request, verify that `README.md` is up to date. Only remove or revise obsolete information or update it to reflect actual changes; do not add sections or substantial new content unless the user asks.
