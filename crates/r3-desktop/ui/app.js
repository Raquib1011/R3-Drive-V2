// R3-Drive UI. All text from the network is inserted with textContent,
// never innerHTML, so file and share names can't inject markup.
"use strict";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);

function el(tag, props = {}, ...children) {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k === "class") n.className = v;
    else if (k === "text") n.textContent = v;
    else if (k.startsWith("on")) n.addEventListener(k.slice(2), v);
    else n.setAttribute(k, v);
  }
  for (const c of children) if (c != null) n.append(c);
  return n;
}

function human(bytes) {
  if (bytes == null) return "";
  const u = ["B", "KB", "MB", "GB", "TB"];
  let v = bytes, i = 0;
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  return i === 0 ? `${bytes} B` : `${v.toFixed(1)} ${u[i]}`;
}

function when(secs) {
  if (!secs) return "";
  return new Date(secs * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

function fpBlock(fp) {
  // 32 groups -> 4 lines of 8, easier to compare by eye.
  const g = fp.split(":");
  const lines = [];
  for (let i = 0; i < g.length; i += 8) lines.push(g.slice(i, i + 8).join(":"));
  return lines.join("\n");
}

function friendly(e) {
  return String(e).replace(/^Error: /, "");
}

// ---------- tabs ----------

document.querySelectorAll(".tab").forEach((t) =>
  t.addEventListener("click", () => {
    document.querySelectorAll(".tab").forEach((x) => x.classList.toggle("active", x === t));
    document.querySelectorAll(".panel").forEach((p) => p.classList.toggle("active", p.id === `tab-${t.dataset.tab}`));
    if (t.dataset.tab === "connect" && !$("found").childElementCount) search();
  })
);

// ================= SHARE =================

const rows = [];

function addShareRow(name = "", folder = "") {
  const row = { name, folder, password: "" };
  const nameIn = el("input", { class: "f-name", placeholder: "Name others will see", value: name, maxlength: "64" });
  const pw = el("input", { class: "f-pw", type: "password", placeholder: "Password (6+ characters)", autocomplete: "new-password" });
  const remove = el("button", { class: "ghost small f-rm", text: "✕", title: "Remove" });
  const folderIn = el("input", { class: "f-folder", placeholder: "Folder, e.g. D:\\Movies (type, paste or choose)", value: folder, spellcheck: "false" });
  const pick = el("button", { class: "small f-pick", text: "Choose…" });
  const node = el("div", { class: "share-row" }, nameIn, pw, remove, folderIn, pick);

  let nameTouched = !!name;
  const defaultName = () => {
    if (!nameTouched && row.folder) {
      nameIn.value = row.name = row.folder.split(/[\\/]/).filter(Boolean).pop() || "Share";
    }
  };
  nameIn.addEventListener("input", () => { row.name = nameIn.value; nameTouched = nameIn.value.trim() !== ""; });
  pw.addEventListener("input", () => (row.password = pw.value));
  folderIn.addEventListener("input", () => (row.folder = folderIn.value.trim().replace(/^"|"$/g, "")));
  folderIn.addEventListener("change", defaultName);
  pick.addEventListener("click", async () => {
    try {
      const f = await invoke("pick_folder", { title: "Choose a folder to share" });
      if (!f) return;
      row.folder = folderIn.value = f;
      defaultName();
    } catch (e) {
      $("share-error").textContent = friendly(e);
    }
  });
  remove.addEventListener("click", () => {
    rows.splice(rows.indexOf(row), 1);
    node.remove();
  });
  row.clearPassword = () => { pw.value = ""; row.password = ""; };
  rows.push(row);
  $("share-rows").append(node);
}

$("add-share").addEventListener("click", () => addShareRow());

function showStatus(s) {
  const on = s && s.running;
  $("status-off").classList.toggle("hidden", on);
  $("status-on").classList.toggle("hidden", !on);
  $("start").textContent = on ? "Restart with changes" : "Start sharing";
  $("stop").classList.toggle("hidden", !on);
  if (!on) return;
  $("st-shares").textContent = s.shares.join(", ");
  const addrs = $("st-addrs");
  addrs.replaceChildren();
  if (s.addresses.length) s.addresses.forEach((a) => addrs.append(el("div", { text: a })));
  else addrs.append(el("div", { class: "muted", text: `Port ${s.port} (run ipconfig to find this PC's address)` }));
  $("st-fp").textContent = fpBlock(s.fingerprint);
  if (s.qr) { $("st-qr").src = s.qr; $("st-qr").classList.remove("hidden"); }
  else $("st-qr").classList.add("hidden");
}

$("start").addEventListener("click", async () => {
  $("share-error").textContent = "";
  const shares = rows.map((r) => ({ name: r.name.trim(), folder: r.folder, password: r.password }));
  const missing = shares.find((s) => !s.name || !s.folder || !s.password);
  if (!shares.length || missing) {
    $("share-error").textContent = "Every row needs a name, a folder and a password.";
    return;
  }
  const btn = $("start");
  btn.disabled = true;
  btn.textContent = "Starting…";
  try {
    const port = parseInt($("port").value, 10) || 7878;
    const s = await invoke("start_server", { shares, port });
    rows.forEach((r) => r.clearPassword()); // the app keeps only the hash
    showStatus(s);
  } catch (e) {
    $("share-error").textContent = friendly(e);
    showStatus(await invoke("server_status"));
  } finally {
    btn.disabled = false;
  }
});

$("stop").addEventListener("click", async () => showStatus(await invoke("stop_server")));

(async () => {
  const saved = await invoke("saved_shares");
  if (saved.length) saved.forEach((s) => addShareRow(s.name, s.folder));
  else addShareRow();
  showStatus(await invoke("server_status"));
})();

// ================= CONNECT =================

const view = { addr: null, serverShares: [], conn: null, shareName: "", path: "" };

function setError(msg) { $("connect-error").textContent = msg || ""; }

function showView(which) {
  $("browse-empty").classList.toggle("hidden", which !== "empty");
  $("shares-view").classList.toggle("hidden", which !== "shares");
  $("browse-view").classList.toggle("hidden", which !== "browse");
}

async function search() {
  setError("");
  const list = $("found");
  list.replaceChildren(el("p", { class: "muted", text: "Searching…" }));
  $("refresh").disabled = true;
  try {
    const found = await invoke("discover");
    list.replaceChildren();
    if (!found.length) list.append(el("p", { class: "muted", text: "No servers found. You can type an address below." }));
    for (const f of found) {
      list.append(
        el("button", { class: "item", onclick: () => openServer(f.addr) },
          el("span", { text: f.shares.join(", ") || "(no shares)" }),
          el("span", { class: "sub mono", text: f.addr }),
          f.trusted ? el("span", { class: "tag", text: "✓ trusted" }) : null)
      );
    }
  } catch (e) {
    list.replaceChildren();
    setError(friendly(e));
  } finally {
    $("refresh").disabled = false;
  }
}
$("refresh").addEventListener("click", search);

$("manual").addEventListener("submit", (ev) => {
  ev.preventDefault();
  const a = $("manual-addr").value.trim();
  if (a) openServer(a);
});

function askTrust(p) {
  return new Promise((resolve) => {
    const dlg = $("trust-dlg");
    $("trust-addr").textContent = p.addr;
    $("trust-fp").textContent = fpBlock(p.fingerprint);
    $("trust-changed").classList.toggle("hidden", !p.changed);
    const done = (ok) => { dlg.close(); $("trust-yes").onclick = $("trust-no").onclick = null; resolve(ok); };
    $("trust-yes").onclick = () => done(true);
    $("trust-no").onclick = () => done(false);
    dlg.showModal();
  });
}

async function openServer(addr) {
  setError("");
  try {
    const p = await invoke("probe", { addr });
    if (!p.trusted) {
      if (!(await askTrust(p))) return;
      await invoke("trust", { addr: p.addr, fingerprint: p.fingerprint });
    }
    await leaveShare();
    view.addr = p.addr;
    view.serverShares = await invoke("list_shares", { addr: p.addr });
    $("server-title").textContent = `Shares on ${p.addr}`;
    const list = $("share-list");
    list.replaceChildren();
    if (!view.serverShares.length) list.append(el("p", { class: "muted", text: "This server has no shares." }));
    for (const s of view.serverShares) {
      list.append(el("button", { class: "item", onclick: () => enterShare(s) }, el("span", { text: s.name })));
    }
    showView("shares");
    search(); // refresh "trusted" marks
  } catch (e) {
    setError(friendly(e));
  }
}

function askPassword(shareName, error = "") {
  return new Promise((resolve) => {
    const dlg = $("pw-dlg");
    $("pw-share").textContent = shareName;
    $("pw-input").value = "";
    $("pw-error").textContent = error;
    if (!dlg.open) dlg.showModal();
    $("pw-input").focus();
    const finish = (v) => { $("pw-form").onsubmit = $("pw-cancel").onclick = null; resolve(v); };
    $("pw-cancel").onclick = () => { dlg.close(); finish(null); };
    $("pw-form").onsubmit = (ev) => { ev.preventDefault(); finish($("pw-input").value); };
  });
}

async function enterShare(share) {
  let error = "";
  for (;;) {
    const pw = await askPassword(share.name, error);
    if (pw == null) return;
    $("pw-ok").disabled = true;
    $("pw-ok").textContent = "Checking…";
    try {
      view.conn = await invoke("login", { addr: view.addr, shareId: share.id, password: pw });
      $("pw-dlg").close();
      view.shareName = share.name;
      await browse("");
      return;
    } catch (e) {
      error = friendly(e);
    } finally {
      $("pw-ok").disabled = false;
      $("pw-ok").textContent = "Open";
    }
  }
}

async function leaveShare() {
  if (view.conn != null) {
    const c = view.conn;
    view.conn = null;
    try { await invoke("logout", { connId: c }); } catch (_) {}
  }
}

$("logout").addEventListener("click", async () => {
  await leaveShare();
  showView("shares");
});

function crumbs(path) {
  const c = $("crumbs");
  c.replaceChildren(el("button", { text: view.shareName, onclick: () => browse("") }));
  const parts = path.split("/").filter(Boolean);
  parts.forEach((p, i) => {
    c.append(el("span", { text: "/" }));
    const sub = parts.slice(0, i + 1).join("/");
    c.append(el("button", { text: p, onclick: () => browse(sub) }));
  });
}

const PLAYABLE = /\.(mp4|m4v|webm|mov|mp3|m4a|aac|ogg|oga|opus|wav|flac)$/i;
const STREAMABLE = /\.(mkv|avi|wmv|flv|ts|m2ts|mpg|mpeg|3gp)$/i;

async function browse(path) {
  setError("");
  try {
    const entries = await invoke("list_dir", { connId: view.conn, path });
    view.path = path;
    crumbs(path);
    const body = $("files");
    body.replaceChildren();
    if (path) {
      const up = path.split("/").slice(0, -1).join("/");
      body.append(el("tr", { class: "dir" },
        el("td", { class: "name", text: "⬆ ..", onclick: () => browse(up) }), el("td"), el("td"), el("td")));
    }
    if (!entries.length) body.append(el("tr", {}, el("td", { class: "muted", text: "Empty folder", colspan: "4" })));
    for (const e of entries) {
      const full = path ? `${path}/${e.name}` : e.name;
      if (e.is_dir) {
        body.append(el("tr", { class: "dir" },
          el("td", { class: "name", text: `📁 ${e.name}`, onclick: () => browse(full) }),
          el("td", { class: "num" }), el("td", { class: "num", text: when(e.modified) }), el("td")));
      } else {
        const actions = el("td", { class: "actions" });
        if (PLAYABLE.test(e.name) || STREAMABLE.test(e.name)) {
          actions.append(el("button", { class: "small", text: "▶ Play", onclick: () => play(full, e.name) }));
        }
        actions.append(el("button", { class: "small", text: "Download", onclick: () => startDownload(full, e.name, null) }));
        actions.append(el("button", { class: "ghost small", text: "Save to…", onclick: async () => {
          const f = await invoke("pick_folder", { title: "Save to folder" });
          if (f) startDownload(full, e.name, f);
        } }));
        body.append(el("tr", {},
          el("td", { text: e.name }), el("td", { class: "num", text: human(e.size) }),
          el("td", { class: "num", text: when(e.modified) }), actions));
      }
    }
    showView("browse");
  } catch (e) {
    setError(friendly(e));
    if (/not logged in|session expired/i.test(String(e))) { view.conn = null; showView("shares"); }
  }
}

// ---------- player ----------

let lastStream = "";
async function play(path, name) {
  try {
    lastStream = await invoke("stream_url", { connId: view.conn, path });
    $("player-title").textContent = name;
    const v = $("player");
    v.src = lastStream;
    $("player-dlg").showModal();
    v.play().catch(() => {});
  } catch (e) { setError(friendly(e)); }
}
function closePlayer() {
  const v = $("player");
  v.pause();
  v.removeAttribute("src");
  v.load();
  $("player-dlg").close();
}
$("player-close").addEventListener("click", closePlayer);
$("player-dlg").addEventListener("cancel", closePlayer);
$("copy-link").addEventListener("click", async () => {
  try { await navigator.clipboard.writeText(lastStream); $("copy-link").textContent = "Copied"; }
  catch (_) { $("copy-link").textContent = "Copy failed"; }
  setTimeout(() => ($("copy-link").textContent = "Copy stream link"), 1500);
});

// ---------- downloads ----------

const downloads = new Map();

async function startDownload(path, name, folder) {
  try {
    const dest = await invoke("download", { connId: view.conn, path, folder });
    const id = `${view.conn}:${path}`;
    let d = downloads.get(id);
    if (!d) {
      const list = $("dl-list");
      if (!downloads.size) list.replaceChildren();
      const fill = el("div");
      const state = el("div", { class: "state", text: "Starting…" });
      const node = el("div", { class: "dl" }, el("div", { class: "name", text: name, title: dest }), el("div", { class: "bar" }, fill), state);
      list.prepend(node);
      d = { node, fill, state };
      downloads.set(id, d);
    }
    d.node.classList.remove("done", "failed");
    d.state.textContent = "Starting…";
  } catch (e) { setError(friendly(e)); }
}

listen("download-progress", ({ payload: p }) => {
  const d = downloads.get(p.id);
  if (!d) return;
  if (p.error) {
    d.node.classList.add("failed");
    d.state.textContent = "Failed";
    d.state.title = p.error;
    return;
  }
  const pct = p.total ? Math.min(100, (p.done / p.total) * 100) : 0;
  d.fill.style.width = `${p.finished ? 100 : pct}%`;
  if (p.finished) {
    d.node.classList.add("done");
    d.state.textContent = `Done · ${human(p.done)}`;
  } else {
    d.state.textContent = p.total ? `${pct.toFixed(0)}% of ${human(p.total)}` : human(p.done);
  }
});

$("open-downloads").addEventListener("click", async () => {
  try { await invoke("open_folder", { path: await invoke("downloads_folder") }); }
  catch (e) { setError(friendly(e)); }
});
