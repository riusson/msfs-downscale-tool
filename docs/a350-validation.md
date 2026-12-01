# A350 Aggressive 2K: Windows load and rollback check

Use this run sheet for [issue #14](https://github.com/riusson/msfs-downscale-tool/issues/14) on a licensed local A350 installation. Copy it to a private location outside the checkout and the package, work and output directories before filling it in.

## 1. Build an inactive overlay

1. Close MSFS. Leave the base A350 enabled and disable competing texture overlays. Choose one A350 variant and a livery shipped with it for all three launches.
2. Follow the [Aggressive 2K CLI PowerShell example](development.md#aggressive-2k-cli), using the installed package containing `manifest.json` and `layout.json`. Choose a new output bundle and a separate work directory on the same volume, outside the installation and simulator-managed folders.
3. Before entering the Plan ID, review the `change`, `keep`, `exclude` and `blocked` rows. Record the counts from this preview and choose a `change` row relevant to the selected variant and livery. Stop if preview is blocked or there are no replacements.
4. Build using the reviewed Plan ID. Continue to MSFS only after `build` and `verify` both exit `0`. Keep the bundle in place for the rollback check.

| Private run record | Value |
| --- | --- |
| CLI commit (`git rev-parse HEAD`) | |
| MSFS build / A350 package ID and installed version | |
| Variant / bundled livery | |
| Preview counts: change / keep / exclude / blocked | |
| Plan ID / generated package name from `README.txt` | |
| Native Windows build / initial verify | Pending |

## 2. Observe the same texture on three launches

On the first launch, identify how the loaded model or livery uses the chosen texture (for example, match its material's texture reference to the changed path). Record the material or part and the exact virtual path once. A filename match alone can pick a texture from another variant.

- Material or part and how its use was established: __________
- Exact texture virtual path for all three checks: __________

With the aircraft loaded on each launch, open DevMode → **Tools → Virtual File System → Browse** ([SDK reference](https://docs.flightsimulator.com/msfs2024/retail/devmode/menus/tools_info/the-virtual-file-system/)). Find the file at that exact path. Record which package supplies the effective file and how you identified it. The list of mounted packages and the aircraft's appearance alone cannot establish the provider.

| Launch | Manual setup before starting MSFS | Expected provider | Observed provider and evidence |
| --- | --- | --- | --- |
| Baseline | Keep the generated overlay disabled. | Base A350 package | Pending |
| Enabled | Close MSFS. In the add-on manager, enable only the generated package folder named in the bundle's `README.txt`, not the whole bundle. | Generated overlay | Pending |
| Rollback | Close MSFS. Disable that overlay, restart and load the same aircraft and livery. | Same base A350 package | Pending |

If a launch shows an unexpected provider, record it as a failure. If the tool cannot identify the effective provider or you cannot establish that the aircraft uses the texture, mark that check pending and note why. If you stop early, close MSFS and disable the test overlay.

## 3. Verify originals and report

After rollback, run the following in the same PowerShell session with the original source and output bundle:

```powershell
& $cli verify --source $source --output $output
if ($LASTEXITCODE -ne 0) { throw 'Post-rollback verification failed.' }
```

Final source verification: **Pending**. Simulator load and rollback: **Pending**.

Mark #14 passed only when verification confirms intact originals and the same used texture was observed resolving **base → overlay → base**. Report the tested versions and separate Windows CLI and simulator outcomes on the issue. Keep the filled run sheet, paths, inventories, logs, screenshots, assets and generated bundle private.
