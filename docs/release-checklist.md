# Code-only Windows release checklist

**Decision: the Windows ZIP passed the technical artifact audit on 3 December 2026. Hold public release.** The result applies only to the download identified below. Comparative simulator validation in [#18](https://github.com/riusson/msfs-downscale-tool/issues/18) and the owner's terms and publication decisions remain open.

## Final candidate: Windows x64 GUI v0.1.0

This is the [artifact](https://github.com/riusson/msfs-downscale-tool/actions/runs/46994048659/artifacts/15666417592) supplied for the tester's offline notices check. It is an unsigned test executable from PR #37, not a published release.

| Item | Observed value |
| --- | --- |
| Source | PR head `19bcfa09dddc92a9cbeb371f719de4dcb5940bad`; CI checked out `06f90adb6cb085ae15952c7e48a45048a9fcd0e5` (same Git tree) |
| Build | [Run 46994048659](https://github.com/riusson/msfs-downscale-tool/actions/runs/46994048659), attempt 1; Rust 1.100.1, `x86_64-pc-windows-msvc`, `--locked --release --features gui,bundled-texconv` |
| Actions artifact | `15666417592` · `msfs-downscale-gui-v0.1.0-windows-x64-06f90adb6cb0-1` |
| Downloaded ZIP | 3,619,084 bytes; SHA-256 `c74f272b0e9cf92bd244edb99c2e7bf4d7106bbc8812de8ad60f54e9a9300560` matched the Actions digest |
| ZIP entries, complete list | `msfs-downscale-gui-v0.1.0-windows-x64.exe` (10,071,552 bytes) and `msfs-downscale-gui-v0.1.0-windows-x64.exe.sha256` (109 bytes); both CRCs passed |
| Executable SHA-256 | `9c7f086f56ba9afd95ab0f1d1c3c94e04583a662ceb8c9d304f89bbc35b36181` matched the checksum file and the download recorded for the Windows test |

**Content and credentials:** Compared the ZIP, embed sites and [build job](https://github.com/riusson/msfs-downscale-tool/blob/06f90adb6cb085ae15952c7e48a45048a9fcd0e5/.github/workflows/ci.yml) against the [release boundaries](release-boundaries.md). The sparse checkout excluded `vendor/` and local outputs, disabled credential persistence, and uploaded only the EXE and checksum. No aircraft assets, configurations, sidecars, inventories, generated packs, logs or credentials were identified. The EXE had no KTX2 header. One DDS signature matched the [DDS writer's three header constants](../src/formats/dds.rs), followed by an unrelated string rather than a valid DDS pixel format. Scans for GitHub, GitLab and Slack tokens, AWS access-key IDs, private-key headers and credential-bearing URLs had no matches in ASCII or UTF-16LE. This is evidence about the reviewed inputs and detectable patterns, not proof against every possible secret.

**Other builds:** The [#13 smoke test](https://github.com/riusson/msfs-downscale-tool/issues/13#issuecomment-7361473311) used an older executable. The [later #37 run](https://github.com/riusson/msfs-downscale-tool/actions/runs/47001028760) also produced different bytes (EXE SHA-256 `bd0f8d352463c01b964783686eec5c5af226744473f382d7591cf4a71ef59389`) after a documentation-only change. Neither substitutes for this candidate. Re-audit any rebuilt, signed or repackaged download; a source archive or public repository is outside this ZIP audit.

To repeat the byte checks while the Actions artifact is retained, run in an empty scratch directory:

```sh
gh api repos/riusson/msfs-downscale-tool/actions/artifacts/15666417592/zip > candidate.zip
sha256sum candidate.zip
unzip -lv candidate.zip
unzip -p candidate.zip msfs-downscale-gui-v0.1.0-windows-x64.exe | sha256sum
unzip -p candidate.zip msfs-downscale-gui-v0.1.0-windows-x64.exe.sha256
```

## What notices must travel with the executable?

| Component | Review result | Verified in candidate |
| --- | --- | --- |
| Original project code | Owner chose [MIT](../LICENSE) for independently written code. | The complete project notice matched the EXE with Windows line endings. |
| Microsoft DirectXTex `may2026` | All seven downloaded packaging inputs matched their [SHA-256 pins](../scripts/package-windows.ps1). The converter pin also matched the [upstream release digest](https://github.com/microsoft/DirectXTex/releases/tag/may2026). | The embedded converter matched the pinned EXE byte-for-byte. The complete [Microsoft MIT notice](https://github.com/microsoft/DirectXTex/blob/may2026/LICENSE) matched the embedded document after line-ending normalization. The GUI imports `VCRUNTIME140.dll`; no runtime DLL or installer is in the ZIP. |
| Rust code and data | The [reviewed list](../scripts/windows-notices.tsv) contains 164 crate/version pairs, including build dependencies. | Regenerated the notices offline from the locked inputs and Rust 1.100.1. The entire document, including the standard-library report, matched inside the downloaded EXE (SHA-256 `f465202eb5fa98f3abdbd1c2cdb0f7b927d82b4e40f2e564bed98fab2d5b362f`). |
| Embedded fonts | Compared all four fonts from `epaint_default_fonts` 0.33.3 against the EXE. | All four matched byte-for-byte. The embedded document includes the Hack/Bitstream, Noto Emoji OFL, Ubuntu Font Licence and emoji-icon MIT notices and credits. |

To reproduce the dependency review at the candidate commit:

```sh
cargo tree --locked --target x86_64-pc-windows-msvc \
  --features gui,bundled-texconv -e normal --prefix none -f '{p} {l}' | sort -u
```

When updating dependencies, compare the tree (also run with `-e normal,build -f '{p}|{f}'`) to `scripts/windows-notices.tsv`, review changed source archives for copied code, notices and assets, and update the list and packaging pins. The generator rejects a changed crate/version set, feature digest, compiler version or missing selected file. Update `REVIEWED_FEATURES` only after reviewing the changed graph.

## Developer terms and communications

Public terms reviewed 3 December 2026: the [Fenix terms](https://fenixsim.com/assets/docs/2024-terms-and-conditions.pdf) §§6.4–6.8 limit use of the aircraft software to private, non-commercial use and restrict changing and distributing it. The [iniBuilds EULA](https://inibuilds.com/pages/eula) limits the licence to personal, non-profit use and restricts editing, modification and republication of product files. These terms concern what users may do with their licensed aircraft. A separate local output folder preserves the originals; it does not grant users additional rights.

The [owner's existing summary](release-boundaries.md) records that both developers refused redistribution of converted assets and that Fenix allowed personal-use downscaling. It records no equivalent personal-use clarification from iniBuilds. No approval to publish this tool has been established or is claimed. No requirement to notify either developer merely to publish independently written code was identified in the reviewed terms.

Before publication, the owner records whether the available terms suffice for the intended distribution and claims, whether to narrow aircraft-specific guidance, or whether a particular question needs clarification. If clarification is needed, obtain it privately and record only the conclusion, scope and date. Do not attach correspondence, addresses or installation details.

## What can we claim?

| Evidence | Scope |
| --- | --- |
| Technical and native Windows | All three CI jobs passed for the candidate, including native Windows conversion with synthetic inputs. The physical Windows test of these bytes covered the offline notices workflow. The separate #13 test covered preview, build and verify without a development toolchain on the earlier executable. |
| [A350 load and rollback](https://github.com/riusson/msfs-downscale-tool/issues/14#issuecomment-7330866572) | Tester confirmed base → 2K overlay → base for iniBuilds A350 **1.2.8**, MSFS 2024 **1.9.24.0**. Exact texture path was not recorded. Do not extend this observation to other versions, caps or all materials. |
| [Fenix load and rollback](https://github.com/riusson/msfs-downscale-tool/issues/16#issuecomment-7360151793) | Tester observed base → overlay → base and rougher cockpit lettering. Versions, cap and variant were not recorded; no version-specific support claim. |
| Visual quality and performance | #18 remains pending. Describe file sizes and estimated texture payload as such. No measured resident VRAM savings, guaranteed FPS improvement or universal compatibility claim. |

## Sign-off for the actual release

- [x] Candidate commit, target, features, CI run/attempt, artifact ID, filenames and hashes recorded above.
- [x] Actual ZIP and EXE hashes, all entries and the supplied Windows test artifact identity checked.
- [x] Build inputs, embed sites, packaged bytes and credential scan reviewed against the exclusions above.
- [x] Project, converter, Rust dependency and font notices verified in the download; no added runtime distribution.
- [x] **Standalone Windows notices check (tester report, 3 December 2026):** the tester confirmed the offline notices workflow worked on their PC. The check covered opening **Third-party notices** by keyboard, finding `Source Foundry` and `DirectXTex`, and returning to the existing preview. The [#37 artifact](https://github.com/riusson/msfs-downscale-tool/actions/runs/46994048659/artifacts/15666417592) supplied for this check contained an EXE with SHA-256 `9c7f086f56ba9afd95ab0f1d1c3c94e04583a662ceb8c9d304f89bbc35b36181` (verified against the download).
- [ ] Link native validation for those bytes, record the exact aircraft/simulator versions tested and review #18 results before making visual or performance claims. Keep untested combinations pending.
- [ ] Owner records the terms decision and reviews the proposed release text against the evidence. Only the owner authorizes publication of the identified bytes.
