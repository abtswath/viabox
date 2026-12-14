# ViaBox

ViaBox is a [sing-box](https://github.com/SagerNet/sing-box) GUI for Windows and Linux, built with Rust and [gpui-kit](https://crates.io/crates/gpui-kit).

## Features

- Import sing-box JSON, Clash YAML and plain or Base64-encoded share links.
- Combine nodes from multiple subscriptions in one strategy group and test latency and download speed.
- Configure routing, DNS, hosts and TUN in the GUI, with custom JSON for advanced options.
- Update subscriptions and rule sets on a schedule.
- Inspect live connections and logs. Review local traffic by domain, node, rule or executable path.

## Download

Visit [GitHub Releases](https://github.com/abtswath/viabox/releases) to download.

On Linux, the DEB and RPM packages request TUN permission on demand. The portable tar.gz requires existing TUN permissions.

## License

[GPL-3.0-only](LICENSE)
