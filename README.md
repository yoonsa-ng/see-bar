<p align="center"><img src="docs/icon.svg" alt="See Bar icon" width="96"></p>

<h1 align="center">See Bar</h1>

<p align="center"><b>Your AI usage and API keys, in a bar on the left edge of your screen.</b><br>
For Windows 10 and 11.</p>

<p align="center"><i>Every time I needed an API key, I had forgotten where I saved it. I cursed. Many, many times.<br>
Hence the name. (Korean speakers, say it out loud.)</i></p>

<p align="center"><a href="../../releases/latest"><b>Download</b></a></p>

<p align="center"><img src="docs/panel.png" alt="The See Bar panel: Antigravity limits at the top, then a list of API keys with what is left and what was used in 7 days" width="360"></p>
<p align="center"><sub>Example data. Every key shown is fake.</sub></p>

## What it does

- **Shows what is left.** Each API key gets a row with its balance or limit and its use over the last 7 days.
- **Shows your plan limits.** Claude (Pro / Max), Antigravity, Codex and GitHub Copilot rows show how much is used and
  when it resets. No key needed.
- **Keeps your keys.** Keys are encrypted on your PC. Copying or revealing one asks for Windows Hello. It takes any
  API key, not only AI ones: add a website and the row gets its logo.
- **Gives your apps one address.** [API Relay](#api-relay-one-address-for-your-apps) sends each request to your first
  model, and moves to the next when its credits run out. Your other PCs can use it too.
- **Stays out of the way.** It reserves its own strip, so maximized windows stop beside it. It can also fold into a thin
  tab, or hide in the tray.
- **Warns you.** Set a low-balance threshold per key: the row turns amber and you get one notification.

## What it can track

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

Open a key to find a link to its billing page, for when you need to top up. It opens in your own browser.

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

Click **+ API Relay** above your keys (it is also in Settings). Put your keys and models in order, turn it on, and point
any app that takes an OpenAI-compatible address at See Bar: **URL** and **Key** on that row copy what the app needs.
Requests go to your first model; when its credits run out, See Bar moves to the next and tells you.

- It does chat completions, streaming included. It can't move an answer that has already started.
- It has its own password. Any program with that password can spend your credits.
- It listens on this PC only (`127.0.0.1`), unless you turn on **Let other PCs on my network use it**. Then PCs on your
  home network or Tailscale can use it too, with the same password. Home network traffic isn't encrypted; Tailscale's is.
- Prompts and answers pass through and are never stored.
- The row shows what went through it in the last 7 days. Some providers, such as AI/ML API
  and OpenRouter, say what each reply cost; for the others See Bar estimates it (≈) from token counts and list prices.
  Only counts and costs are kept, for 31 days.
- Subscriptions and plan keys (Claude, Codex, OpenCode Go, MiniMax plans) don't work here. A key that needs Windows Hello
  is skipped while See Bar is locked.
- The next model may answer differently, or not support a tool or setting your app uses.

## Your keys stay on your PC

- Keys are encrypted with Windows DPAPI, tied to your Windows account. You can also bind a key to Windows Hello, so it
  can't be decrypted without your face, fingerprint or PIN.
- There is no account, no cloud and no telemetry. Each key is sent only to the provider it belongs to, to read its
  usage, or to answer your apps if you turn on API Relay. Keys under "Any other API" are never sent anywhere, unless
  you give API Relay an address for them.
- If you give an API a website, See Bar visits that site for its logo, without your key, and keeps the logo on your PC.
- A copied key is kept out of clipboard history and cleared after 30 seconds (you can change that).
- Once saved, a key never goes back to the interface unless you choose to reveal it.
- To move to another PC, export an encrypted file protected by a passphrase.

Your data is in `%LOCALAPPDATA%\ng.yoonsa.seebar`. Uninstalling keeps it unless you tick "Delete the application data".

## Install

Download the installer from [Releases](../../releases/latest) and run it. No admin rights needed. It isn't code-signed,
so Windows SmartScreen asks once: **More info → Run anyway**.

## Build it yourself

You need [Node.js](https://nodejs.org), [Rust](https://rustup.rs) and the
[Tauri prerequisites](https://tauri.app/start/prerequisites/) for Windows.

```powershell
npm install
npm run tauri dev -- -- --no-dock   # a floating window with hot reload
npm run tauri build                 # the installer, in src-tauri/target/release/bundle/nsis
cd src-tauri; cargo test            # the tests
```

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
