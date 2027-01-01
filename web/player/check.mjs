import worker from "./worker.mjs";
// Run with: node web/player/check.mjs
const A = "a".repeat(33);
const ask = (p, h = {}, env = {}) =>
  worker.fetch(new Request("https://x.dev" + p, { headers: h }), env);
const eq = (a, b) => { if (a !== b) throw new Error(`${a} != ${b}`); };
eq((await ask("/")).status, 404);
eq((await ask("/v/../etc.mp4")).status, 404);
eq((await ask("/1l_5RK28JRL19wpT22B-DY9We3TVXnnQQ")).status, 404); // public, but no video
eq((await ask("/" + A)).status, 404); // does not exist
const d = await ask(`/d/${A}.mp4`);
eq(d.status, 302);
eq(new URL(d.headers.get("location")).host, "drive.usercontent.google.com");
eq((await ask("/d/x.mp4")).status, 404);
globalThis.fetch = async (u, o) => new Response("0123", { status: 206, headers: {
  "Content-Type": "application/octet-stream", "Content-Range": "bytes 0-3/9", "Content-Length": "4",
  "Content-Disposition": `attachment; filename="x.mp4"; filename*=UTF-8''%C5%9Eamp%3Cb%3E.mp4` } });
const v = await ask(`/v/${A}.mp4`, { Range: "bytes=0-3" });
eq(v.status, 206); eq(v.headers.get("content-type"), "video/mp4"); eq(v.headers.get("content-range"), "bytes 0-3/9"); eq(await v.text(), "0123");
const t = await (await ask("/" + A)).text();
if (!t.includes("Şamp&#60;b&#62;") || t.includes("<b>")) throw new Error(t);
if (!t.includes(`og:video" content="https://x.dev/d/${A}.mp4"`)) throw new Error("no player in the chat");
if (t.includes("og:image")) throw new Error("there is no picture yet");
const k = await (await ask("/" + A, {}, { KEY: "k1" })).text();
if (!k.includes(`/files/${A}?alt=media&#38;key=k1"`)) throw new Error(k);
eq((await ask(`/v/${A}.mp4`, {}, { KEY: "k1" })).status, 404);
console.log("ok");
