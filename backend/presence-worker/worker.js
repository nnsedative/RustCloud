// Minimal, privacy-preserving Online Users backend for RustCloud (Cloudflare Worker + KV).
// - Zero IP addresses logged or returned
// - Zero SoundCloud access tokens accepted or stored
// - Auto-expiring TTL records (110s) so offline users disappear cleanly without WebSockets

const TTL_SECONDS = 110;
const INDEX_KEY = "presence:active_ids";

function sanitizeStr(val, maxLen) {
  if (typeof val !== "string") return "";
  return val.replace(/[\u0000-\u001F\u007F]/g, "").trim().slice(0, maxLen);
}

function sanitizeAvatar(url) {
  const s = sanitizeStr(url, 320);
  if (!s) return null;
  try {
    const u = new URL(s);
    if (u.protocol !== "https:") return null;
    const h = u.hostname.toLowerCase();
    if (h === "sndcdn.com" || h.endsWith(".sndcdn.com")) return s;
  } catch {}
  return null;
}

function jsonResp(data, status = 200) {
  return new Response(JSON.stringify(data), {
    status,
    headers: {
      "Content-Type": "application/json; charset=utf-8",
      "Cache-Control": "no-store",
    },
  });
}

async function listOnline(env) {
  const idsRaw = await env.PRESENCE_KV.get(INDEX_KEY, "json");
  const ids = Array.isArray(idsRaw) ? idsRaw.slice(0, 128) : [];
  const users = [];
  const aliveIds = [];
  for (const id of ids) {
    const rec = await env.PRESENCE_KV.get(`presence:u:${id}`, "json");
    if (rec && rec.display_name) {
      aliveIds.push(id);
      users.push({
        id: id.slice(0, 12),
        display_name: rec.display_name,
        avatar_url: rec.avatar_url || null,
        activity: rec.activity || null,
      });
    }
  }
  if (aliveIds.length !== ids.length) {
    await env.PRESENCE_KV.put(INDEX_KEY, JSON.stringify(aliveIds));
  }
  return { online_count: users.length, users: users.slice(0, 64) };
}

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (request.method === "POST" && url.pathname === "/v1/heartbeat") {
      let body;
      try {
        body = await request.json();
      } catch {
        return jsonResp({ error: "Invalid JSON" }, 400);
      }
      const installId = sanitizeStr(body.install_id, 48).replace(/[^a-zA-Z0-9_-]/g, "");
      if (installId.length < 8) return jsonResp({ error: "Invalid install_id" }, 400);

      const displayName = sanitizeStr(body.display_name, 48) || `Listener #${installId.slice(0, 4)}`;
      const avatarUrl = sanitizeAvatar(body.avatar_url);
      let activity = null;
      if (body.activity && typeof body.activity === "object") {
        const title = sanitizeStr(body.activity.title, 80);
        const artist = sanitizeStr(body.activity.artist, 56);
        if (title) activity = { title, artist };
      }

      await env.PRESENCE_KV.put(
        `presence:u:${installId}`,
        JSON.stringify({ display_name: displayName, avatar_url: avatarUrl, activity }),
        { expirationTtl: TTL_SECONDS }
      );

      const idsRaw = await env.PRESENCE_KV.get(INDEX_KEY, "json");
      const ids = Array.isArray(idsRaw) ? idsRaw : [];
      if (!ids.includes(installId)) {
        ids.unshift(installId);
        await env.PRESENCE_KV.put(INDEX_KEY, JSON.stringify(ids.slice(0, 128)));
      }

      const state = await listOnline(env);
      return jsonResp(state);
    }

    if (request.method === "POST" && url.pathname === "/v1/leave") {
      let body;
      try {
        body = await request.json();
      } catch {
        return jsonResp({ error: "Invalid JSON" }, 400);
      }
      const installId = sanitizeStr(body.install_id, 48).replace(/[^a-zA-Z0-9_-]/g, "");
      if (installId) {
        await env.PRESENCE_KV.delete(`presence:u:${installId}`);
        const idsRaw = await env.PRESENCE_KV.get(INDEX_KEY, "json");
        if (Array.isArray(idsRaw)) {
          await env.PRESENCE_KV.put(
            INDEX_KEY,
            JSON.stringify(idsRaw.filter((x) => x !== installId))
          );
        }
      }
      return jsonResp({ ok: true });
    }

    if (request.method === "GET" && url.pathname === "/v1/online") {
      return jsonResp(await listOnline(env));
    }

    return jsonResp({ error: "Not found" }, 404);
  },
};
