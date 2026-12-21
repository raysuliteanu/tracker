# Tracker — Web UI and WebAssembly Investigation

**Date:** 2026-12-12  
**Status:** Working direction for the technical design, not an architecture decision.  
**Context:** [PRD](prd.md), especially §8.6 (local data and export), §9 (sync), §11 (privacy), and §12.3 (web UI).

## Current thinking

- **Native storage:** SQLite is the likely choice for the CLI and TUI. SQLite’s official WASM build on the browser’s Origin Private File System (OPFS) is the leading web storage candidate, not a commitment to the same database file or storage implementation.
- **Web delivery:** Prefer **Option A**: serve the web UI from the sync server. The browser is an enrolled peer with its own local store and keys, not a remote view of the server or of the CLI’s database. CLI and web see each other’s changes through opt-in sync, even on the same machine.
- **WASM:** A good fit for reusing Rust task rules and sync logic in the browser, and a candidate for client-side cryptography. This is a portability and consistency argument, not a performance requirement or a reason to write the whole UI in Rust.

## Options considered

| Option | What it buys | What it costs |
| --- | --- | --- |
| **A. Browser app served by the sync server, with a Rust/WASM core** | No desktop installation; one app and sync origin; keeps plaintext and keys on the client; reuses native task and merge behavior | Separate browser storage and lifecycle; browser-delivered code becomes part of the trust model; WASM bindings and browser testing |
| B. Browser UI backed by a local `tracker serve` process | Native Rust and the same store as the CLI; no WASM | Requires a local process and a secured localhost interface; primarily a same-machine GUI, not a standalone browser peer |
| C. Desktop webview (e.g. Tauri) | Native Rust and filesystem access with a web-style UI | Another desktop package, not a web app users can open from a browser |
| D. Browser app implemented in TypeScript without the Rust core | Conventional web build and debugging | A second implementation of task and merge rules to keep in sync; still needs a reviewed browser crypto implementation |

For A, start the M5 evaluation (the web UI was M4 until 2026-12-21) with a conventional web UI calling a small Rust/WASM API. A full-Rust UI (e.g. Leptos or Dioxus) is also viable to evaluate. Neither the UI framework nor its language changes what the core needs to expose.

## What matters to the architecture now

1. **Keep task rules independent of platform I/O.** Put transitions, ranking and explanations, recurrence, dependency validation, and merge rules behind callable Rust APIs rather than in CLI handlers or native SQL. Keep filesystem paths, process lifecycle, transport, and key storage outside that logic. Pass time explicitly where it affects behavior. Share behavioral fixtures across native and browser builds. A targeted `cargo check --target wasm32-unknown-unknown` can catch accidental native dependencies once the shared core exists; browser tests are still needed. This doesn’t require a crate per concern or a web build in M0.
2. **Use SQLite natively if it fits the native requirements.** SQLite satisfies AC-20’s local-file requirement. Browser SQLite can potentially reuse compatible schema and migration SQL, but the native bindings, filesystem behavior, and concurrency model won’t carry over automatically. Keep SQL schema separate from the versioned CLI JSON, export format, and sync protocol. Define how a local change and its outbound operation become durable together; sync operations, not database files.
3. **Check browser feasibility while choosing the M2 sync and key formats.** The same encrypted operations and enrollment protocol should work for a browser peer without a plaintext API or a browser-specific downgrade. Check the chosen crypto implementation’s browser/WASM support, browser-provided secure randomness, and native/browser interoperability before treating the design as portable. WebCrypto support for the primitives needed by S-8 is not uniform across engines; a reviewed Rust implementation compiled to WASM is a candidate, not the only possible path. Don’t select algorithms or rule out audited dependencies solely on implementation language. Preserve the M2 independent security-review gate; review the browser implementation and deployment before M4 ships.

## Hosted vs. self-hosted trust

End-to-end encryption protects task contents if the sync database or a backup leaks. It does not protect a browser user from modified app code served by the same server: that code can read decrypted tasks or capture an enrollment phrase. WASM does not change this distinction.

Tracker is intended for ordinary tasks and notes, not as a place to store source code, financial records, or secrets. Managed hosting is a reasonable default when users are comfortable trusting the provider to serve the app. Tasks and notes can still contain sensitive plans or personal details, so users who do not want to trust a managed provider with app delivery can self-host the sync server and web UI. That shifts trust to the deployment and updates they control; it does not protect against a compromised self-hosted server or a malicious upstream release. The encryption requirement is the same for both deployments.

## What the browser spike must prove

- **Offline and durability:** After the app is cached, reopen it offline, create and complete tasks, reload, then sync the pending operations when back online. Handle quota failure, cleared site data, and export/recovery. Requesting persistent storage can reduce eviction risk; it is not a backup for unsynced edits. SQLite’s OPFS options trade off deployment headers and multi-tab concurrency. Test two tabs and a crash or interrupted update before choosing a VFS. Keep the WASM API at task-operation or query granularity and measure startup and bundle size on the intended browsers.
- **Automatic sync:** Sync after changes and on reconnect while the app is running, and catch up after reopening. Don’t promise native-style periodic sync while the browser is closed: browser background scheduling is not reliably available across engines. Clarify how S-9 and functional parity apply to M4 before shipping.
- **Interoperability and trust:** Enroll a browser against the same server as a native client, exchange operations in both directions, and verify the same state and explanations after merging. Review app delivery as well as crypto: a server that only stores ciphertext can still serve modified app code. WASM does not protect plaintext or keys from malicious code delivered to the same origin. Decide what trust the hosted and self-hosted deployments require, including browser key persistence and app updates.
- **User-facing parity:** Preserve task workflows, not desktop mechanics. For example, web notes use an in-page editor rather than `$EDITOR`, and JSON export is a download. The web store belongs to its origin: changing the URL or clearing site data does not move that store to the new origin. Document enrollment and recovery accordingly.

**Recommendation:** Carry forward SQLite as the native front-runner and the sync-server-served browser peer as the M4 direction. Keep the Rust core portable and check the browser crypto path during M2 design. Defer the UI framework, browser database implementation, and web infrastructure. No change to M0–M3 scope or the v1 no-local-HTTP-API decision.

## References

- [Rust platform support: `wasm32-unknown-unknown`](https://doc.rust-lang.org/stable/rustc/platform-support/wasm32-unknown-unknown.html)
- [SQLite WASM: persistent storage and OPFS options](https://sqlite.org/wasm/doc/tip/persistence.md)
- [MDN: origin private file system](https://developer.mozilla.org/en-US/docs/Web/API/File_System_API/Origin_private_file_system) and [browser storage quotas and eviction](https://developer.mozilla.org/en-US/docs/Web/API/Storage_API/Storage_quotas_and_eviction_criteria)
- [MDN: offline and background operation for web apps](https://developer.mozilla.org/en-US/docs/Web/Progressive_web_apps/Guides/Offline_and_background_operation)
- [WICG: WebCrypto modern algorithms implementation status](https://github.com/WICG/webcrypto-modern-algos/issues/25)
