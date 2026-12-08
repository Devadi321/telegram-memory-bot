# Telegram Memory Bot 🤖🧠

Your 9th Rust project — the vector-memory-brain, on Telegram. No n8n,
no server framework, no crates. Just a Rust binary that long-polls
Telegram and calls the brain. (This is "option 3" from the n8n question:
skip n8n, build the automation in Rust.)

## What it does

Message it from your phone like you message a person:

```
how much does Anand owe me?
→ 🧠 1. [0.3561] #44 Anand owes me 800 rupees, with a daily reminder...

remember Anand paid back 400 rupees
→ ✅ remembered #69

/stats     → how many memories, index shape
/list      → newest memories
/forget 44 → delete one memory
```

Locked to your Telegram id (946473817) — anyone else is silently ignored.

## Setup (one-time, 2 minutes, your step)

1. Telegram → `@BotFather` → `/newbot` → pick a name → copy the token.
2. Either:
   ```sh
   export MEMORY_BOT_TOKEN=<paste the token>
   ```
   or save `bot-config.json` next to the binary:
   ```json
   {"telegram_token": "<paste the token>"}
   ```
   Never share that file or token.

## Run it

```sh
cargo run --release -- run          # needs MEMORY_BOT_TOKEN set
./target/release/telegram-memory-bot --selftest   # no Telegram needed
cargo test                          # 5 unit tests
```

It finds the brain by itself: it looks for the sibling project
`../vector-memory-brain/target/release/vector-memory-brain` and its
`memories.db`. Override with `VECMEM_BIN` / `VECMEM_DB` env vars.

## Put it on the VPS (so it runs 24/7 like autopost)

```sh
# from this machine:
scp target/release/telegram-memory-bot \
    ../vector-memory-brain/target/release/vector-memory-brain \
    ../vector-memory-brain/memories.db \
    ubuntu@<vps>:/home/ubuntu/memory-bot/

# on the VPS, /etc/systemd/system/memory-bot.service:
[Unit]
Description=Telegram memory bot
After=network-online.target

[Service]
WorkingDirectory=/home/ubuntu/memory-bot
Environment=MEMORY_BOT_TOKEN=<token>
ExecStart=/home/ubuntu/memory-bot/telegram-memory-bot run
Restart=always

[Install]
WantedBy=multi-user.target
```

Then `sudo systemctl enable --now memory-bot`. The binary only needs
`curl` on the machine (std Rust has no TLS, same trick as autopost).

## Verified

- `cargo test` — 5/5 pass, zero warnings: JSON parsing, update parsing
  (owner vs stranger), remember/recall roundtrip through the real brain,
  helpful reply on an empty brain.
- `--selftest` — 5/5 fake updates handled on a throwaway brain: /start,
  remember, recall (Anand memory top-1, 0.4745), stranger ignored,
  /stats. Real brain untouched.
- Live recall against the seeded brain: "how much does Anand owe me"
  → #44 top-1 (0.3561), 65 memories intact.

## Honest limits

- **Needs a bot token** — only you can create it in BotFather. Until
  then it runs `--selftest` only; it cannot receive real messages.
- **Long polling, not webhooks** — simple and VPS-friendly, but replies
  take up to ~30s worst case (usually 1–2s).
- **Text only for now** — photos and voice notes are ignored (no
  transcription wired in yet). That's the natural next step: voice
  note → transcribe → remember.
- One user only (you). Adding a second person means changing `OWNER_ID`.
