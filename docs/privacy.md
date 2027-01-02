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
| Windows, at startup, when the terminals' pseudoconsole files are missing (installed builds, any build not run from a Cargo `target` folder, in a folder the app can write to); each version downloads them at most once, and a download that fails is tried again at the next start | A download request for the same version | GitHub |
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

## Subscription agents

Gentle Shell is independent and is not endorsed by Anthropic or Google. It runs the official, unmodified Claude Code CLI (`claude`) and connects to the official Antigravity CLI (`agy`) through the Agent Client Protocol (ACP). Use the program’s own sign-in on the computer that runs the session, including for a remote workspace. Guests who control agents can run tasks using accounts signed in on that computer, including through delegated roles. Those tasks can consume the account holder’s quota or incur charges. Network access does not verify who owns a provider account. On a shared computer, run separate server instances under separate operating system accounts and restrict access to each instance. Don’t give guests access to your subscription, extract or share credentials, or turn the connection into a proxy for API requests.

- **Before sending a task**, check the provider and the agent’s permissions. Agents differ in what they can do without asking. Tools can read and edit files and run commands on the session computer. Your prompts, relevant file contents and tool results go to the provider. Only open projects you trust and include material you can share.
- **Your memories.** What Claude or Antigravity finds in Engram (sessions, your prompts and what was saved) goes to its provider with the conversation. Engram's plugin for Claude can also give it the project's recent memories when a conversation starts, is resumed or is compacted. That plugin also saves your prompts in Claude's conversations in Engram: on the computer that runs the session, or on the server of `ENGRAM_URL` when you set it. Without the plugin, they aren't saved by themselves.
- **When switching providers in a tab**, the new agent receives conversation history. Start a new tab instead if you want to keep that history separate.
- **For roles and reviews**, check the models in **Profiles**. A subagent or reviewer can receive instructions, code and changes from another provider’s session. Its results can go back to the main agent’s provider. Claude Code can run roles and reviews. Antigravity can run roles but not Gentle Shell reviews, which require tools to be off.
- **For charges and limits**, check your provider’s plan and usage settings. Roles and reviews also use the selected models. An API key uses separate billing, not the subscription allowance.

Under the applicable terms, you’re responsible for your own use and misuse of each service, the access you grant and the actions you authorize. If a role or review uses another provider, check that provider’s terms and privacy policy too.

**Claude Code.** We recommend using one Claude account at a time. If you have separate work and personal accounts, choose the one for the task. Don’t rotate accounts to bypass limits. Check [which terms apply](https://code.claude.com/docs/en/legal-and-compliance): [personal use](https://www.anthropic.com/legal/consumer-terms) or [business and API use](https://www.anthropic.com/legal/commercial-terms). See also [Anthropic’s usage policy](https://www.anthropic.com/legal/aup) and [privacy policy](https://www.anthropic.com/legal/privacy).

**Antigravity.** See [Google’s terms](https://policies.google.com/terms), [Antigravity’s additional terms, especially sections 3–6 and 8](https://antigravity.google/terms) and [Google’s privacy policy](https://policies.google.com/privacy). Depending on your plan and settings, Google may store and review interactions to improve its services. Check your Antigravity data settings before sharing code. Turning off Gentle AI telemetry does not change provider settings.

## Your data

The app keeps its settings, logs, and themes on your computer. Gentle Shell keeps your sessions and sign-ins in its own folder, `~/.gentle-shell` by default, or in `~/.pi/agent` if you linked it to Pi. The copy Gentle AI installs uses `~/.local/share/gentle-shell` or, on Windows, `%LOCALAPPDATA%\gentle-shell`. These are the defaults: environment variables can change them. Uninstalling the app leaves these folders in place: see [Uninstall](install.md#uninstall) to delete them.
