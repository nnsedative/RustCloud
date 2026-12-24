# RustCloud Online Users Presence Worker

Minimal HTTPS heartbeat backend for RustCloud's **Online Users** social presence feature.

## Privacy Guarantees
- Does **not** collect or expose user IP addresses.
- Does **not** accept SoundCloud OAuth tokens or private credentials.
- Stores only an anonymous random `install_id`, public display name, optional `sndcdn.com` avatar URL, and optional public track activity with a **110-second TTL**.
- Invisible Mode in RustCloud calls `POST /v1/leave` and halts heartbeats.

## Deploy (Cloudflare Workers Free Tier)
1. Install Wrangler CLI (`npm i -g wrangler`) and sign in (`wrangler login`).
2. Create a KV namespace:
   ```bash
   wrangler kv namespace create PRESENCE_KV
   ```
   Copy the returned namespace ID into `wrangler.toml`.
3. Deploy:
   ```bash
   wrangler deploy
   ```
4. Paste the deployed `https://rustcloud-presence.<your-subdomain>.workers.dev` URL into **RustCloud → Settings → Privacy → Presence server URL** (or set `RUSTCLOUD_PRESENCE_URL` at compile time).
