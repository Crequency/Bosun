# Bosun browser integration

The extension adds **用 Bosun 下载此链接** to HTTP(S) link menus in Chrome and Edge. It sends the selected link to a running Bosun, which shows the host and download directory and waits for confirmation.

1. Open Bosun and check **Settings → Downloads → 接收浏览器发送的链接**.
2. Run `pwsh -File .\browser-extension\register.ps1` from the Bosun installation or portable directory. Use `-Browser Chrome` or `-Browser Edge` to register just one browser for the current Windows user.
3. Open the browser extensions page, enable developer mode and load the `browser-extension` directory as an unpacked extension.
4. Right-click an HTTP(S) link, choose **用 Bosun 下载此链接** and confirm in Bosun. If the extension shows `!`, hover over its toolbar icon for details.

The extension sends the URL only. Use the browser to download links that require browser cookies or authentication.

Remove the unpacked extension and run `pwsh -File .\browser-extension\register.ps1 -Unregister` to remove the current user's registration. Run registration again if you move a portable Bosun installation.

For a source checkout, run `.\scripts\rust-build.ps1 -Release` and supply `-HostPath .\target\release\bosun-native-host.exe`. Start the matching release Bosun before testing.
