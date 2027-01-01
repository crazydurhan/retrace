// The player on the page of a clip: its controls, how they look, and what they do. The rules are those
// of the app (docs/DESIGN.md).

const TEXTS = {
  en: {
    play: "Play",
    pause: "Pause",
    mute: "Mute",
    unmute: "Unmute",
    volume: "Volume",
    speed: "Playback speed",
    position: "Position",
    enlarge: "Full screen",
    shrink: "Leave full screen",
    copy: "Copy link",
    copied: "Link copied",
    download: "Download clip",
    app: "Get Retrace",
    home: "/",
    decimal: ".",
  },
  tr: {
    play: "Oynat",
    pause: "Duraklat",
    mute: "Sesi kapat",
    unmute: "Sesi aç",
    volume: "Ses düzeyi",
    speed: "Oynatma hızı",
    position: "Konum",
    enlarge: "Tam ekran",
    shrink: "Tam ekrandan çık",
    copy: "Linki kopyala",
    copied: "Link kopyalandı",
    download: "Klibi indir",
    app: "Retrace'i indir",
    home: "/tr",
    decimal: ",",
  },
};

// Those of the app, in crates/retrace-ui/assets/icons.
const ICONS = {
  play: `<path d="M7 4.5v15L20 12z"/>`,
  pause: `<path d="M6 4.5h4.5v15H6zM13.5 4.5H18v15h-4.5z"/>`,
  sound: `<path d="M3 9h4l5.5-5v16L7 15H3z"/><path class="line" d="M15.5 8.5a5 5 0 0 1 0 7M18 5.5a9.2 9.2 0 0 1 0 13"/>`,
  muted: `<path d="M3 9h4l5.5-5v16L7 15H3z"/><path class="line" d="M16 9.5l5 5M21 9.5l-5 5"/>`,
  enlarge: `<path class="line" d="M4 9.5V5h4.5M15.5 5H20v4.5M20 14.5V19h-4.5M8.5 19H4v-4.5"/>`,
  shrink: `<path class="line" d="M8.5 4.5V9H4M15.5 4.5V9H20M20 15h-4.5v4.5M4 15h4.5v4.5"/>`,
};
const icon = (name) =>
  `<svg class="${name}" viewBox="0 0 24 24" width="24" height="24" aria-hidden="true">${ICONS[name]}</svg>`;

const SPEEDS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 2];

// The language of the page for someone whose browser sends this as `Accept-Language`.
export const language = (wanted) => (/^tr\b/i.test(wanted ?? "") ? "tr" : "en");

// Everything in `clip` has to be escaped already.
export function playerPage({ lang, nonce, video, drive, picture, file, title, when }) {
  const t = TEXTS[lang];
  const speeds = SPEEDS.map(
    (speed) =>
      `<option value="${speed}"${speed === 1 ? " selected" : ""}>${String(speed).replace(".", t.decimal)}x</option>`,
  ).join("");
  const poster = picture ? ` poster="${picture}"` : "";
  return `<main class="watch">
<div class="player" id="player">
<div class="screen"><video id="video" src="${video}" data-drive="${drive}"${poster} autoplay playsinline></video>
<button class="start" id="start" aria-label="${t.play}" hidden>${icon("play")}</button><div class="scan"></div></div>
<div class="controls" id="controls">
<input class="seek" id="seek" type="range" min="0" max="1000" value="0" step="1" aria-label="${t.position}">
<div class="row">
<button class="tool" id="play" title="${t.play}">${icon("play")}${icon("pause")}</button>
<button class="tool" id="mute" title="${t.mute}">${icon("sound")}${icon("muted")}</button>
<input class="volume" id="volume" type="range" min="0" max="100" value="100" aria-label="${t.volume}">
<span class="time"><span id="now">0:00</span> / <span id="length">0:00</span></span>
<select id="speed" title="${t.speed}" aria-label="${t.speed}">${speeds}</select>
<button class="tool" id="full" title="${t.enlarge}">${icon("enlarge")}${icon("shrink")}</button>
</div></div></div>
<div class="about"><div><h1>${title}</h1><p class="quiet">${when}</p></div>
<div class="actions"><button class="key" id="copy">${t.copy}</button><a class="key" href="${file}">${t.download}</a><a class="key main" href="${t.home}">${t.app}</a></div></div>
</main>
<script nonce="${nonce}">const TEXT = ${JSON.stringify(t)};
${SCRIPT}</script>`;
}

