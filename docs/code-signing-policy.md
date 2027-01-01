# Code signing policy

> [!IMPORTANT]
> **Current status:** Gentle Shell GPUI is preparing its application to the [SignPath Foundation](https://signpath.org/) open-source program. It has not been accepted yet, and published Windows files are **not** Authenticode-signed today. The rules below apply to every release signed with that certificate.

Once accepted: free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

## What gets signed

Only the Windows `x86_64` files that this project builds from this repository on GitHub Actions:

- `gentle-shell-gpui.exe`, the desktop app
- `gentle-shell-server.exe`, the server its agents run in
- `gentle-shell-gpui-<version>-windows-x86_64-setup.exe`, the installer

The app also ships `conpty.dll` and `OpenConsole.exe`, Microsoft's redistributable pseudoconsole, exactly as Microsoft signed them.

Third-party binaries are never signed as Gentle Shell, and neither are files you build yourself.

The certificate is issued to SignPath Foundation, so Windows will show **SignPath Foundation** as the publisher.

## Team roles

| Role | Members |
| --- | --- |
| Committers and reviewers | [@Alan-TheGentleman](https://github.com/Alan-TheGentleman), [@ismaelosuna7824](https://github.com/ismaelosuna7824), [@decode2](https://github.com/decode2), [@egdev6](https://github.com/egdev6), [@ElCaaarnal](https://github.com/ElCaaarnal), [@dnlrsls](https://github.com/dnlrsls), [@barbatdev](https://github.com/barbatdev), [@Mayloparra24](https://github.com/Mayloparra24) |
| Approvers | [@Alan-TheGentleman](https://github.com/Alan-TheGentleman) |

- Changes proposed by anyone outside the team are reviewed by a team member before they are merged.
- An approver manually approves every production signing request.
- Team members must use multi-factor authentication on GitHub and, if they have an account there, on SignPath.

How pull requests are checked: [Security](security.md).

## Privacy policy

See [Privacy](privacy.md) for the network connections Gentle Shell makes and how to turn off telemetry.

## Uninstall

See [Uninstall](install.md#uninstall).

## Report a problem

If a signed file looks suspicious or breaks this policy, open an [issue](https://github.com/Gentleman-Programming/gentle-shell-gpui/issues) or write to SignPath at support@signpath.io. Report vulnerabilities [privately](../SECURITY.md).
