# 0061: Move `rmcp` to 3.12.1 to drop chrono (RUSTSEC-2026-0543)

Date: 2026-12-07. Status: **accepted** (implemented by the change that adds
this record). Follows [0050](0050-advisory-dependency-updates.md), which moved
`rmcp` to 3.9 for an earlier advisory. [0004](0004-inbound-mcp-adapter.md) chose
`rmcp` as the MCP SDK.

## Context

The `cargo-deny` job began to fail on `main`'s scheduled runs from 2026-11-23
on RUSTSEC-2026-0543: `chrono` is unmaintained, and no version is patched.
Artifree never uses chrono itself. It came only through `rmcp` 3.9, which
depended on it directly and enabled `schemars`' `chrono04` feature. `rmcp` 3.12
makes chrono an optional default feature (`chrono`). Artifree builds `rmcp` with
`default-features = false`, so the move removes chrono. The same run reported
`pin-project-lite` 0.2.17 as yanked.

## Decision

1. The workspace requires `rmcp` 3.12.1, the version the lockfile resolves.
   The requirement names the patch release because 3.12.1 also carries server
   fixes (request validation and advertised capabilities of a `Router`, a
   client notification during start-up) that 3.12.0 lacks. `pin-project-lite` moves to 0.2.19. No advisory is ignored in
   `deny.toml`, as in 0050 item 3: an upgrade is available.
2. **Dependency edges.** `rmcp` 3.12 uses `jiff` (with `jiff-core`,
   `jiff-static`, `portable-atomic` and `portable-atomic-util`) for time in
   place of chrono, and `unicode-normalization` (with `tinyvec`) and
   `unicode-general-category` in its skill model, which checks skill names.
   Each is offered under licences `deny.toml` already allows (MIT, Apache-2.0,
   Zlib or Unicode-3.0; the `jiff` crates are `Unlicense OR MIT` and are taken
   under MIT), they pass the licence, duplicate-version and source checks, and
   none declares a minimum Rust version above 1.85, below the workspace's 1.89. The move removes `chrono`,
   `iana-time-zone`, `iana-time-zone-haiku`, `core-foundation-sys`, `num-traits`
   and the `windows-core` family. They are compiled only through the MCP SDK.
3. **Protocol behaviour that moves with the SDK.** `rmcp` 3.10 to 3.12 changes
   answers that Artifree did not specify and its tests did not pin. A malformed
   Streamable HTTP body is now answered with `400`. A method of a capability
   the server does not advertise is refused by default; Artifree advertises
   tools only, so prompts and resources methods are refused. Artifree's own surface is unchanged: the tool list, the
   tool schemas, authentication, the origin and host checks, and every tool's
   answers, which the MCP adapter tests (`crates/artifree-server/tests/mcp_*`)
   and the official TypeScript SDK test (`scripts/tests/mcp.test.mjs`) cover
   and which pass unchanged. These protocol details stay the SDK's, so no test
   pins them.

## Consequences

The scheduled `cargo-deny` job passes again. A later `rmcp` release that
brings chrono back as a non-optional dependency is refused by `cargo-deny`.
