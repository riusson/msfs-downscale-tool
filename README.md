# MSFS Downscale Tool

<img src="src/gui/branding/msfs-downscale.svg" width="128" height="128" alt="Three planes getting smaller across a plum tile">

Downscale standalone DDS and KTX2 textures in your local MSFS 2024 add-on packages. The tool uses your own files and includes no add-on content.

**[Download the Windows x64 app · 1.0.0 (build 2)](https://github.com/riusson/msfs-downscale-tool/releases/download/v1.0.0%2Bbuild.2/msfs-downscale-gui-v1.0.0-windows-x64.exe)** · [Requirements, source and checksums](https://github.com/riusson/msfs-downscale-tool/releases/tag/v1.0.0%2Bbuild.2)

## Quick start

1. Select an add-on folder or a library of packages.
2. Choose a cap (4K, 2K, 1K or 512) and preview which textures will change.
3. Choose an output folder outside the installation. Build and verify the overlay before enabling it. The original files stay unchanged; disable the overlay to use them again.

**Replace installed textures** is optional. It changes installed files after confirmation and a verified backup. See [replacement and restore](docs/development.md#desktop-interface) before using it.

Check the rules of any service you use with modified files; using this tool does not guarantee that your account will remain in good standing.

## What the Windows executable does

The download includes the Visual C++ runtime. You need an OpenGL 2.0+ graphics driver, but no separate runtime installer.

Opening the app or previewing a package does not start a converter. When a build needs to resize a texture or generate mipmaps, the app unpacks Microsoft’s `texconv.exe` and its four runtime DLLs into a temporary, private folder under your Windows Local AppData (or your local user profile if Local AppData is on a network drive). It verifies the files, runs the converter there, and removes the folder when the job ends. It does not install these files into Windows or your add-on. If cleanup fails, the error shows the remaining folder’s path. A forced shutdown can also leave temporary files behind.

The texture pack you chose to create and the app’s logs are separate from these temporary files. You can read about the bundled Microsoft components offline under **Third-party notices** in the app.

[Build from source](docs/development.md#rust-bootstrap-linux-and-windows) · [CLI usage](docs/development.md#resolution-cap-cli) · [Release audit](docs/release-checklist.md)

The [MIT licence](LICENSE) covers this project's code and documentation. Third-party components retain their own licences.
