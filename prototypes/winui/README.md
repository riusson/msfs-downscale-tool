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

Launch the **published** WinUI executable when checking startup. A successful
`dotnet publish` alone did not catch a missing `ToolkitProbe.pri`: the process
exited before displaying the package button. The project enables MSIX build
tooling to include this resource index; the output is still an unpackaged app.

## Record on issue [#66](https://github.com/riusson/msfs-downscale-tool/issues/66)

| Check | What to record for each UI |
| --- | --- |
| Download | ZIP bytes at the same compression level: the release egui EXE vs. the WinUI publish directory **including the Rust worker and runtime files**. Exclude developer symbols from both. |
| Clean launch | Copy only the corresponding archive to a clean Windows 11 x64 snapshot, unpack and launch as a standard user. Record each missing runtime, prompt or installer and its size. WinUI is configured for self-contained .NET and Windows App SDK deployment; actual launch is the check. |
| Startup | On the same machine, time launch to the first responsive package button. Separate first launch from the median of five subsequent launches, with the previous process closed. |
| Idle memory | At 30 seconds idle, record Task Manager's private working set before selection and after the same preview. Include any surviving worker process. |
| Usability | At 100% and 150% scaling, use only the keyboard to choose a folder and inspect the first and last texture. Check visible focus, the progress indicator, clipped text in a small window, and light/dark appearance. |

## Windows 11 results (2026-12-05)

WinBoat, Windows 11 Enterprise LTSC x64 build 26100.1742, 4 virtual CPUs on
an i7-12700H, 8 GiB guest RAM, local NTFS. Release source `cc8af49`, Rust
1.100.0 MSVC, .NET SDK 10.0.404, Windows App SDK 2.7.0. Neither build included
texconv. ZIPs used .NET's Optimal compression and excluded PDBs.

| Measurement | Existing egui app | Self-contained WinUI prototype |
| --- | ---: | ---: |
| ZIP download | 3,455,178 bytes | 98,170,538 bytes |
| Extracted | 7,824,896 bytes | 246,474,105 bytes |
| First measured launch to enabled package button | 9.46 s¹ | 10.64 s |
| Median of next five launches | 412 ms¹ | 254 ms |
| Idle private working set before preview (30 s) | 35.6 MiB¹ | 20.7 MiB |
| Idle private working set after preview (30 s, 100%) | 41.6 MiB¹ | 26.5 MiB |

¹ The stock egui app reported that OpenGL 2.0+ was unavailable with the VM's
default display driver. For the interactive checks and measurements, the same EXE
ran beside the MSYS2 UCRT64 Mesa 26.3.1 DLLs, with `GALLIUM_DRIVER=llvmpipe`
and `GLUTIN_WGL_OPENGL_DLL` set to that directory's `opengl32.dll` for the
test process. The renderer is not part of the egui download. WinUI ran with
the guest's default driver. Both timings used
Windows UI Automation over Remote Desktop; they are not physical-GPU results.

WinUI opened the fixture by keyboard and exposed 256 rows at both 100% (96 DPI)
and 150% (144 DPI). End reached `tile-255.ktx2`; the focused row and completion
message remained visible in a small window. Checked dark content at 100% and
light at 150%. In egui, the keyboard reached **Choose package folder**,
**Preview changes**, **Show file details**, and **Next**. The first page showed
the same 128 changed / 128 unchanged result; the last texture was on page 22.
Checked egui light at 100% and dark at 150% with the test renderer. At 150%
in a small window, the file descriptions wrapped across several lines and
reading the last page required scrolling. The build guest already had
development tools; clean-machine launch is a separate, outstanding check.

**Toolkit choice: keep egui for the redesign.** WinUI provided a usable native
list, a faster warm launch and a smaller idle working set in this VM. For the
portable app, those gains do not justify a 28× larger download for a preview
window alone. A framework-dependent WinUI build would shift part of the
download into prerequisite runtimes. Revisit the choice if native accessibility
or graphics compatibility proves to be a blocker on supported Windows PCs.
