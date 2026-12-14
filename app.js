/* Statica Phone — shared client */
const $ = (s, el) => (el || document).querySelector(s);
const $$ = (s, el) => [...(el || document).querySelectorAll(s)];
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));

async function api(path, opts) {
  const r = await fetch(path, opts);
  const ct = r.headers.get("content-type") || "";
  const body = ct.includes("json") ? await r.json() : await r.text();
  if (!r.ok) throw new Error(typeof body === "string" ? body : (body.error || r.status));
  return body;
}

function fmtMin(m) {
  m = Number(m) || 0;
  if (m < 1) return `${Math.round(m * 60)}s`;
  const h = Math.floor(m / 60);
  return h > 0 ? `${h}h ${Math.round(m % 60)}m` : `${m.toFixed(1)}m`;
}
function fmtRam(kb) {
  kb = Number(kb) || 0;
  return kb > 1048576 ? `${(kb / 1048576).toFixed(1)} GB` : `${(kb / 1024).toFixed(0)} MB`;
}
function fmtCpu(s) {
  s = Number(s) || 0;
  if (s < 60) return `${s.toFixed(0)}s`;
  if (s < 3600) return `${(s / 60).toFixed(1)}m`;
  return `${(s / 3600).toFixed(2)}h`;
}

/* device card + status */
function statusClass(st) {
  if (st === "running") return "on";
  if (st === "booting") return "boot";
  return "off";
}

function usageFor(usage, avd) {
  const u = (usage || {})[avd] || {};
  return { cpu: u.cpu_sec || 0, ram: u.peak_ram_kb || 0, booted: u.minutes || 0 };
}

async function postDevice(did, what, body) {
  return api(`/api/devices/${did}/${what}`, {
    method: "POST",
    headers: body ? { "Content-Type": "application/json" } : {},
    body: body ? JSON.stringify(body) : undefined,
  });
}