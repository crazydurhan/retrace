// The page behind a link from Retrace. It plays a clip that lies in its owner's Google Drive, in the
// browser and inside Discord. Nothing is stored here.
const ID = /^[A-Za-z0-9_-]{20,60}$/;
const source = (id) =>
  `https://drive.usercontent.google.com/download?id=${id}&export=download&confirm=t`;

// `key` is the secret `KEY`: a key for the Drive API, limited to this page and to Drive, so that
// everyone may see it in the page. With it, browsers fetch the video from Google. Without it, the
// video passes through here, which is only fit for trying things out.
const played = (id, key) =>
  key ? `https://www.googleapis.com/drive/v3/files/${id}?alt=media&key=${key}` : `/v/${id}.mp4`;
const escape = (text) =>
  text.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);

// Asks Google for a part of the clip. Only videos get through.
async function open(id, range, method = "GET") {
  const headers = range ? { Range: range } : {};
  const answer = await fetch(source(id), { method, headers });
  const type = answer.headers.get("Content-Type") ?? "";
  const named = answer.headers.get("Content-Disposition") ?? "";
  const ok = (answer.ok || answer.status === 416) && !type.startsWith("text/html");
  const name = fileName(named);
  if (!ok || !(type.startsWith("video/") || /\.(mp4|mkv|webm|mov)$/i.test(name))) {
    await answer.body?.cancel();
    return null;
  }
  return { answer, name };
}

function fileName(disposition) {
  const long = /filename\*=UTF-8''([^;]+)/i.exec(disposition);
  try {
    if (long) return decodeURIComponent(long[1]);
  } catch {}
  return /filename="([^"]*)"/i.exec(disposition)?.[1] ?? "";
}

async function video(request, id) {
  const clip = await open(id, request.headers.get("Range"), request.method);
  if (!clip) return missing();
  const headers = new Headers({
    "Content-Type": "video/mp4",
    "Content-Disposition": "inline",
    "Accept-Ranges": "bytes",
    "X-Content-Type-Options": "nosniff",
  });
  for (const name of ["Content-Length", "Content-Range"]) {
    const value = clip.answer.headers.get(name);
    if (value) headers.set(name, value);
  }
  return new Response(clip.answer.body, { status: clip.answer.status, headers });
}

async function page(url, id, key) {
  const clip = await open(id, "bytes=0-0");
  if (!clip) return missing();
  await clip.answer.body?.cancel();
  const title = escape(clip.name.replace(/\.[^.]+$/, "") || "Retrace");
  const file = `${url.origin}/d/${id}.mp4`;
  const image = `https://drive.google.com/thumbnail?id=${id}&sz=w1280`;
  // Drive has no picture of a new clip for a while, and a broken one would be remembered.
  const shown = await fetch(image, { method: "HEAD" }).catch(() => null);
  const picture = shown?.headers.get("Content-Type")?.startsWith("image/")
    ? `<meta property="og:image" content="${escape(image)}">\n`
    : "";
  const size = Number(clip.answer.headers.get("Content-Range")?.split("/")[1]);
  const player =
    size <= MAX_IN_CHAT
      ? `<meta property="og:video" content="${file}">
<meta property="og:video:secure_url" content="${file}">
<meta property="og:video:type" content="video/mp4">
<meta property="og:video:width" content="1280">
<meta property="og:video:height" content="720">
<meta name="twitter:card" content="player">
`
      : `<meta name="twitter:card" content="summary_large_image">
`;
  return html(`<title>${title}</title>
<meta property="og:site_name" content="Retrace">
<meta property="og:title" content="${title}">
<meta property="og:type" content="video.other">
<meta property="og:url" content="${url.origin}/${id}">
${picture}${player}<meta name="theme-color" content="#f4c430">
<main><video src="${escape(played(id, key))}" controls autoplay playsinline></video><h1>${title}</h1></main>`);
}

// Discord shows nothing for larger videos, but a card with the picture if none is offered.
const MAX_IN_CHAT = 100_000_000;

const missing = () =>
  html("<title>Retrace</title><main><h1>This clip was not found or is no longer shared.<br>Bu klip bulunamadı ya da artık paylaşılmıyor.</h1></main>", 404);

function html(body, status = 200) {
  const style = `body{margin:0;background:#1f2625;color:#e6e9e1;font:18px system-ui,sans-serif}
main{max-width:1280px;margin:0 auto;padding:4vh 16px}video{width:100%;max-height:82vh;background:#000}
h1{font-size:20px;font-weight:600;overflow-wrap:anywhere}`;
  return new Response(
    `<!DOCTYPE html><html><meta charset="utf-8"><meta name="viewport" content="width=device-width"><meta name="robots" content="noindex"><style>${style}</style>${body}`,
    {
      status,
      headers: {
        "Content-Type": "text/html; charset=utf-8",
        "Content-Security-Policy":
          "default-src 'none'; media-src 'self' https://www.googleapis.com; style-src 'unsafe-inline'; frame-ancestors 'none'",
        // Google checks for which page the key is used.
        "Referrer-Policy": "strict-origin",
      },
    },
  );
}

export default {
  async fetch(request, env) {
    if (request.method !== "GET" && request.method !== "HEAD")
      return new Response(null, { status: 405 });
    const url = new URL(request.url);
    const file = /^\/v\/([^/]+)\.mp4$/.exec(url.pathname)?.[1];
    if (file && env.KEY) return missing();
    if (file) return ID.test(file) ? video(request, file) : missing();
    // Discord follows this to Google, so the video does not pass through here.
    const sent = /^\/d\/([^/]+)\.mp4$/.exec(url.pathname)?.[1];
    if (sent) return ID.test(sent) ? Response.redirect(source(sent), 302) : missing();
    const id = url.pathname.slice(1);
    return ID.test(id) ? page(url, id, env.KEY) : missing();
  },
};
