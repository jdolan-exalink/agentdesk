# Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io),
certificate by [SignPath Foundation](https://signpath.org).

## What is signed

Only the Windows binaries built by GitHub Actions from this public repository
(`.github/workflows/build-windows.yml`) on a release tag `v*`:

- `agentdesk-desktop` / `agentdesk-setup` — AgentDesk desktop client and installer
- `agentdesk-quicksupport` — QuickSupport (one-off support sessions)
- `agentdesk-host` — unattended host for Windows

Binaries built anywhere else are never submitted for signing. Third-party
libraries are included as they come from crates.io; we do not sign upstream
projects.

## Team roles

- **Committers and reviewers:** the repository owner,
  [jdolan-exalink](https://github.com/jdolan-exalink). Changes from anyone else arrive as pull requests and are reviewed by a
  committer before they are merged.
- **Approvers:** Juan ([jdolan-exalink](https://github.com/jdolan-exalink)).
  Every signing request is approved manually in SignPath, one release at a time.

All team members use multi-factor authentication on GitHub and SignPath.

## Privacy

See the [privacy policy](PRIVACY.md).