export const PLAYER_STYLE = `
@property --at{syntax:"<number>";inherits:true;initial-value:0}
.watch{max-width:none;padding-top:0;padding-bottom:12px}
header,.player,.about,footer{box-sizing:border-box;width:min(100%,calc((100vh - 236px)*var(--ratio)),1600px);min-width:min(100%,480px);max-width:none;margin:0 auto}
body>header{padding:12px 0}body>footer{padding:12px 0 24px}body{padding:0 20px}.watch{padding-left:0;padding-right:0}
.player{background:#2a3332}
.screen{position:relative;background:#151a19;aspect-ratio:var(--ratio);overflow:hidden}
.screen video,.screen iframe{display:block;width:100%;height:100%;border:0;object-fit:contain}
.start{position:absolute;inset:0;display:grid;place-items:center;margin:auto;width:84px;height:84px;padding:0;border:0;background:#d9ddd3;color:#1f2625;cursor:pointer;box-shadow:inset 0 -3px #a3aea7}
.start svg{width:44px;height:44px}.start[hidden]{display:none}
.scan{position:absolute;right:0;bottom:0;width:30%;height:3px;background:#e6e9e1;opacity:0}
.waiting .scan{opacity:1;animation:scan 1s linear .4s infinite backwards}
@keyframes scan{from{transform:translateX(100%)}to{transform:translateX(-334%)}}
.controls{padding:10px 14px 12px}
.row{display:flex;align-items:center;gap:6px;margin-top:6px}
.player svg{display:block;fill:currentColor}.player svg .line{fill:none;stroke:currentColor;stroke-width:2}
.tool{display:grid;place-items:center;width:40px;height:40px;padding:0;border:0;background:none;color:inherit;cursor:pointer}
.tool:hover{background:#3c4745}
.player:not(.playing) .pause,.playing .tool .play,.player:not(.silent) .muted,.silent .sound,.player:not(.full) .shrink,.full .enlarge{display:none}
.time{margin:0 auto 0 8px;color:#a3aea7;font-size:16px;font-variant-numeric:tabular-nums;white-space:nowrap}
.time #now{color:#e6e9e1}
select{height:36px;padding:0 8px;border:0;border-radius:0;background:#151a19;color:inherit;font:inherit;font-size:15px;cursor:pointer}
input[type=range]{appearance:none;margin:0;background:none;cursor:pointer;touch-action:none}
.seek{display:block;width:100%;height:24px;--line:linear-gradient(90deg,#d9ddd3 calc(var(--at)*100%),#5b6966 0 calc(var(--loaded,0)*100%),#151a19 0)}
.volume{width:84px;height:24px;--line:linear-gradient(90deg,#d9ddd3 calc(var(--at)*100%),#151a19 0)}
input[type=range]::-webkit-slider-runnable-track{height:6px;background:var(--line)}
input[type=range]::-moz-range-track{height:6px;background:var(--line)}
input[type=range]::-webkit-slider-thumb{appearance:none;width:8px;height:20px;margin-top:-7px;background:#e6e9e1}
input[type=range]::-moz-range-thumb{width:8px;height:20px;border:0;border-radius:0;background:#e6e9e1}
.seek.flyback{transition:--at .4s cubic-bezier(.2,.8,.2,1)}
.about{display:flex;flex-wrap:wrap;align-items:flex-start;justify-content:space-between;gap:16px 32px;margin-top:16px}
.about h1{margin:0;font-size:24px;overflow-wrap:anywhere}.about p{margin:0}
.actions{display:flex;flex-wrap:wrap;gap:10px}.actions .key{margin:0}
.player.full{display:grid;width:100vw;max-width:none;height:100vh;background:#000}
.full .screen{grid-area:1/1;aspect-ratio:auto;height:100vh;background:#000}
.full .controls{grid-area:1/1;align-self:end;z-index:1;background:#1f2625e6;transition:transform .25s cubic-bezier(.2,.8,.2,1)}
.full.idle{cursor:none}.full.idle .controls{transform:translateY(100%)}
.drive .controls,.drive .scan{display:none}
@media (hover:none){.volume{display:none}.tool{width:46px;height:46px}.seek{height:32px}}
@media (max-width:640px){body{padding:0}body>header,.about,body>footer{padding-left:16px;padding-right:16px}header,.player,.about,footer{width:100%}.actions{width:100%}.actions .key{flex:1 1 auto;text-align:center}}
@media (prefers-reduced-motion:reduce){.seek.flyback,.full .controls{transition:none}.waiting .scan{animation:none;width:100%}}`;

