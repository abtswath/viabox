# Changelog

## v0.2.4

- Reduced traffic database size and improved multi-day report loading and scrolling.
- Traffic history now uses hourly totals. Expired details are deleted automatically, while node and group lifetime totals are preserved.
- Simplified traffic details by combining entries for the same destination and showing only traffic and share.
- Fixed truncated row numbers in long traffic rankings.

## v0.2.3

- Added alerts for sing-box startup failures and unexpected exits. Alerts appear in the app when focused and as system notifications otherwise.
- Added optional daily log files with a configurable retention limit.
- Fixed AppImage TUN startup when the desktop authentication agent is slow to start and prevented repeated prompts after cancellation.
- Removed the manual traffic compaction button. Expired details are still summarized automatically.
- Disabled DNS server and Hosts fields when custom DNS is off, and the cache capacity field when DNS caching is off.

## v0.2.2

- Fixed a missing tray icon on GNOME when running the Linux AppImage.
- Added an About page in Settings showing the app version, commit hash, build date and target platform.

## v0.2.1

- Added on-demand TUN authorization for the Linux AppImage using pkexec with sudo as a fallback.
- Clarified that quitting ViaBox stops the proxy service.

## v0.2.0

- Upgraded to GPUI Kit 1.0 and the official GPUI runtime.
- Added inline validation messages for form fields.
- Improved log viewer performance with incremental updates.
- Added whole-word search to logs and JSON editors.
- Folded long outbound and rule lists by default in the JSON preview.
- Routed unmatched DNS queries through the configured remote DNS server when a proxy is available.
- Enabled protocol sniffing on all inbounds and intercepted DNS traffic by port 53 or protocol.

## v0.1.0

- Dashboard with real-time traffic, recent connections and engine status.
- Proxy node and strategy group management.
- Remote subscriptions, local configuration files and manual node configuration.
- Support for sing-box JSON, Clash YAML and share link imports.
- Node latency and download speed testing.
- Routing rules and rule-set management.
- Automatic subscription and rule-set updates.
- TUN mode and system proxy support.
- Automatic routing, direct and global proxy modes.
- Configurable DNS, hosts and sing-box JSON extensions.
- Historical traffic statistics by domain, node, rule and process.
- Real-time connection monitoring and management.
- Log viewing, filtering and searching.
- System tray and launch at startup.
- Light and dark themes.
- English and Simplified Chinese localization.
