"use strict";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const values = new Map();
// Sliders the user is dragging ignore device updates until released, so the
// echoes of our own writes do not make the thumb jump back.
const dragging = new Set();

const $all = (sel) => Array.from(document.querySelectorAll(sel));

function num(v) {
  return typeof v === "number" ? v : Number(v);
}

function render(path) {
  const v = values.get(path);
  if (v === undefined) return;
  for (const el of $all(`[data-param="${path}"]`)) {
    if (el.tagName === "BUTTON") {
      const on = num(v) >= 0.5;
      el.classList.toggle("on", on);
      el.textContent = on ? el.dataset.on : el.dataset.off;
      el.setAttribute("aria-pressed", String(on));
    } else if (el.type === "range" && !dragging.has(path)) {
      const shown = displayLevel(path);
      el.value = shown;
      el.style.setProperty("--fill", `${shown * 100}%`);
      el.classList.toggle("muted", path === SPK && (speakerMuted() || hardwareMuted()));
    }
  }
  for (const el of $all(`[data-out="${path}"]`)) {
    el.textContent = `${Math.round(displayLevel(path) * 100)}%`;
  }
  if (path === SPK) renderSpeakerMute();
  // The interface's mute button changes how the speaker row looks.
  if (path === HW_MUTE && values.has(SPK)) render(SPK);
  for (const el of $all(`[data-name="${path}"]`)) {
    if (typeof v === "string" && v) el.textContent = v;
  }
}

// Speaker mute. The io24's real speaker mute (main/ch1/hardwareMute, which
// also lights the LED) belongs to the mute button on the interface: the
// device reverts it when any client sets it, Universal Control included, so
// the panel only shows it. The panel's own mute is a soft mute: volume to 0,
// remembering the level to restore. Volume 0 counts as muted, so turning the
// knob up unmutes. While soft-muted the slider shows (and edits) the level
// that unmuting restores, like the headphone slider.
const SPK = "global/mainOutVolume";
const HW_MUTE = "main/ch1/hardwareMute";
const SPK_KEY = "speakerLevelBeforeMute";
const spkBtn = document.getElementById("spk-mute");
const spkTitle = spkBtn.title;

function speakerMuted() {
  return num(values.get(SPK) ?? 1) <= 0.001;
}

function hardwareMuted() {
  return num(values.get(HW_MUTE) ?? 0) >= 0.5;
}

function renderSpeakerMute() {
  const hw = hardwareMuted();
  const on = speakerMuted() || hw;
  spkBtn.classList.toggle("on", on);
  spkBtn.textContent = on ? "Muted" : "Mute";
  spkBtn.setAttribute("aria-pressed", String(on));
  spkBtn.title = hw ? "Muted with the button on the interface; press it there to unmute" : spkTitle;
  // Like Universal Control's red Main Out: the hardware mute colours the row.
  spkBtn.closest(".level").classList.toggle("hw-muted", hw);
}

function savedSpeakerLevel() {
  try {
    const v = Number(localStorage.getItem(SPK_KEY));
    return v > 0.001 && v <= 1 ? v : speakerLevelFallback;
  } catch {
    return speakerLevelFallback;
  }
}

let speakerLevelFallback = 0.3; // used when local storage is unavailable

function setSavedSpeakerLevel(v) {
  speakerLevelFallback = v;
  try {
    localStorage.setItem(SPK_KEY, String(v));
  } catch {
    /* kept in memory only */
  }
}

/// Level a slider and its readout show: the device value, except for muted
/// speakers, which show the level unmute will restore.
function displayLevel(path) {
  return path === SPK && speakerMuted() ? savedSpeakerLevel() : num(values.get(path));
}

/// Where a slider move goes: the device, or the restore level while muted.
function sendLevel(path, v) {
  if (path === SPK && speakerMuted()) {
    setSavedSpeakerLevel(v);
  } else {
    send(path, v);
  }
}

spkBtn.addEventListener("click", () => {
  // Muted on the interface: only its button can undo that (see the tooltip).
  if (hardwareMuted() && !speakerMuted()) return;
  if (speakerMuted()) {
    send(SPK, savedSpeakerLevel());
  } else {
    setSavedSpeakerLevel(num(values.get(SPK)));
    send(SPK, 0);
  }
});

function renderAll() {
  for (const path of values.keys()) render(path);
}

function setStatus(s) {
  document.getElementById("dot").classList.toggle("on", s.connected);
  document.getElementById("status").textContent = s.message;
  document.getElementById("panel").classList.toggle("offline", !s.connected);
}

async function send(path, value) {
  try {
    await invoke("set_param", { path, value });
  } catch (e) {
    document.getElementById("status").textContent = String(e);
  }
}