// Runs in the browser.
const SCRIPT = `const $ = (id) => document.getElementById(id);
const player = $("player"), video = $("video"), seek = $("seek"), volume = $("volume");

// Google sometimes takes a viewer for a robot and refuses the video. Drive's own player, which is made
// for other sites, then takes its place.
const useDrive = () => {
  const frame = document.createElement("iframe");
  frame.src = video.dataset.drive;
  frame.allow = "autoplay; fullscreen";
  $("start").hidden = true;
  player.className = "player drive";
  video.replaceWith(frame);
};
if (video.error) useDrive();
else video.addEventListener("error", useDrive, { once: true });

const clock = (seconds) => {
  const whole = Math.floor(seconds || 0);
  const two = (n) => String(n).padStart(2, "0");
  const hours = Math.floor(whole / 3600), minutes = Math.floor(whole / 60) % 60;
  return (hours ? hours + ":" + two(minutes) : minutes) + ":" + two(whole % 60);
};
const name = (button, text) => {
  button.title = text;
  button.setAttribute("aria-label", text);
};

// Where the user wants to be while the browser is still on its way to another place. One request at a
// time is enough, and many look like a robot to Google.
let wanted = null;
let dragging = false;
const goTo = (seconds) => {
  if (!video.duration) return;
  const target = Math.min(Math.max(seconds, 0), video.duration);
  if (video.seeking) wanted = target;
  else video.currentTime = target;
  show(target);
};
const position = () => wanted ?? video.currentTime;
video.addEventListener("seeked", () => {
  if (wanted === null) return;
  video.currentTime = wanted;
  wanted = null;
});

const show = (seconds) => {
  const part = video.duration ? seconds / video.duration : 0;
  seek.style.setProperty("--at", part);
  if (!dragging) seek.value = part * 1000;
  seek.setAttribute("aria-valuetext", clock(seconds));
  $("now").textContent = clock(seconds);
};
const showLoaded = () => {
  const ranges = video.buffered;
  let end = 0;
  for (let i = 0; i < ranges.length; i++)
    if (ranges.start(i) <= video.currentTime + 0.1) end = Math.max(end, ranges.end(i));
  seek.style.setProperty("--loaded", video.duration ? end / video.duration : 0);
};
const tick = () => {
  if (!dragging && !video.seeking) show(video.currentTime);
  if (!video.paused) requestAnimationFrame(tick);
};
const showState = () => {
  const playing = !video.paused && !video.ended;
  player.classList.toggle("playing", playing);
  name($("play"), playing ? TEXT.pause : TEXT.play);
  $("start").hidden = playing || video.currentTime > 0;
  if (playing) requestAnimationFrame(tick);
  stir();
};
const toggle = () => {
  if (!video.paused && !video.ended) return video.pause();
  if (video.ended) {
    // The line returns to its start, which gave Retrace its name.
    seek.classList.add("flyback");
    setTimeout(() => seek.classList.remove("flyback"), 400);
    show(0);
  }
  video.play().catch(() => {});
};

for (const event of ["play", "pause", "ended"]) video.addEventListener(event, showState);
for (const event of ["progress", "timeupdate"]) video.addEventListener(event, showLoaded);
video.addEventListener("seeking", () => show(position()));
video.addEventListener("timeupdate", () => dragging || show(position()));
video.addEventListener("loadedmetadata", () => {
  $("length").textContent = clock(video.duration);
  if (video.videoWidth)
    document.documentElement.style.setProperty("--ratio", video.videoWidth / video.videoHeight);
});
for (const event of ["loadstart", "waiting", "seeking"])
  video.addEventListener(event, () => player.classList.add("waiting"));
for (const event of ["playing", "canplay", "seeked", "suspend", "pause"])
  video.addEventListener(event, () => player.classList.remove("waiting"));

const showVolume = () => {
  const silent = video.muted || video.volume === 0;
  player.classList.toggle("silent", silent);
  name($("mute"), silent ? TEXT.unmute : TEXT.mute);
  volume.value = silent ? 0 : video.volume * 100;
  volume.style.setProperty("--at", volume.value / 100);
};
const setVolume = (part) => {
  video.volume = Math.min(Math.max(part, 0), 1);
  video.muted = false;
};
const toggleMute = () => {
  if (video.volume === 0) setVolume(1);
  else video.muted = !video.muted;
};
video.addEventListener("volumechange", showVolume);

const isFull = () => (document.fullscreenElement ?? document.webkitFullscreenElement) === player;
const toggleFull = () => {
  if (isFull()) (document.exitFullscreen ?? document.webkitExitFullscreen).call(document);
  else if (player.requestFullscreen) player.requestFullscreen().catch(() => {});
  else if (player.webkitRequestFullscreen) player.webkitRequestFullscreen();
  // An iPhone only shows the video itself.
  else video.webkitEnterFullscreen?.();
};
for (const event of ["fullscreenchange", "webkitfullscreenchange"])
  document.addEventListener(event, () => {
    player.classList.toggle("full", isFull());
    name($("full"), isFull() ? TEXT.shrink : TEXT.enlarge);
    stir();
  });

// In full screen the controls leave while nobody needs them.
let rest;
const stir = () => {
  clearTimeout(rest);
  player.classList.remove("idle");
  rest = setTimeout(() => player.classList.toggle("idle", !video.paused && !dragging), 2500);
};
for (const event of ["pointermove", "pointerdown", "keydown", "focusin"])
  player.addEventListener(event, stir);

$("play").onclick = $("start").onclick = toggle;
$("mute").onclick = toggleMute;
$("full").onclick = toggleFull;
// A tap in full screen brings the controls back first.
let hidden = false;
player.addEventListener("pointerdown", (event) => {
  if (event.target === video) hidden = isFull() && player.classList.contains("idle");
}, true);
video.onclick = (event) => {
  if (!(hidden && event.pointerType === "touch")) toggle();
};
video.ondblclick = toggleFull;
seek.addEventListener("pointerdown", () => (dragging = true));
for (const event of ["change", "pointerup", "pointercancel"])
  seek.addEventListener(event, () => {
    dragging = false;
    seek.blur();
  });
seek.addEventListener("input", () => goTo((seek.value / 1000) * video.duration));
volume.addEventListener("input", () => setVolume(volume.value / 100));
const speed = $("speed");
speed.onchange = () => {
  video.playbackRate = Number(speed.value);
  speed.blur();
};
const faster = (steps) => {
  speed.selectedIndex = Math.min(Math.max(speed.selectedIndex + steps, 0), speed.options.length - 1);
  speed.onchange();
};

const KEYS = {
  " ": toggle,
  k: toggle,
  ArrowLeft: () => goTo(position() - 5),
  ArrowRight: () => goTo(position() + 5),
  ArrowUp: () => setVolume(video.volume + 0.1),
  ArrowDown: () => setVolume(video.volume - 0.1),
  Home: () => goTo(0),
  End: () => goTo(video.duration),
  m: toggleMute,
  f: toggleFull,
  "<": () => faster(-1),
  ">": () => faster(1),
};
document.addEventListener("keydown", (event) => {
  const key = event.key.length === 1 ? event.key.toLowerCase() : event.key;
  if (event.ctrlKey || event.altKey || event.metaKey || !KEYS[key] || !video.isConnected) return;
  const { target } = event;
  // These use the keys themselves.
  if (target === speed || target === volume || (key === " " && target.closest?.("button, a"))) return;
  event.preventDefault();
  KEYS[key]();
  stir();
});

$("copy").onclick = async () => {
  try {
    await navigator.clipboard.writeText(location.origin + location.pathname);
  } catch {
    return;
  }
  $("copy").textContent = TEXT.copied;
  setTimeout(() => ($("copy").textContent = TEXT.copy), 2000);
};
showVolume();
showState();
if (video.readyState) video.dispatchEvent(new Event("loadedmetadata"));`;
