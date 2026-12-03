# Asset and release boundaries

This project investigates a code-only local texture-generation tool. It does not distribute optimized aircraft packs.

Allowed repository content: independently written code (including the Rust application and Python reference scripts), authored rules, documentation, synthetic fixtures and tests. Excluded content: aircraft textures, paintkits, models, extracted source configuration text, native sidecars, proprietary inventories, converter work directories and generated overlays. Do not upload private support correspondence or raw local installation paths/logs without review.

Use a fake aircraft tree for adapter tests. Sanitize error reports; never upload a user's source files automatically. No DRM bypass or decryption functionality is planned.

Fenix and iniBuilds have refused redistribution of converted installed-aircraft assets in correspondence supplied by the owner. Fenix expressly allowed personal-use downscaling in that correspondence. These statements do not establish permission to distribute a public converter, and no such approval is claimed here. Copyright, contractual restrictions, software licences and platform publishing rules are separate considerations.

Public release requires a documented assessment of the applicable terms, any developer clarification needed, the chosen licence for this project's original code, third-party dependency notices, and the scope of claims. Do not imply a private repository is permission to redistribute aircraft assets. Do not promise legal clearance based solely on the absence of textures.

DirectXTex is a separate Microsoft project: https://github.com/microsoft/DirectXTex . Review its licence and redistribution obligations before bundling executables. Never bundle a converter binary by copying it from a developer machine without provenance/notices.

Official reference material:
- https://fenixsim.com/assets/docs/2024-terms-and-conditions.pdf
- https://inibuilds.com/pages/eula
- https://registry.khronos.org/KTX/specs/2.0/ktxspec.v2.html
- https://github.com/microsoft/DirectXTex/wiki/texconv

The owner selected [MIT](../LICENSE) for the project's independently written code. It does not relicense third-party components, aircraft files or generated packs. See the [release checklist](release-checklist.md) for the candidate audit, terms review and open decisions. Only the owner decides whether to publish a release or change repository visibility.
