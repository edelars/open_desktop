# GitHub Actions CI

The workflow in [`.github/workflows/ci.yml`](../../.github/workflows/ci.yml) checks pull requests targeting `main`. It also supports a manual `workflow_dispatch`; select `main` in GitHub's branch selector. The dispatch event does not provide a branch filter, so each job has a condition that skips work unless a manual run targets `main`.

The workflow uses standard GitHub-hosted runners. GitHub currently lists standard hosted runner use as free and unlimited for public repositories, including the `ubuntu-latest` and ARM64 `macos-15` labels. This does not apply to private repositories or larger runners. See the [runner selection documentation](https://docs.github.com/en/actions/how-tos/write-workflows/choose-where-workflows-run/choose-the-runner-for-a-job).

## Checks

- **Rust checks (`ubuntu-latest`)** — formatting, workspace all-target check and tests, project layout, and Python unit suites in `tools/build`, `tools/bench`, and `tests/cpu`.
- **Firmware checks (`ubuntu-latest`)** — firmware formatting and host tests, then a firmware image build embedding the UEFI test applications.
- **Windows agent cross-build (`ubuntu-latest`)** — builds the Windows guest agent with MinGW-w64.
- **macOS app checks (`macos-15`, ARM64)** — Rust workspace tests on native ARM64, debug and release `od-host` libraries, and Swift package build and tests.

The jobs do not boot a guest OS, run interactive UI acceptance, or verify real Windows installation. Those checks require dedicated host or guest environments described by the project test plans.

## Required pull request checks

Workflow files cannot enable repository branch protection. In repository Settings, add these four job names as required status checks for the `main` branch ruleset:

- `Rust checks`
- `Firmware checks`
- `Windows agent cross-build`
- `macOS app checks`

Without that repository setting, GitHub Actions reports failures but does not prevent merging. Manual dispatch runs the same checks only when `main` is selected.