function toggle(path) {
  const on = num(values.get(path) ?? 0) >= 0.5;
  send(path, on ? 0 : 1);
}

// Buttons
for (const btn of $all("button.toggle")) {
  btn.addEventListener("click", () => toggle(btn.dataset.param));
}

// Sliders: send while dragging (throttled), always send the final value.
for (const slider of $all('input[type="range"]')) {
  const path = slider.dataset.param;
  let last = 0;
  let pending = null;

  const show = () => {
    const v = Number(slider.value);
    slider.style.setProperty("--fill", `${v * 100}%`);
    for (const el of $all(`[data-out="${path}"]`)) el.textContent = `${Math.round(v * 100)}%`;
  };
  const push = () => {
    pending = null;
    last = performance.now();
    sendLevel(path, Number(slider.value));
  };

  slider.addEventListener("pointerdown", () => dragging.add(path));
  slider.addEventListener("input", () => {
    show();
    if (pending) return;
    const wait = Math.max(0, 40 - (performance.now() - last));
    pending = setTimeout(push, wait);
  });
  slider.addEventListener("change", () => {
    if (pending) clearTimeout(pending);
    const muted = path === SPK && speakerMuted();
    push();
    dragging.delete(path);
    // A muted speaker stays at 0 on the device; only the restore level moved.
    if (!muted) values.set(path, Number(slider.value));
  });
  slider.addEventListener(
    "wheel",
    (e) => {
      e.preventDefault();
      const step = e.shiftKey ? 0.05 : 0.01;
      const v = Math.min(1, Math.max(0, Number(slider.value) + (e.deltaY < 0 ? step : -step)));
      slider.value = v.toFixed(2);
      show();
      sendLevel(path, Number(slider.value));
    },
    { passive: false },
  );
}

// Keyboard shortcuts
const keys = { "1": "line/ch1/mute", "2": "line/ch2/mute", m: "main/ch1/mute" };
window.addEventListener("keydown", (e) => {
  if (e.repeat || e.ctrlKey || e.altKey || e.metaKey) return;
  const path = keys[e.key.toLowerCase()];
  if (path && !document.getElementById("panel").classList.contains("offline")) {
    e.preventDefault();
    toggle(path);
  }
});

function applySnapshot(snap) {
  values.clear();
  for (const [k, v] of Object.entries(snap.values)) values.set(k, v);
  setStatus(snap.status);
  renderAll();
}

listen("snapshot", (e) => applySnapshot(e.payload));
listen("status", (e) => setStatus(e.payload));
listen("param", (e) => {
  values.set(e.payload.path, e.payload.value);
  render(e.payload.path);
});

invoke("snapshot").then(applySnapshot);

// ---- Level meters -------------------------------------------------------
// Events carry linear peaks (0..1) ~40 times a second; bars rise instantly,
// fall at RELEASE dB/s, and show a peak marker held for PEAK_HOLD ms.
const FLOOR_DB = -60;
const RELEASE = 24;
const PEAK_HOLD = 1000;
const STALE_MS = 300;

const meters = new Map(
  $all(".meter").map((el) => [
    el.dataset.meter,
    { el, target: FLOOR_DB, shown: FLOOR_DB, peak: FLOOR_DB, peakAt: 0 },
  ]),
);
let lastMeters = 0;

const toDb = (lin) => (lin > 0 ? Math.max(FLOOR_DB, 20 * Math.log10(lin)) : FLOOR_DB);
const pct = (db) => `${((db - FLOOR_DB) / -FLOOR_DB) * 100}%`;

listen("meters", (e) => {
  lastMeters = performance.now();
  const set = (key, lin) => {
    const m = meters.get(key);
    if (m) m.target = toDb(lin);
  };
  e.payload.mic.forEach((v, i) => set(`mic${i}`, v));
  e.payload.main.forEach((v, i) => set(`main${i}`, v));
});

let lastFrame = performance.now();
function frame(now) {
  const dt = (now - lastFrame) / 1000;
  lastFrame = now;
  const stale = now - lastMeters > STALE_MS;
  for (const m of meters.values()) {
    const target = stale ? FLOOR_DB : m.target;
    m.shown = Math.max(target, m.shown - RELEASE * dt);
    if (m.shown >= m.peak || now - m.peakAt > PEAK_HOLD) {
      if (m.shown >= m.peak) m.peakAt = now;
      m.peak = Math.max(m.shown, m.peak - RELEASE * dt);
    }
    m.el.style.setProperty("--lvl", pct(m.shown));
    m.el.style.setProperty("--peak", pct(m.peak));
    m.el.style.setProperty("--peak-o", m.peak > FLOOR_DB + 1 ? "0.9" : "0");
  }
  requestAnimationFrame(frame);
}
requestAnimationFrame(frame);
