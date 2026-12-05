# Windows toolkit comparison (#66)

This WinUI 3 window tests package selection, texture browsing, and indeterminate
progress during a real 2K preview. The child process calls the same Rust
`Selection::preview` as egui. Switching packages reads the completed review in
memory. Build, backup and restore remain in the existing desktop app.

## Run both on one Windows 11 x64 machine

Use the same checkout on local NTFS. Building requires Rust with MSVC, Visual
Studio Build Tools with the Windows SDK, and the .NET 10 x64 SDK. From the
repository root in PowerShell, with the default Cargo target directory:

```powershell
cargo build --locked --release --example ui_probe
cargo build --locked --release --features gui --bin msfs-downscale-gui
dotnet publish prototypes/winui/ToolkitProbe.csproj -c Release -o target/winui-probe
$fixture = Join-Path $env:TEMP "toolkit-comparison-$([guid]::NewGuid())"
target/release/examples/ui_probe.exe fixture $fixture
$fixture
```

Launch `target/winui-probe/ToolkitProbe.exe`, choose **Open package for 2K
preview**, then select the printed folder. In `target/release/msfs-downscale-gui.exe`,
select the same folder and 2K cap, preview the separate pack and open **Show
file details**. Expect 256 paths: 128 retained mip tails (4096 × 8 → 2048 × 4)
and 128 unchanged (16 × 8). Both builds omit the optional converter.

## Record on issue [#66](https://github.com/riusson/msfs-downscale-tool/issues/66)

| Check | What to record for each UI |
| --- | --- |
| Download | ZIP bytes at the same compression level: the release egui EXE vs. the WinUI publish directory **including the Rust worker and runtime files**. Exclude developer symbols from both. |
| Clean launch | Copy only the corresponding archive to a clean Windows 11 x64 snapshot, unpack and launch as a standard user. Record each missing runtime, prompt or installer and its size. WinUI is configured for self-contained .NET and Windows App SDK deployment; actual launch is the check. |
| Startup | On the same machine, time launch to the first responsive package button. Separate first launch from the median of five subsequent launches, with the previous process closed. |
| Idle memory | At 30 seconds idle, record Task Manager's private working set before selection and after the same preview. Include any surviving worker process. |
| Usability | At 100% and 150% scaling, use only the keyboard to choose a folder and inspect the first and last texture. Check visible focus, the progress indicator, clipped text in a small window, and light/dark appearance. |

Include the commit, OS build, hardware and toolchain with the measurements.
The prototype has fewer features than the shipping UI; record the deployment
configuration alongside any size or memory claim. The toolkit decision is
pending the native comparison.
