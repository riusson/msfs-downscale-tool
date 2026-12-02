---
description: Align the Windows packaging command and quick-start for issue 7
mode: subagent
---

Work from the in-progress bundled-texconv changes on `codex/7-pinned-converter`. Own `scripts/package-windows.ps1` and `docs/development.md`. Leave converter code and tests to the windows-converter agent.

Make the packaged executable path deterministic: build with `--target-dir target` from the repository root and print the resolved executable path after a successful build. Preserve the pinned converter and licence checks. In the Windows quick-start, run the packaging script first, then use its exact output path for preview, build and verify. Keep the plain Cargo development instructions distinct. Users of the packaged executable should not need a converter flag or runtime download of texconv.

Validate the documented PowerShell sequence from a clean checkout with a non-default `CARGO_TARGET_DIR`, using synthetic inputs. Confirm the printed file is the one invoked, `--help` contains the Microsoft notice, and a resize build succeeds without `--texconv` once the converter changes are integrated. Report which steps actually ran on Windows; do not publish an artifact or release.
