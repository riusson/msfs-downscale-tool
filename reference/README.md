# Experimental reference implementations

These independently written scripts are the starting point for refactoring, not a supported product. They contain no aircraft textures or bundled converter binaries. Read the source before running: historical defaults assume a particular local installation layout and source version.

- build_a350_texture_patch.py: strict KTX2 reader, compressed mip trimming, A350 overlay generation/validation; max caps and a historical proportional all mode.
- build_fenix_texture_patch.py: package inventory, native glTF/GLB texture references, conservative classification and validated family overlays. Imports the A350 helper.
- fenix_texture_rules.json: experimental conservative Fenix 3.0.0.7454 rules.
- build_fenix_aggressive.py: all-category cap mode with DDS bridge and external texconv when suitable existing mips are absent. Imports the conservative builder and indirectly the A350 helper.
- test_fenix_texture_patch.py / test_fenix_aggressive.py: synthetic container and package tests.

Historical Fenix aggressive profiles are size caps, not proportional all-texture reductions. Their family manifest hard-codes all three packages; production adapters must explicitly handle optional expansion scope. Source mtimes are not sufficient for content integrity; final hashes matter.

These scripts were exercised locally on Windows. They are not a claim of Linux portability, current-aircraft compatibility, comprehensive simulator validation or a measured performance improvement. Legacy temporary-directory and installation assumptions need refactoring.

Do not commit source inventories, extracted configuration text, build reports, converter work files or output textures alongside these scripts. Public distribution/permission decisions remain unresolved; see ../docs/release-boundaries.md.
