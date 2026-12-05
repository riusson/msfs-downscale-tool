# MSFS Downscale Tool

<img src="src/gui/branding/msfs-downscale.svg" width="128" height="128" alt="Three planes getting smaller across a plum tile">

Downscale standalone DDS and KTX2 textures in your local MSFS 2024 add-on packages. The tool uses your own files and includes no add-on content.

**[Download the Windows x64 app](https://github.com/riusson/msfs-downscale-tool/releases/download/v1.0.0/msfs-downscale-gui-v1.0.0-windows-x64.exe)** · [Requirements and checksum](https://github.com/riusson/msfs-downscale-tool/releases/tag/v1.0.0)

## Quick start

1. Select an add-on folder or a library of packages.
2. Choose a cap (4K, 2K, 1K or 512) and preview which textures will change.
3. Choose an output folder outside the installation. Build and verify the overlay before enabling it. The original files stay unchanged; disable the overlay to use them again.

**Replace installed textures** is optional. It changes installed files after confirmation and a verified backup. See [replacement and restore](docs/development.md#desktop-interface) before using it.

Check the rules of any service you use with modified files; using this tool does not guarantee that your account will remain in good standing.

[Build from source](docs/development.md#rust-bootstrap-linux-and-windows) · [CLI usage](docs/development.md#resolution-cap-cli) · [Release audit](docs/release-checklist.md)

The [MIT licence](LICENSE) covers this project's code and documentation. Third-party components retain their own licences.
