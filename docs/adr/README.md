# Architecture decision records

| ADR | Title | Status |
| --- | --- | --- |
| [0001](0001-ranking-weights.md) | Deterministic ranking weights and score range | accepted |
| [0002](0002-cargo-install-packaging.md) | Use cargo install for M0 packaging | superseded by [0011](0011-prebuilt-release-binaries.md) |
| [0003](0003-observed-add-set-removals.md) | Track observed add operations for label and dependency removals | accepted |
| [0004](0004-sync-identities.md) | Keep relay identifiers separate from the local op log | accepted |
| [0005](0005-account-identity-and-inbox.md) | Give each account one person ID and one Inbox | superseded by [0022](0022-restamp-the-actor-when-a-store-joins-an-account.md) |
| [0006](0006-move-tasks-by-copy.md) | Move tasks between projects by copy and close | accepted |
| [0007](0007-task-names.md) | Name tasks with a project key and a stored number | accepted |
| [0008](0008-macos-secret-file-default.md) | Keep device secrets in a file by default on macOS | accepted |
| [0009](0009-two-character-project-keys.md) | Require at least two characters in new project keys | accepted |
| [0010](0010-separate-config-and-data-paths.md) | Keep config and data in separate directories | accepted |
| [0011](0011-prebuilt-release-binaries.md) | Release prebuilt binaries with dist | accepted |
| [0012](0012-shared-app-crate-and-hosted-tui.md) | Share an application crate and host the TUI in the tracker binary | accepted |
| [0013](0013-task-set-clears.md) | Tell a cleared field from an unchanged one in task.set | proposed |
| [0014](0014-sharing-before-web-ui.md) | Build sharing before the web UI | accepted |
| [0015](0015-share-codes-identify-people.md) | Identify people by share code, not by email | accepted |
| [0016](0016-owner-signed-roster-and-envelope-authorship.md) | Keep membership in an owner-signed roster and prove authorship with the envelope signature | accepted |
| [0017](0017-one-hybrid-encryption-key-per-account.md) | Give each account one hybrid encryption key, using X-Wing | accepted |
| [0018](0018-text-accepted-in-names-titles-and-labels.md) | Say which text names, titles and labels accept | accepted |
| [0019](0019-signed-cut-with-a-manifest-of-envelope-digests.md) | Close a key epoch with a signed cut that lists its envelopes | accepted |
| [0020](0020-account-signed-device-list-and-rekey.md) | Remove a device with an account-signed device list, then new keys for the remaining devices | accepted |
| [0021](0021-the-stream-owner-cuts-a-removed-device.md) | The owner of a stream cuts a removed device's envelopes, and a retirement makes no cut | accepted |
| [0022](0022-restamp-the-actor-when-a-store-joins-an-account.md) | Restamp a store's own ops with the account's person when it joins an account | accepted |
