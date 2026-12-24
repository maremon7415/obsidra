# Security

## Reporting a problem

Please report it in private through [GitHub's form](https://github.com/maremon7415/obsidra/security/advisories/new), not as a public issue. Say which version you use, what somebody could do with the problem, and how to see it.

Fixes are made for the newest release only.

## What Obsidra does to stay safe

- **Administrator:** the app never runs as root. A small helper does single file jobs after polkit has asked for a password. It has a closed list of jobs and never runs commands. What it protects against is written at the top of [its source](crates/obsidra-admin/src/main.rs).
- **Foreign files:** outside programs that make thumbnails or read documents run in a sandbox when `bubblewrap` is installed.
- **Letters and web pages:** nothing in them is loaded from the internet.
- **Films and playlists:** mpv’s library follows no addresses in them. GStreamer, which plays where mpv is missing and in the AppImage, may.
- **Git:** programs that a repository names in its own settings (hooks, filters, viewers) are not run when you look at its folder.
- **Archives:** nothing is written outside the folder you extract to, and links that lead out of it are left out.
- **Network:** Obsidra listens only while you share or receive something. The address of "Share by link" contains a random key, but the connection is plain HTTP: use it in networks you trust.
