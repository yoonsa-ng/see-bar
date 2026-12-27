<p align="center"><img src="docs/icon.svg" alt="See Bar icon" width="96"></p>

<h1 align="center">See Bar</h1>

<p align="center"><b>Your AI usage and API keys, in a bar on the left edge of your screen.</b><br>
For Windows 10 and 11, Mac (beta) and Linux (beta).</p>

<p align="center"><i>Every time I needed an API key, I had forgotten where I saved it. I cursed. Many, many times.<br>
Hence the name. (Korean speakers, say it out loud.)</i></p>

<p align="center"><a href="../../releases/latest"><b>Download</b></a> · Free, open source, no account</p>

<p align="center"><img src="docs/demo.gif" alt="A 24-second demo: See Bar opens beside a window, copies a key, shows what is left, moves API Relay to the next model when credits run out, and folds into a thin tab" width="900"></p>
<p align="center"><sub>Example data. The window beside See Bar is drawn for the demo.</sub></p>

## What it does

- **Shows what is left.** Each API key gets a row with its balance or limit and its use over the last 7 days.
- **Shows your plan limits.** Claude (Pro / Max), Antigravity, Codex and GitHub Copilot rows show how much is used and
  when it resets. No key needed.
- **Keeps your keys.** Keys are encrypted on your computer. Copying or revealing one asks for Windows Hello, for Touch ID
  or your password on a Mac, and for your password on Linux. It takes any API key, not only AI ones: add a website and
  the row gets its logo.
- **Gives your apps one address.** [API Relay](#api-relay-one-address-for-your-apps) sends each request to your first
  model, and moves to the next when its credits run out. Your other PCs can use it too.
- **Stays out of the way.** It reserves its own strip, so maximized windows stop beside it. It can also fold into a thin
  tab, or hide in the tray. A Mac doesn't let apps reserve a strip, so there it floats over your windows: fold it or hide
  it when you need the room.
- **Warns you.** Set a low-balance threshold per key: the row turns amber and you get one notification.

## What it can track

<p align="center"><img src="docs/panel.png" alt="The See Bar panel: Claude and Antigravity limits at the top, then API Relay, then a list of API keys with what is left and what was used in 7 days" width="360"></p>
<p align="center"><sub>Example data. Every key shown is fake.</sub></p>

| Service | What you see | What it needs |
| --- | --- | --- |
| Claude plan (Pro / Max) | 5-hour and weekly limits | Claude Code (desktop app or terminal) |
| Antigravity plan | 5-hour and weekly limits | The Antigravity CLI (`agy`), signed in |
| Codex (ChatGPT plan) | The limits your plan has, such as 5-hour and weekly | The Codex app or CLI, signed in with ChatGPT |
| GitHub Copilot | This month's allowance | The Copilot CLI, signed in |
| OpenCode | Estimated spend per model, 7 and 30 days | OpenCode |
| OpenCode Go | 5-hour, weekly and monthly limits | The Go API key |
| MiniMax M Plan / Token Plan | 5-hour and weekly limits | The plan's API key, not a pay-as-you-go one |
| OpenRouter, AI/ML API | Balance or limit, and use | The API key |
| DeepSeek, ElevenLabs | Balance; use is worked out from its changes | The API key |
| OpenAI, Anthropic, xAI | Your organization's spend | A separate admin key |
| Cloudflare | Usage charges, or AI Gateway credits | An API token with Billing Read or AI Gateway Read. Other tokens, such as DNS ones, are checked and kept |
| Gemini, Mistral, Groq, Together, Fireworks, Perplexity, Cohere, Meta | A balance you type in | Nothing: they have no billing API for keys |
| Any other API | Its website's logo, and a balance if you type one in | The key; the website is optional |

Adding a key? Its page links to where you get one. Open a saved key to find a link to its billing page, for when you need
to top up. Links open in your own browser.

**How the plan rows work**

- **Claude:** See Bar adds a small plugin to Claude Code (`~/.claude/skills/see-bar-usage`). After each reply it passes
  your limits to the bar. It starts with new Claude Code sessions. **Disconnect Claude Code** in the row removes it; do
  that before uninstalling.
- **Antigravity, Codex and Copilot:** See Bar asks each tool's own official program (`agy -p "/usage"`,
  `codex app-server`, `copilot --headless`) for your limits. That spends no quota, and See Bar never reads their
  sign-ins. Sign in to the Antigravity CLI with the same Google account as the Antigravity app.
- **OpenCode:** See Bar runs `opencode stats`, which adds up OpenCode's own price estimates for its use on this PC. Keys
  you use in OpenCode show their share too. That includes services with no billing API, such as Meta.

## API Relay: one address for your apps

Set your AI apps up once, with one address and one key. API Relay sends each request to your first model. When that
one's credits run out, See Bar moves to the next and tells you.

<p align="center"><img src="docs/api-relay.png" alt="The API Relay page: a switch to turn it on, an ordered list of three models, a table of replies and spend per model over 7 days, network access turned on, and the addresses to copy for this PC, other PCs and Tailscale, with the key" width="360"></p>
<p align="center"><sub>Example data, addresses included.</sub></p>

1. Click **+ API Relay** above your keys (it is also in Settings).
2. Add the models to use, in order, and turn it on.
3. In any app that takes an OpenAI-compatible address, fill in:

| In the app | What to put |
| --- | --- |
| Base URL | Click **URL** on the API Relay row to copy it. On this PC it is `http://127.0.0.1:7325/v1` |
| API key | Click **Key** on the same row |
| Model | `see-bar` |

