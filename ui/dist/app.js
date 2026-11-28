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
      el.value = num(v);
      el.style.setProperty("--fill", `${num(v) * 100}%`);
    }
  }
  for (const el of $all(`[data-out="${path}"]`)) {
    el.textContent = `${Math.round(num(v) * 100)}%`;
  }
  for (const el of $all(`[data-name="${path}"]`)) {
    if (typeof v === "string" && v) el.textContent = v;
  }
}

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
    send(path, Number(slider.value));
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
    push();
    dragging.delete(path);
    values.set(path, Number(slider.value));
  });
  slider.addEventListener(
    "wheel",
    (e) => {
      e.preventDefault();
      const step = e.shiftKey ? 0.05 : 0.01;
      const v = Math.min(1, Math.max(0, Number(slider.value) + (e.deltaY < 0 ? step : -step)));
      slider.value = v.toFixed(2);
      show();
      send(path, Number(slider.value));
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
