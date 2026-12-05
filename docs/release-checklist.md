# Code-only Windows release checklist

## Shipped: v1.0.0 Windows x64 GUI · 5 December 2026

The [owner-authorized release](https://github.com/riusson/msfs-downscale-tool/releases/tag/v1.0.0) is a portable Windows x64 application. It runs locally on the user's own MSFS 2024 add-ons and requires the x64 Microsoft Visual C++ runtime and an OpenGL 2.0+ driver. The download includes the converter and offline notices. No aircraft content, installer or separate CLI is distributed in the Windows ZIP.

- **Texture processing:** Preview one package or a collection at a 4K, 2K, 1K or 512 cap. For supported standalone DDS and KTX2 textures, the app reuses stored mips where possible and can resize or generate required mips with the bundled converter.
- **Output and rollback:** The default builds a separate, inactive overlay that can be verified before enabling it. The optional **Replace installed textures** workflow requires confirmation and a verified whole-package backup before it changes installed files; the app can restore from that backup.
- **Desktop:** Overview distinguishes ready and skipped add-ons, Textures lists planned changes per package, and Logs retains recent job output. A progress strip reports completed writes. The three-plane logo appears in the EXE and title bar.

### Identify the published download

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

### Still open in [#15](https://github.com/riusson/msfs-downscale-tool/issues/15)

- Run the **published EXE** as a standard user on clean Windows: open offline notices by keyboard; preview, build and verify an inactive overlay requiring mip generation; then confirm replacement and byte-for-byte restore on disposable local packages. Record the EXE hash with the results.
- Record the owner's decision on whether the terms summarized below require narrower aircraft-specific guidance or further clarification. Publication was authorized; developer endorsement is not claimed.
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

Before publication, the owner records whether the available terms suffice for the intended distribution and claims, whether to narrow aircraft-specific guidance, or whether a particular question needs clarification. If clarification is needed, obtain it privately and record only the conclusion, scope and date. Do not attach correspondence, addresses or installation details.

## Scope of historical validation

| Evidence | Scope |
| --- | --- |
| Technical and native Windows | All three CI jobs passed for the candidate source, including synthetic replacement/restore tests, checking the packaged GUI's notices and running the packaged CLI converter on Windows. The [#13 clean-machine test](https://github.com/riusson/msfs-downscale-tool/issues/13#issuecomment-7361473311) and the keyboard-only notices test used earlier EXEs. No physical Windows GUI test or in-simulator replacement/restore result was recorded for these bytes. |
| [A350 load and rollback](https://github.com/riusson/msfs-downscale-tool/issues/14#issuecomment-7330866572) | Tester confirmed base → 2K overlay → base for iniBuilds A350 **1.2.8**, MSFS 2024 **1.9.24.0**. Exact texture path was not recorded. Do not extend this observation to other versions, caps or all materials. |
| [Fenix load and rollback](https://github.com/riusson/msfs-downscale-tool/issues/16#issuecomment-7360151793) | Tester observed base → overlay → base and rougher cockpit lettering. Versions, cap and variant were not recorded; no version-specific support claim. |
| [PMDG 777F load and rollback](https://github.com/riusson/msfs-downscale-tool/issues/17#issuecomment-7379862510) | Tester observed base → overlay → base with KTX2 on one installation. Exact aircraft and simulator builds were not reported. None of these historical overlay checks exercised installed-file replacement. |
| Visual quality and performance | [#18](https://github.com/riusson/msfs-downscale-tool/issues/18) remains pending. Describe file sizes and estimated texture payload as such. No measured resident VRAM savings, guaranteed FPS improvement or universal compatibility claim. |
