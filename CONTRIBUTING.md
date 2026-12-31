# Contributing to VEGA

VEGA is an independent fork of [Zed](https://github.com/zed-industries/zed). Please don't report VEGA problems to Zed.

## Report a problem or suggest something

Open an [issue](https://github.com/mahbubur001/vega/issues). For a bug, add the VEGA version, your macOS version and the steps that lead to it.

If the same thing also happens in Zed itself, it is best fixed there: VEGA merges Zed's changes regularly.

## Send a change

- Open an issue first for anything larger than a small fix.
- Base your work on the `vega` branch and open the pull request against it.
- Keep each pull request about one thing. VEGA's own features belong in their own crates, with small changes to Zed's files, so that merging from Zed stays easy.
- Follow the Rust and GPUI guidelines in [`AGENTS.md`](AGENTS.md).
- Add tests, try the change in the running app, and attach a screenshot when it is visible.
- Run `cargo fmt --all`, `./script/clippy` and the tests of the crates you changed.

Build steps: [macOS](docs/src/development/macos.md), [Linux](docs/src/development/linux.md), [Windows](docs/src/development/windows.md). Plans and status: [`vega/ROADMAP.md`](vega/ROADMAP.md).

## Licence

Contributions are made under the licence of the crate they change: GPL-3.0-or-later, or Apache-2.0 where its `Cargo.toml` says so.
