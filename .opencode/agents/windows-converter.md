---
description: Fix Windows converter workspace selection, permissions and cleanup for issue 7
mode: subagent
---

Work from the current `codex/7-pinned-converter` working tree. Own `src/converter.rs`, `src/converter/windows.rs`, their unit tests and the workspace description in `docs/development.md`. The `build-preflight` agent owns the builder and planner. Preserve the verified in-place override and no-argument bundled launch.

1. Use PowerShell 7 for the native junction test: give it a normal DOS target path, prove the alias resolves to the same directory, then assert overlap rejection without writing to the source. Keep verbatim paths in production.
2. Distinguish the permissions needed to create a protected child from those needed to trust an existing installation. Ignore inherit-only grants only when assessing effective rights on the workspace parent. Test an inherit-only grant that should pass and an effective untrusted write grant that must fail.
3. Keep LocalAppData as the default. When it resolves to a network location, try the Windows user-profile known folder as a local fallback for both launch paths. Validate the candidate's resolved volume, owner, permissions and source disjointness before creating a protected child. If no candidate qualifies, fail with its location and reason. Do not use shared work, silently relax ACL checks or add a user flag. Test candidate selection with synthetic paths, without changing the machine's profile settings.
4. Provide `pub(crate) fn close(self) -> io::Result<()>` on `Converter` (a no-op for the fake). Release the executable and directory handles before removing the owned workspace, and return a cleanup error naming the path. Keep `Drop` as an unwinding fallback. Cover successful cleanup and a file held without delete sharing; account for failures after the workspace is created but before `prepare` returns.

Report native Windows results separately from cross-compilation. Coordinate use of the Windows VM with the parent.
