// Run with: node web/player/check.mjs
import assert from "node:assert/strict";
import worker, { describe } from "./worker.mjs";

const A = "a".repeat(33);
const ask = (path, headers) => worker.fetch(new Request(`https://x.dev${path}`, { headers }), { KEY: "k1", SITE_OWNER: "me", RIOT_OWNER: "r1" });
let clip = {
  name: "2026-12-28_12-38-27_Game<b>.mp4",
  size: "1000",
  mimeType: "video/mp4",
  trashed: false,
};
globalThis.fetch = async (url, options) => {
  assert.equal(options.headers.Referer, "https://x.dev/");
  return clip ? Response.json(clip) : new Response("{}", { status: 404 });
};

for (const path of ["/", "/tr", "/privacy", "/tr/privacy"]) {
  const answer = await ask(path);
  assert.equal(answer.status, 200, path);
  assert.match(await answer.text(), /google-site-verification" content="me"/);
}
assert.equal((await ask("/other")).status, 404);
for (const path of ["/riot.txt", "//riot.txt"]) assert.equal(await (await ask(path)).text(), "r1");

const page = await ask(`/${A}`);
let text = await page.text();
// Drive's player takes over when Google refuses the video.
assert.ok(text.includes(`data-drive="https://drive.google.com/file/d/${A}/preview"`));
const nonce = /<script nonce="([^"]+)">/.exec(text)[1];
const rules = page.headers.get("Content-Security-Policy");
assert.ok(rules.includes(`script-src 'nonce-${nonce}'; frame-src https://drive.google.com;`));
assert.ok(!(await ask("/")).headers.get("Content-Security-Policy").includes("script-src"));
assert.ok(text.includes(`og:video" content="https://x.dev/d/${A}.mp4"`));
assert.ok(text.includes(`/files/${A}?alt=media&#38;key=k1"`));
assert.ok(text.includes("Game&#60;b&#62;") && !text.includes("<b>"));
assert.ok(!text.includes("og:image") && !text.includes("poster="));
assert.ok(text.includes(`href="/d/${A}.mp4">Download clip`));
// The script has to be one that browsers understand.
new Function(/<script nonce="[^"]+">([^]+)<\/script>/.exec(text)[1]);
text = await (await ask(`/${A}`, { "Accept-Language": "tr-TR,tr;q=0.9,en;q=0.8" })).text();
assert.ok(text.includes('<html lang="tr">') && text.includes(">Klibi indir<"));
clip = { ...clip, name: "My clip.mp4", size: "200000000", hasThumbnail: true, properties: { retrace: "1" } };
text = await (await ask(`/${A}`)).text();
assert.ok(!text.includes("og:video\"") && text.includes("og:image"));
// Only clips of Retrace that are still shared.
for (const change of [{ properties: undefined }, { trashed: true }, { mimeType: "text/html" }]) {
  const before = clip;
  clip = { ...clip, ...change };
  assert.equal((await ask(`/${A}`)).status, 404);
  clip = before;
}
clip = null;
assert.equal((await ask(`/${A}`)).status, 404);

const font = await ask("/barlow-600.woff2");
assert.equal(Buffer.from(await font.arrayBuffer()).subarray(0, 4).toString(), "wOF2");

const sent = await ask(`/d/${A}.mp4`);
assert.equal(sent.status, 302);
assert.equal(new URL(sent.headers.get("location")).host, "drive.usercontent.google.com");
assert.equal((await ask("/d/x.mp4")).status, 404);

assert.deepEqual(describe("2026-12-28_12-38-27_FortniteClient-Win64-Shipping_discord.mp4"), {
  title: "Fortnite",
  when: "2026-12-28 12:38",
});
assert.deepEqual(describe("Best ace.mp4"), { title: "Best ace", when: "" });
console.log("ok");
