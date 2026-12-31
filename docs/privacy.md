# Privacy

The Gentle Shell desktop app and its server send no telemetry or crash reports of their own. The agents you run in it use **Gentle AI, which sends anonymous usage telemetry by default**. You can [turn it off](#gentle-ai-telemetry).

Every connection below also shows your IP address to the service that receives it, as with any web request.

## Gentle AI telemetry

Gentle AI sends a random install ID with an install event and a daily heartbeat, and one usage event per agent reply (provider, model, tokens, error category, and duration) without that ID. It sends no prompts, replies, code, or file paths. [Gentle AI's privacy policy](https://github.com/Gentleman-Programming/gentle-ai/blob/main/docs/privacy.md) has the full list, where it goes, and how long it is kept.

To turn it off, use any of these:

- In the Windows installer: tick **Turn off Gentle AI's anonymous usage telemetry**. It sets `GENTLE_AI_TELEMETRY=0` for your user, which also covers other installs of Gentle AI and stays after uninstalling. Delete that variable to turn telemetry back on.
- In the app, with an agent tab open: **Configuration → General → Diagnostics → Send usage telemetry**.
- Set `GENTLE_AI_TELEMETRY=0` or `DO_NOT_TRACK=1` before starting the app.
- Run `gentle-ai telemetry disable`.

## Connections the app makes on its own

| When | What is sent | Where |
| --- | --- | --- |
| At startup, at most every 6 hours (release builds) | The app version, to look for an update | GitHub |
| Windows and Linux, when the server file is missing | A download request for the same version | GitHub |
| Windows, at startup, when the terminals' pseudoconsole files are missing (installed release builds, in a folder the app can write to); each version downloads them at most once, and a download that fails is tried again at the next start | A download request for the same version | GitHub |
| When Git history is shown with author avatars | Commit authors' email addresses to GitHub, and a hash of them to Gravatar | GitHub, Gravatar |
| When you open **Configuration → Updates** | Requests for the latest versions and release notes | npm, GitHub |
| When you open **Usage**, with some versions of Gentle Shell | Your sign-in token for that provider, to read your own usage | ChatGPT, NaN Builders |
| At startup, if you saved remote machines | A connection to each of them | The machines you added |

There is no setting to turn off the update check, the downloads of missing files or the avatars yet. App updates install only when you click.

## Things you start

| Feature | What leaves your computer | Where it goes |
| --- | --- | --- |
| Agents | Your prompts, and the files and output the agent uses | The AI provider you chose |
| Setup and optional tools | Download requests | Node.js, npm, GitHub, Homebrew, Adoptium, and other publishers |
| Contribution calendar from GitHub | Your Git email or GitHub user | GitHub |
| In-app browser, HTML panels, and theme links | Whatever the page you or an agent opens requests | That site |
| Phone notifications | Session title, status, and machine name. Web Push is encrypted end to end; ntfy is not, and with Tailscale it also carries a link with the host name and the machine and session IDs | Google or Apple, or your ntfy server |
| Crash report | Nothing until you click **Report**. You can edit the title and text first; GitHub receives them when its draft page opens | GitHub |
| Engram with a remote `ENGRAM_URL` | Your memory requests and its token | The server you set |

Those services apply their own privacy policies, including [GitHub](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement) and [Gravatar](https://automattic.com/privacy/).

## Your data

The app keeps its settings, logs, and themes on your computer. Gentle Shell keeps your sessions and sign-ins in its own folder, `~/.gentle-shell` by default, or in `~/.pi/agent` if you linked it to Pi. The copy Gentle AI installs uses `~/.local/share/gentle-shell` or, on Windows, `%LOCALAPPDATA%\gentle-shell`. These are the defaults: environment variables can change them. Uninstalling the app leaves these folders in place: see [Uninstall](install.md#uninstall) to delete them.
