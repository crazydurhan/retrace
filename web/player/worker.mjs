// The website of Retrace, and the page behind a link to a clip. That page plays a clip that lies in
// its owner's Google Drive, in the browser and inside Discord. Nothing is stored here, and videos do
// not pass through here.
import { REGULAR, SEMIBOLD } from "./fonts.mjs";
import { language, PLAYER_STYLE, playerPage } from "./player.mjs";
import { home, privacy } from "./texts.mjs";

const ID = /^[A-Za-z0-9_-]{20,60}$/;
// Discord shows nothing for larger videos, but a card with the picture if none is offered.
const MAX_IN_CHAT = 100_000_000;
// assets/brand/icon.svg
const ICON = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="9" fill="#1f2625"/><g transform="translate(6.4 6.4) scale(.8)"><path fill="#e6e9e1" d="M6 8.5h52v9L14 27.5h44v9L14 46.5h14v9H6v-9l44-10H6v-9l44-10H6z"/><path fill="#f2c230" d="M28 46.5h11v9H28z"/></g></svg>`;

const source = (id) =>
  `https://drive.usercontent.google.com/download?id=${id}&export=download&confirm=t`;
const api = (id, query) => `https://www.googleapis.com/drive/v3/files/${id}?${query}`;
export const escape = (text) => text.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

// What Google says about a clip that Retrace uploaded, or null. `env.KEY` is a key for the Drive
// API, limited to this page and to Drive, so that everyone may see it in the page.
async function find(id, origin, env) {
  const query = `fields=name,size,mimeType,properties,hasThumbnail,trashed,videoMediaMetadata&key=${env.KEY}`;
  const answer = await fetch(api(id, query), { headers: { Referer: `${origin}/` } });
  if (!answer.ok) return null;
  const clip = await answer.json();
  // Clips from before the mark have the name that Retrace gives to recordings.
  const ours = clip.properties?.retrace || /^\d{4}(-\d\d){2}_\d\d(-\d\d){2}_/.test(clip.name);
  return ours && !clip.trashed && clip.mimeType.startsWith("video/") ? clip : null;
}

// Retrace names a recording after its time and the program, as in
// `2026-12-28_12-38-27_FortniteClient-Win64-Shipping_discord.mp4`.
export function describe(name) {
  const bare = name.replace(/\.[^.]+$/, "");
  const [, date, hour, minute, rest] =
    /^(\d{4}-\d\d-\d\d)_(\d\d)-(\d\d)-\d\d_?(.*)$/.exec(bare) ?? [];
  const title = (rest ?? bare)
    .replace(/(_(trimmed|discord|joined)(_\d+)?)+$/, "")
    .replace(/(Client)?-Win64-Shipping$/i, "");
  return { title: title || "Retrace", when: date ? `${date} ${hour}:${minute}` : "" };
}

async function player(url, id, env, wanted) {
  const clip = await find(id, url.origin, env);
  if (!clip) return missing();
  const { title, when } = describe(clip.name);
  const name = escape(title);
  const file = `${url.origin}/d/${id}.mp4`;
  const { width = 1280, height = 720 } = clip.videoMediaMetadata ?? {};
  // Drive has no picture of a new clip for a while, and a broken one would be remembered.
  const poster = clip.hasThumbnail
    ? `https://drive.google.com/thumbnail?id=${id}&#38;sz=w1280`
    : "";
  const picture = poster && `<meta property="og:image" content="${poster}">\n`;
  const inChat =
    Number(clip.size) <= MAX_IN_CHAT
      ? `<meta property="og:video" content="${file}">
<meta property="og:video:secure_url" content="${file}">
<meta property="og:video:type" content="video/mp4">
<meta property="og:video:width" content="${width}">
<meta property="og:video:height" content="${height}">
<meta name="twitter:card" content="player">`
      : `<meta name="twitter:card" content="summary_large_image">`;
  const nonce = crypto.randomUUID();
  const lang = language(wanted);
  return html(
    `<title>${name} - Retrace</title>
<meta name="robots" content="noindex">
<meta property="og:site_name" content="Retrace">
<meta property="og:title" content="${name}">
<meta property="og:type" content="video.other">
<meta property="og:url" content="${url.origin}/${id}">
${picture}${inChat}`,
    playerPage({
      lang,
      nonce,
      video: escape(api(id, `alt=media&key=${env.KEY}`)),
      drive: `https://drive.google.com/file/d/${id}/preview`,
      picture: poster,
      file: `/d/${id}.mp4`,
      title: name,
      when,
    }),
    200,
    {
      lang,
      style: `:root{--ratio:${width / height}}${PLAYER_STYLE}`,
      allow: `script-src 'nonce-${nonce}'; frame-src https://drive.google.com; `,
    },
  );
}