**Use it from your other PCs.** Turn on **Let other PCs on my network use it**. **URL** then copies your home network
address, and a **Tailnet** button copies your Tailscale one if you have it. Home network traffic isn't encrypted;
Tailscale's is. This PC has to be on, with See Bar running. While the switch is off, only programs on this PC can connect.

**See what it costs.** The row shows what went through API Relay in the last 7 days, and its page splits that by model.
Some providers, such as AI/ML API and OpenRouter, say what each reply cost. For the others See Bar estimates it (≈) from
token counts and list prices.

**Good to know**

- Prompts and answers pass through and are never stored. Only reply counts and costs are kept, for 31 days.
- Anyone who has the key can spend your credits. You can replace it on the API Relay page.
- It does chat completions, streaming included. It can't move an answer that has already started.
- The next model may answer differently, or not support a tool or setting your app uses.
- Subscriptions and plan keys (Claude, Codex, OpenCode Go, MiniMax plans) don't work here. A key that needs Windows Hello
  is skipped while See Bar is locked.

## Your keys stay on your PC

- **On Windows**, keys are encrypted with Windows DPAPI, tied to your Windows account. You can also bind a key to Windows
  Hello, so it can't be decrypted without your face, fingerprint or PIN.
- **On a Mac or Linux**, keys are encrypted with a key kept in your Mac's Keychain or your desktop's keyring. There the
  unlock prompt guards See Bar itself: other programs you run could ask the keyring too.
- There is no account, no cloud and no telemetry. Each key is sent only to the provider it belongs to, to read its
  usage, or to answer your apps if you turn on API Relay. Keys under "Any other API" are never sent anywhere, unless
  you give API Relay an address for them.
- If you give an API a website, See Bar visits that site for its logo, without your key, and keeps the logo on your PC.
- A copied key is kept out of clipboard history and cleared after 30 seconds (you can change that).
- Once saved, a key never goes back to the interface unless you choose to reveal it.
- To move to another PC, export an encrypted file protected by a passphrase.

Your data is in `%LOCALAPPDATA%\ng.yoonsa.seebar`; on a Mac in `~/Library/Application Support/ng.yoonsa.seebar`, and on
Linux in `~/.local/share/ng.yoonsa.seebar`. Uninstalling keeps it. On Windows you can tick "Delete the application data".

## Install

Download the file for your system from [Releases](../../releases/latest).

**Windows:** run the installer. No admin rights needed. It isn't code-signed, so Windows SmartScreen asks once:
**More info → Run anyway**.

**Mac (beta, macOS 13.3 or newer, Apple silicon and Intel):** open the `.dmg` and drag See Bar to Applications. It isn't
signed with an Apple developer account, so the first time macOS refuses to open it: go to **System Settings → Privacy &
Security** and click **Open Anyway**. After an update, your Mac may ask again whether See Bar may use its own key in the
Keychain. It has no Dock icon: look for the eye in the menu bar.

**Linux (beta, 64-bit Intel/AMD):** take the `.deb` for Debian and Ubuntu, the `.rpm` for Fedora and openSUSE, or the
`.AppImage` for others. It needs a keyring (GNOME Keyring or KWallet) and polkit, which most desktops have.

- The AppImage can't bring its own unlock prompt. It asks for an administrator's password, to "run `/usr/bin/true` as
  the super user". That program does nothing; it only proves it's you. The `.deb` and `.rpm` ask properly.
- On GNOME, the tray icon needs the AppIndicator extension. Without it, start See Bar again to bring a hidden panel back.
- On Sway and Hyprland the panel may float instead of reserving its strip.

## Feedback

Something broken, or a service missing? [Open an issue](../../issues/new/choose). Reports from people with Codex,
OpenCode Go or MiniMax plans help most: I don't have those, so I couldn't try them on a real account. The Mac and Linux
versions are new and need testers too.

See Bar is built with [Claude Code](https://claude.com/claude-code). Found a security problem? See [SECURITY.md](SECURITY.md).

## Build it yourself

You need [Node.js](https://nodejs.org), [Rust](https://rustup.rs) and the
[Tauri prerequisites](https://tauri.app/start/prerequisites/) for your system.

```powershell
npm install
npm run tauri dev -- -- --no-dock   # a floating window with hot reload
npm run tauri build                 # the installer, in src-tauri/target/release/bundle
cd src-tauri; cargo test            # the tests
```

- GitHub tests and builds every push for all three systems ([build.yml](.github/workflows/build.yml)).
- Use `--no-dock` while developing: the watcher kills the app on every Rust change, and a docked panel would keep
  resizing your desktop.
- With Rust's GNU toolchain, build in a path without spaces, or set `CARGO_TARGET_DIR` to one.
- Debug builds can run beside an installed copy: set `SEE_BAR_DATA_DIR` to an empty folder, and `CLAUDE_CONFIG_DIR` to
  another one. `SEE_BAR_CLI_DIR` is a folder of stand-ins for the tools above.
- `cargo run --example seed_fake_keys` adds clearly fake keys to that folder; add `-- --clear` to remove them.
  `SEE_BAR_MOCK_ORIGIN=http://127.0.0.1:<port>` sends provider calls to a local mock server.

## License

[GPL-3.0](LICENSE). Company logos are trademarks of their owners and only identify each service
([source](src/assets/logos/README.md)). See Bar isn't affiliated with or endorsed by any of them.
