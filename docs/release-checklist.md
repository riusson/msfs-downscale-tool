# Code-only Windows release checklist

**Decision: hold public release.** The owner selected MIT for the project's own code. The Windows test build below predates that choice, third-party notices are incomplete, and the comparative simulator checks in [#18](https://github.com/riusson/msfs-downscale-tool/issues/18) are open. A passing build is not permission to publish.

## What was in the tested download?

Audit of the [Windows CI run](https://github.com/riusson/msfs-downscale-tool/actions/runs/46988106110) used in [#13's desktop smoke test](https://github.com/riusson/msfs-downscale-tool/issues/13#issuecomment-7361473311):

| Item | Observed value |
| --- | --- |
| Commit | `a1209b0ffc88a15d3e520bcbb6b042d6403f239f` |
| Actions artifact | `15662064037` · `msfs-downscale-gui-v0.1.0-windows-x64-a1209b0ffc88-1` |
| Downloaded ZIP SHA-256 | `d363d52ba332d1b21eb36fa473e93ad866444c7cc8338798877809b6431b9abb` (matched Actions digest) |
| ZIP entries, complete list | `msfs-downscale-gui-v0.1.0-windows-x64.exe` (8,371,200 bytes) and its `.exe.sha256` file (109 bytes) |
| Executable SHA-256 | `f3c3e8035cc6adb038e2e3149caba00f4433764c94f92417c1389826814db4e4` (matched the checksum file and tester report) |

Compared with the [release boundaries](release-boundaries.md): no aircraft assets, configurations, sidecars, inventories, generated packs, logs, work directories or credentials appeared as archive entries. The [build job at that commit](https://github.com/riusson/msfs-downscale-tool/blob/a1209b0ffc88a15d3e520bcbb6b042d6403f239f/.github/workflows/ci.yml) used a sparse checkout, disabled credential persistence and uploaded only the GUI and checksum. Its project embed inputs were the pinned converter and licence; the GUI dependencies also supplied fonts. A byte scan of the EXE found no KTX2 header or common GitHub/Slack token, AWS access-key ID or private-key header. These checks cover known inputs and patterns; they cannot rule out every possible embedded secret.

To repeat the byte checks while the Actions artifact is retained, run in an empty scratch directory:

```sh
gh api repos/riusson/msfs-downscale-tool/actions/artifacts/15662064037/zip > candidate.zip
sha256sum candidate.zip
unzip -lv candidate.zip
unzip -p candidate.zip msfs-downscale-gui-v0.1.0-windows-x64.exe | sha256sum
unzip -p candidate.zip msfs-downscale-gui-v0.1.0-windows-x64.exe.sha256
```

## What notices must travel with the executable?

| Component | Review result | Release action |
| --- | --- | --- |
| Original project code | Owner chose [MIT](../LICENSE). The audited executable predates the project notice. | Build a new candidate and verify the full copyright, permission and warranty text in the GUI. |
| Microsoft DirectXTex `may2026` | Found byte-identical copies of the [official x64 texconv](https://github.com/microsoft/DirectXTex/releases/tag/may2026) and [MIT notice](https://github.com/microsoft/DirectXTex/blob/may2026/LICENSE) inside the EXE. Both SHA-256 values match the [packaging pins](../scripts/package-windows.ps1). | Retain Microsoft's full notice, accessible under **Microsoft DirectXTex licence**. The x64 Visual C++ runtime is a system prerequisite; the audited ZIP ships no installer or runtime DLL. |
| Linked Rust code and data | The Windows GUI dependency tree includes Apache-2.0-only crates, `dpi` (Apache-2.0 **and** MIT), and Unicode-3.0 data. The project's MIT notice does not cover them. | **Open:** reconcile the shipped components with their actual licence files, copyrights and applicable `NOTICE` files; select permitted alternatives where offered. Include the required texts in the distribution. Review the Rust standard library as well as Cargo dependencies. |
| Embedded fonts | All four `epaint_default_fonts` 0.33.3 font files were found byte-for-byte in the executable. | **Open:** carry the Hack/Bitstream notices (`Hack-Regular.txt`), Noto Emoji OFL, Ubuntu Font Licence and emoji-icon MIT notice, with the respective copyright credits. These are in the crate's `fonts/` directory and font metadata. |

To reproduce the dependency review at the candidate commit:

```sh
cargo tree --locked --target x86_64-pc-windows-msvc \
  --features gui,bundled-texconv -e normal --prefix none -f '{p} {l}' | sort -u
```

Use the tree to find the locked sources. Cargo metadata alone does not list every embedded asset or upstream notice; build tools and proc macros are not necessarily shipped. The audited ZIP has no standalone notices file, and the GUI's licence panel covers only DirectXTex.

## Developer terms and communications

Public terms reviewed 3 December 2026: the [Fenix terms](https://fenixsim.com/assets/docs/2024-terms-and-conditions.pdf) §§6.4–6.8 limit use of the aircraft software to private, non-commercial use and restrict changing and distributing it. The [iniBuilds EULA](https://inibuilds.com/pages/eula) limits the licence to personal, non-profit use and restricts editing, modification and republication of product files. These terms concern what users may do with their licensed aircraft. A separate local output folder preserves the originals; it does not grant users additional rights.

The [owner's existing summary](release-boundaries.md) records that both developers refused redistribution of converted assets and that Fenix allowed personal-use downscaling. It records no equivalent personal-use clarification from iniBuilds. No approval to publish this tool has been established or is claimed. No requirement to notify either developer merely to publish independently written code was identified in the reviewed terms.

Before publication, the owner records whether the available terms suffice for the intended distribution and claims, whether to narrow aircraft-specific guidance, or whether a particular question needs clarification. If clarification is needed, obtain it privately and record only the conclusion, scope and date. Do not attach correspondence, addresses or installation details.

## What can we claim?

| Evidence | Scope |
| --- | --- |
| Technical and native Windows | Linux and Windows CI passed on the recorded commit, including native Windows CLI conversion with synthetic inputs. The physical Windows GUI test in #13 covered preview, build and verify without a development toolchain. This is packaging evidence. |
| [A350 load and rollback](https://github.com/riusson/msfs-downscale-tool/issues/14#issuecomment-7330866572) | Tester confirmed base → 2K overlay → base for iniBuilds A350 **1.2.8**, MSFS 2024 **1.9.24.0**. Exact texture path was not recorded. Do not extend this observation to other versions, caps or all materials. |
| [Fenix load and rollback](https://github.com/riusson/msfs-downscale-tool/issues/16#issuecomment-7360151793) | Tester observed base → overlay → base and rougher cockpit lettering. Versions, cap and variant were not recorded; no version-specific support claim. |
| Visual quality and performance | #18 remains pending. Describe file sizes and estimated texture payload as such. No measured resident VRAM savings, guaranteed FPS improvement or universal compatibility claim. |

## Sign-off for the actual release

- [ ] Record the final commit, target, features, CI run/attempt, artifact ID, filenames and hashes. Repeat the checks even for a rebuild of the same version; a modified ZIP or EXE is a new candidate.
- [ ] Download the **actual ZIP**, compare its SHA-256 to the Actions digest, list **every** entry before extraction, then hash the EXE and compare it to the checksum file and native test record. Allow only the intended executable, checksum and reviewed notices.
- [ ] Review the build inputs, embed sites and packaged bytes against the exclusions above. Scan for credentials without printing matches. Resolve any unexpected file, asset, path or secret before distributing.
- [ ] Verify all project, converter, Rust dependency and font notices in the delivered artifact. Recheck the pinned converter and notice bytes; account for any new bundled runtime.
- [ ] Link native validation for those bytes, record the exact aircraft/simulator versions tested and review #18 results before making visual or performance claims. Keep untested combinations pending.
- [ ] Owner records the terms decision and reviews the proposed release text against the evidence. Only the owner authorizes publication of the identified bytes.
