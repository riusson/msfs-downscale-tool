# Code-only Windows release checklist

## Windows x64 GUI 1.0.0, build 2

The application version remains **1.0.0**. The [build tag `v1.0.0+build.2`](https://github.com/riusson/msfs-downscale-tool/tree/v1.0.0%2Bbuild.2) identifies the exact checkout; the original `v1.0.0` tag was not moved.

| Build record | Value |
| --- | --- |
| Source | [`2f870fec73fd17215700af84c67b5bb9402db828`](https://github.com/riusson/msfs-downscale-tool/commit/2f870fec73fd17215700af84c67b5bb9402db828); Git tree `5c3124bb331cd85b77cb3902306901277cf5d156` |
| Windows build | [Run 47571069193, attempt 1, `windows-conversion`](https://github.com/riusson/msfs-downscale-tool/actions/runs/47571069193/job/145833770146); Rust 1.100.1, `x86_64-pc-windows-msvc`, locked release, `gui,bundled-texconv`, static CRT |
| ZIP | Original [Actions artifact 15954203407](https://github.com/riusson/msfs-downscale-tool/actions/runs/47571069193/artifacts/15954203407); its EXE and checksum are the standalone assets |

| Build 2 asset | Bytes | SHA-256 |
| --- | ---: | --- |
| `msfs-downscale-gui-v1.0.0-windows-x64.exe` | 12,465,664 | `e5d943b3d74cd2baddb183e712cf256ce4518061d6c8358c536706866e800129` |
| `msfs-downscale-gui-v1.0.0-windows-x64.exe.sha256` | 109 | `70ec084ada656e195476ffd8c0a293a51235875af4206f9080815acf57c0ba35` |
| `msfs-downscale-gui-v1.0.0-windows-x64.zip` | 4,539,473 | `798de40d60b0be3ac3fa7c2dd35063575d320c292dda0352292bb360fe0a02b6` |

**Artifact checks:** The downloaded ZIP matched the Actions digest, passed CRC checks and contained exactly the two standalone files. The checksum named and matched the EXE. The tagged job checked the embedded notices and Microsoft signatures on the four x64 runtime DLLs (14.44.35112). The converter bytes matched the DirectXTex `may2026` pin, and all four embedded DLL hashes matched the job log. The project licence and four font files matched the EXE. Checks for KTX2/DDS headers and common credential patterns found no matches; no aircraft files are packaging inputs.

**Test scope:** Windows packaged conversion tests passed with synthetic inputs. Local Linux formatting, Clippy and workspace tests passed. The two portable jobs and the Windows 11 collection job stopped before compilation: their sparse checkouts omitted the root `.gitignore` that Cargo needed to enumerate the package. The clean standard-user keyboard, overlay and replacement/restore checks in [#72](https://github.com/riusson/msfs-downscale-tool/issues/72) remain pending. No simulator result is claimed for this build.

**Public verification:** Downloaded all three files from the [immutable release](https://github.com/riusson/msfs-downscale-tool/releases/tag/v1.0.0%2Bbuild.2). Each matched the audited artifact bytes. `gh release verify 'v1.0.0+build.2'` confirmed GitHub's attestation for the commit and all three hashes above. The sparse-checkout failure is tracked in [#79](https://github.com/riusson/msfs-downscale-tool/issues/79).

**Fixes after build 2:** The source changes in [PR #80](https://github.com/riusson/msfs-downscale-tool/pull/80) protect sibling package folders during recovery of an interrupted standalone replacement and restore verification of older standalone common/expansion overlays. The build 2 download does not contain these fixes.

## Historical download: replacement under `v1.0.0`

GitHub hosted three replacement assets under the [original release](https://github.com/riusson/msfs-downscale-tool/releases/tag/v1.0.0) without a change to the source tag. The saved Windows build input `source.zip` had SHA-256 `c338775e637b3bad6b72e027991a2f8a17e25250ede95321ee48df107354d934`. Its complete list of 74 files and their bytes matched the build 2 source commit above. The Windows build's recorded EXE hash and retained EXE both matched the replacement download. Build 2 is a fresh build of that recovered source and has its own digest.

| Replacement asset | Bytes | SHA-256 |
| --- | ---: | --- |
| EXE | 12,598,272 | `7086685949a2fef479cc6a0524ab9536a6da2c9a2d1540bc6312c05d9e3cf0e1` |
| EXE checksum | 108 | `0fd6aa511fe744a2ff438cafccb9745957caaaab649038ae870ca8a56a8c5a42` |
| ZIP | 4,509,489 | `50f70852b370ad045610acd5f39e685b040e9c11b92cd556a267b20f037022ff` |

The replacement downloads matched GitHub's sizes and digests. Both ZIP entries passed CRC and matched the standalone files. The following earlier content audit applies only to the `be052b7c…` executable.

## Historical audit: earlier v1.0.0 Windows x64 GUI · 5 December 2026

The [owner-authorized release](https://github.com/riusson/msfs-downscale-tool/releases/tag/v1.0.0) is a portable Windows x64 application. It runs locally on the user's own MSFS 2024 add-ons and requires the x64 Microsoft Visual C++ runtime and an OpenGL 2.0+ driver. The download includes the converter and offline notices. No aircraft content, installer or separate CLI is distributed in the Windows ZIP.

- **Texture processing:** Preview one package or a collection at a 4K, 2K, 1K or 512 cap. For supported standalone DDS and KTX2 textures, the app reuses stored mips where possible and can resize or generate required mips with the bundled converter.
- **Output and rollback:** The default builds a separate, inactive overlay that can be verified before enabling it. The optional **Replace installed textures** workflow requires confirmation and a verified whole-package backup before it changes installed files; the app can restore from that backup.
- **Desktop:** Overview distinguishes ready and skipped add-ons, Textures lists planned changes per package, and Logs retains recent job output. A progress strip reports completed writes. The three-plane logo appears in the EXE and title bar.

### Identify the earlier download

The branded build supersedes earlier uploads under the same `v1.0.0` filenames. Identify it by SHA-256. The [tagged source](https://github.com/riusson/msfs-downscale-tool/commit/03971d732f5d0a8cb3d5ad445d2219603281f1e8) has the same Git tree as build commit `745ffa001e253608228a941bad2e67f4674dad68`. The [packaging script](https://github.com/riusson/msfs-downscale-tool/blob/745ffa001e253608228a941bad2e67f4674dad68/scripts/package-windows.ps1) ran with `-Gui` on the local Windows VM, using Rust `1.100.1`, target `x86_64-pc-windows-msvc`, a locked release build and features `gui,bundled-texconv`. There is no Actions run or artifact ID for this build.

| Published asset | Bytes | SHA-256 |
| --- | ---: | --- |
| `msfs-downscale-gui-v1.0.0-windows-x64.exe` | 11,523,072 | `be052b7c45d4684dc06d5b14aeaa71182d8b00fad19f74456ebc66d3325a429f` |
| `msfs-downscale-gui-v1.0.0-windows-x64.exe.sha256` | 108 | `824f1c9c426dd4bb0c9d76a857b3953599c73ca0692cecda08a82c867d4787c9` |
| `msfs-downscale-gui-v1.0.0-windows-x64.zip` | 4,063,749 | `57466cb6384d48b6018bd26fbc4cda7b107b3de364fb65e1823f1b9445230030` |

### What was verified for these bytes?

- **Download:** All three files matched GitHub's published sizes and SHA-256 digests. The ZIP passed its CRC check and contains exactly the EXE and checksum listed above. Both match their standalone downloads byte for byte.
- **Embedded content:** The EXE contains the project's MIT notice, the pinned Microsoft DirectXTex `may2026` converter, all four bundled fonts, and the regenerated offline dependency and font notices (document SHA-256 `0c28cfc2990fdddf26bbe22df581d62a4c7745d7b1f024c447134c804040f85b`). MIT covers the project's independently written code, not aircraft assets.
- **Exclusions:** Reviewed the packaging inputs, project embed sites and ZIP entries against the [release boundaries](release-boundaries.md). No aircraft files, sidecars, inventories, generated packs or backups were identified. The EXE contained no KTX2 identifier or DDS signature with both required header sizes. Common token, access-key, private-key-header and credential-bearing URL patterns had no matches in ASCII or UTF-16LE. These checks cover known inputs and detectable patterns.
- **Native smoke check:** The Windows build has seven icon sizes (16–256 px). On the Windows development VM the running window reported `MSFS Downscale Tool v1.0.0` and returned the three-plane title-bar icon. This check covered launch and branding.

### Publication decision and follow-up

- **Owner decision, 5 December 2026 ([#15](https://github.com/riusson/msfs-downscale-tool/issues/15)):** Publish the tool without recommending any add-on or game developer, naming specific products as supported, or claiming their endorsement. The owner requested no further clarification for this release. The terms review below records the basis and limits of that decision.
- **Clean Windows test pending ([#72](https://github.com/riusson/msfs-downscale-tool/issues/72)):** Run the published EXE as a standard user. Check keyboard access to offline notices, overlay generation and verification, and confirmed replacement and byte-for-byte restore on disposable local packages.
- Controlled simulator comparisons remain in [#18](https://github.com/riusson/msfs-downscale-tool/issues/18). Historical overlay observations below do not validate installed-file replacement or establish measured VRAM or FPS gains for v1.0.0.

## Historical audit: Windows x64 GUI after PR #58

The following artifact checks passed on 4 December 2026 for `7eff258` only. The [published v0.2.0](https://github.com/riusson/msfs-downscale-tool/releases/tag/v0.2.0) used the same filename for an earlier overlay-only executable with a different SHA-256 (`256ffa87e16ce283074e083b1c4b313541b4dde0ed65978183f50c50f871db38`).

| Item | Observed value |
| --- | --- |
| Source | [PR #58](https://github.com/riusson/msfs-downscale-tool/pull/58) head `7eff2582fad0478090836e555574db59e860c452`; same Git tree as merge `7893d5358f48f46fd0af1134c629a90f6abee93b` |
| Build | [Run 47360512661](https://github.com/riusson/msfs-downscale-tool/actions/runs/47360512661), attempt 1; Rust 1.100.1, `x86_64-pc-windows-msvc`, `--locked --release --features gui,bundled-texconv` |
| Actions artifact | [15854157240](https://github.com/riusson/msfs-downscale-tool/actions/runs/47360512661/artifacts/15854157240) · `msfs-downscale-gui-v0.2.0-windows-x64-7eff2582fad0-1` |
| Downloaded ZIP | 3,981,815 bytes; SHA-256 `30d5e8a13e0c590e07f3afbbe3cbffad56f81a000f08de125bf6111981727713` matched the Actions digest |
| ZIP entries, complete list | `msfs-downscale-gui-v0.2.0-windows-x64.exe` (11,021,312 bytes) and `msfs-downscale-gui-v0.2.0-windows-x64.exe.sha256` (109 bytes); both CRCs passed |
| Unsigned GUI executable | SHA-256 `5b793c295cd4c8e1e3aa7c15a8e106e34894c5fb851eec790338f8fa3e13ef1c` matched the checksum file |

**Content and credentials:** Compared the ZIP, embed sites and [build job](https://github.com/riusson/msfs-downscale-tool/blob/7eff2582fad0478090836e555574db59e860c452/.github/workflows/ci.yml) against the [release boundaries](release-boundaries.md). The sparse checkout excluded `vendor/` and local outputs, disabled credential persistence, and uploaded only the EXE and checksum. No aircraft assets, configurations, sidecars, inventories, backups, generated packs, logs or credentials were identified. The EXE contained no KTX2 identifier and no DDS signature with both required header sizes. Scans for GitHub, GitLab and Slack tokens, AWS access-key IDs, private-key headers and credential-bearing URLs had no matches in ASCII or UTF-16LE. This is evidence about the reviewed inputs and detectable patterns, not proof against every possible secret.

**Other builds:** The [v0.1.0 audit and keyboard-only notices test](https://github.com/riusson/msfs-downscale-tool/blob/f69ee36/docs/release-checklist.md) apply to the older EXE identified there. Re-audit any rebuilt, signed or repackaged download; a source archive or public repository is outside this ZIP audit.

To repeat the byte checks while the Actions artifact is retained, run in an empty scratch directory:

```sh
gh api repos/riusson/msfs-downscale-tool/actions/artifacts/15854157240/zip > candidate.zip
sha256sum candidate.zip
unzip -t candidate.zip
unzip -lv candidate.zip
unzip -p candidate.zip msfs-downscale-gui-v0.2.0-windows-x64.exe | sha256sum
unzip -p candidate.zip msfs-downscale-gui-v0.2.0-windows-x64.exe.sha256
```

### Notices verified in the historical executable

| Component | Review result | Verified in candidate |
| --- | --- | --- |
| Original project code | Owner chose [MIT](../LICENSE) for independently written code. | The complete project notice matched the EXE with Windows line endings. |
| Microsoft DirectXTex `may2026` | All seven downloaded packaging inputs matched their [SHA-256 pins](../scripts/package-windows.ps1). The converter pin also matched the [upstream release digest](https://github.com/microsoft/DirectXTex/releases/tag/may2026). | Both embedded copies of `texconv.exe` matched the pinned file byte-for-byte. The complete [Microsoft MIT notice](https://github.com/microsoft/DirectXTex/blob/may2026/LICENSE) matched the embedded document after line-ending normalization. The GUI imports `VCRUNTIME140.dll`; no runtime DLL or installer is in the ZIP. |
| Rust code and data | The Windows dependency graph matched the [reviewed list](../scripts/windows-notices.tsv) of 164 crate/version pairs and the reviewed feature digest. | Regenerated the notices offline with Rust 1.100.1. The entire 1,619,353-byte document, including the standard-library report, matched inside the GUI. Document SHA-256: `f465202eb5fa98f3abdbd1c2cdb0f7b927d82b4e40f2e564bed98fab2d5b362f`. |
| Embedded fonts | Compared all four fonts from `epaint_default_fonts` 0.33.3 against the EXE. | All four matched byte-for-byte. The embedded document includes the Hack/Bitstream, Noto Emoji OFL, Ubuntu Font Licence and emoji-icon MIT notices and credits. |

To reproduce the dependency review at the candidate commit:

```sh
cargo tree --locked --target x86_64-pc-windows-msvc \
  --features gui,bundled-texconv -e normal --prefix none -f '{p} {l}' | sort -u
```

When updating dependencies, compare the tree (also run with `-e normal,build -f '{p}|{f}'`) to `scripts/windows-notices.tsv`, review changed source archives for copied code, notices and assets, and update the list and packaging pins. The generator rejects a changed crate/version set, feature digest, compiler version or missing selected file. Update `REVIEWED_FEATURES` only after reviewing the changed graph.

## Developer terms and communications

Public terms reviewed 4 December 2026: the [Fenix terms](https://fenixsim.com/assets/docs/2024-terms-and-conditions.pdf) §§6.4–6.8 limit use of the aircraft software to private, non-commercial use and restrict changing and distributing it. Section 6.8 makes an exception for a reasonable number of necessary backups. The [iniBuilds EULA](https://inibuilds.com/pages/eula) limits the licence to personal, non-profit use and restricts editing, modification and republication of product files. The default overlay leaves originals intact; the optional replacement workflow copies whole packages and modifies installed files. A verified backup enables restore but grants no permission to modify or redistribute.

The [owner's existing summary](release-boundaries.md) records that both developers refused redistribution of converted assets and that Fenix allowed personal-use downscaling. It records no equivalent personal-use clarification from iniBuilds. No approval to publish this tool has been established or is claimed. No requirement to notify either developer merely to publish independently written code was identified in the reviewed terms.


## Scope of historical validation

| Evidence | Scope |
| --- | --- |
| Technical and native Windows | All three CI jobs passed for the candidate source, including synthetic replacement/restore tests, checking the packaged GUI's notices and running the packaged CLI converter on Windows. The [#13 clean-machine test](https://github.com/riusson/msfs-downscale-tool/issues/13#issuecomment-7361473311) and the keyboard-only notices test used earlier EXEs. No physical Windows GUI test or in-simulator replacement/restore result was recorded for these bytes. |
| [A350 load and rollback](https://github.com/riusson/msfs-downscale-tool/issues/14#issuecomment-7330866572) | Tester confirmed base → 2K overlay → base for iniBuilds A350 **1.2.8**, MSFS 2024 **1.9.24.0**. Exact texture path was not recorded. Do not extend this observation to other versions, caps or all materials. |
| [Fenix load and rollback](https://github.com/riusson/msfs-downscale-tool/issues/16#issuecomment-7360151793) | Tester observed base → overlay → base and rougher cockpit lettering. Versions, cap and variant were not recorded; no version-specific support claim. |
| [PMDG 777F load and rollback](https://github.com/riusson/msfs-downscale-tool/issues/17#issuecomment-7379862510) | Tester observed base → overlay → base with KTX2 on one installation. Exact aircraft and simulator builds were not reported. None of these historical overlay checks exercised installed-file replacement. |
| Visual quality and performance | [#18](https://github.com/riusson/msfs-downscale-tool/issues/18) remains pending. Describe file sizes and estimated texture payload as such. No measured resident VRAM savings, guaranteed FPS improvement or universal compatibility claim. |
