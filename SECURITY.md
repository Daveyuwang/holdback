# Security

holdback exists to keep private values on your machine, so a value that leaves it is a security bug.

## Reporting

Report a leak, a way around the redaction, or a way to read values from the local process through GitHub's
private vulnerability reporting on this repository ("Report a vulnerability" under the Security tab). Do not
open a public issue for these.

Include the holdback version (`holdback --version`), the mode (proxy or hook), the agent and its version, and
the smallest input that shows the problem. Use made-up values. `holdback review --masked` output and, in hook
mode, the lines of `sightings.log` hold only shapes and are safe to attach.

## What counts

- A value that holdback detected but that still reached the provider.
- A way for a web page or another user on the machine to read values from the local process.
- A way for content the agent reads to make holdback restore a value where it should not.

For a missed detection or a wrong replacement, open a [regular issue](https://github.com/Daveyuwang/holdback/issues/new/choose)
with a made-up example. The user guide describes [detector limits](docs/usage.md#limits) and
[which channels Claude Code hooks cover](docs/usage.md#hook-mode-for-the-desktop-app).
