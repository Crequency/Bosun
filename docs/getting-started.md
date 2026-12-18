# Get started with Bosun

Bosun 1.1.0 Alpha targets **Windows 11 x64**. The application interface currently uses Simplified Chinese.

1. Open [Bosun 1.1.0 Alpha 1](https://github.com/Crequency/Bosun/releases/tag/v1.1.0-alpha.1).
2. Run `Bosun-1.1.0-alpha.1-win64-setup.exe` for a per-user installation, or extract
   `Bosun-1.1.0-alpha.1-win64-portable.zip` and start `Bosun\bosun.exe`. The portable ZIP skips
   installation and still stores user settings in `%USERPROFILE%\.bosun`.
3. Open a folder, split the view from its toolbar and use the workspace control beside the Bosun
   logo to save layouts. Use `Ctrl+E` for global search and `Ctrl+Shift+P` for commands.

| Feature | Requirement |
| --- | --- |
| Browsing, tabs, split views and file operations | Windows 11 x64 |
| Media preview, Monaco editing and Git diff | [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) |
| Indexed global and recursive folder search | [Everything](https://www.voidtools.com/downloads/) 1.4.1 or later, running with IPC enabled |
| Git workspace and history | [Git for Windows](https://git-scm.com/download/win), with `git.exe` on `PATH` |

File-list search can filter the active directory without Everything. Type in the file list to start,
or use the `everything://` prefix to search subdirectories when Everything is available.

## Verify or remove a download

The first alpha binaries are unsigned. Compare the download with the SHA-256 manifest attached
to the same release before running it. In PowerShell, use `Get-FileHash -Algorithm SHA256 <download>`.
A checksum checks the downloaded bytes against the published manifest.

Use **Settings → Apps → Installed apps** to uninstall an installed copy, or remove the extracted
folder for a portable copy. Settings and workspaces remain in `%USERPROFILE%\.bosun` separately.
The Rust alpha and legacy Qt versions use different settings layouts. Keep a backup before
replacing an existing installation, and use the portable build to evaluate the alpha alongside it.

For known limits or feedback, read the [alpha release notes](releases/v1.1.0-alpha.1.md) or
[open a bug report](https://github.com/Crequency/Bosun/issues/new?template=bug_report.yml).