const missing = () =>
  html(
    `<title>Retrace</title><meta name="robots" content="noindex">`,
    `<main><h1>This clip was not found or is no longer shared.</h1>
<p lang="tr">Bu klip bulunamadı ya da artık paylaşılmıyor.</p></main>`,
    404,
  );

const STYLE = `@font-face{font-family:Barlow;font-display:swap;src:url(/barlow-400.woff2)}
@font-face{font-family:Barlow;font-weight:600;font-display:swap;src:url(/barlow-600.woff2)}
body{margin:0;background:#1f2625;color:#e6e9e1;font:18px/1.55 Barlow,system-ui,sans-serif}
header,main,footer{max-width:720px;margin:0 auto;padding:24px 20px}
header{display:flex;align-items:center;gap:12px;font-size:20px;font-weight:600}
header svg{display:block;width:36px;height:36px;margin-left:-6px}header a{color:inherit;text-decoration:none}
h1{font-size:34px;line-height:1.2;font-weight:600;margin:0 0 16px}
h2{font-size:21px;font-weight:600;margin:32px 0 8px}a{color:inherit;text-underline-offset:3px}li{margin:4px 0}
:focus-visible{outline:2px solid #e6e9e1;outline-offset:2px}
.key{display:inline-block;margin:12px 0;padding:9px 18px 11px;border:0;background:#3c4745;color:#e6e9e1;font:600 16px/1.4 Barlow,system-ui,sans-serif;text-decoration:none;cursor:pointer;box-shadow:inset 0 -2px #151a19}
.key:active{box-shadow:inset 0 2px #151a19}.key.main{background:#d9ddd3;color:#1f2625;box-shadow:inset 0 -2px #a3aea7}.key.main:active{box-shadow:inset 0 2px #a3aea7}
.quiet,footer{color:#a3aea7;font-size:16px}footer a{color:inherit;margin-right:16px}`;

const HOME = { en: "/", tr: "/tr" };
const ISSUES = "https://github.com/crazydurhan/retrace/issues";
const FOOTER = {
  en: `<a href="/privacy">Privacy</a><a href="${ISSUES}">Report a problem</a>`,
  tr: `<a href="/tr/privacy">Gizlilik</a><a href="${ISSUES}">Sorun bildir</a>`,
};

function html(head, body, status = 200, { lang = "en", style = "", allow = "" } = {}) {
  const page = `<!DOCTYPE html><html lang="${lang}"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width"><meta name="theme-color" content="#f2c230">
<link rel="icon" href="/icon.svg">
${head}
<style>${STYLE}${style}</style></head><body>
<header><a href="${HOME[lang]}" aria-label="Retrace">${ICON}</a><a href="${HOME[lang]}">Retrace</a></header>
${body}
<footer>${FOOTER[lang]}<a href="https://github.com/crazydurhan/retrace">GitHub</a></footer>
</body></html>`;
  return new Response(page, {
    status,
    headers: {
      "Content-Type": "text/html; charset=utf-8",
      "Content-Security-Policy":
        `default-src 'none'; ${allow}media-src https://www.googleapis.com; font-src 'self'; img-src 'self' https://drive.google.com https://lh3.googleusercontent.com; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'`,
      // Google checks for which page the key is used.
      "Referrer-Policy": "strict-origin",
      "X-Content-Type-Options": "nosniff",
    },
  });
}

export default {
  async fetch(request, env) {
    if (request.method !== "GET" && request.method !== "HEAD")
      return new Response(null, { status: 405 });
    const url = new URL(request.url);
    const path = url.pathname;
    // Google Search Console looks for this to see whose site it is.
    const owner = env.SITE_OWNER
      ? `\n<meta name="google-site-verification" content="${escape(env.SITE_OWNER)}">`
      : "";
    for (const text of [home, privacy])
      for (const page of text) if (page.path === path)
          return html(page.head + owner, page.body, 200, { lang: path.startsWith("/tr") ? "tr" : "en" });
    if (path === "/icon.svg")
      return new Response(ICON, { headers: { "Content-Type": "image/svg+xml" } });
    const font = { "/barlow-400.woff2": REGULAR, "/barlow-600.woff2": SEMIBOLD }[path];
    if (font)
      return new Response(Uint8Array.from(atob(font), (c) => c.charCodeAt(0)), {
        headers: { "Content-Type": "font/woff2", "Cache-Control": "public, max-age=2592000" },
      });
    // Riot Games looks for this to see whose site it is, with one slash or two.
    if (env.RIOT_OWNER && /^\/+riot\.txt$/.test(path)) return new Response(env.RIOT_OWNER);
    // Discord follows this to Google.
    const sent = /^\/d\/([^/]+)\.mp4$/.exec(path)?.[1];
    if (sent) return ID.test(sent) ? Response.redirect(source(sent), 302) : missing();
    const id = path.slice(1);
    return ID.test(id) ? player(url, id, env, request.headers.get("Accept-Language")) : missing();
  },
};
