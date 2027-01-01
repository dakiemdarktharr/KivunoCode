"use strict";
const $ = (s) => document.querySelector(s),
  all = (s) => [...document.querySelectorAll(s)],
  esc = (s) =>
    String(s ?? "").replace(/[<>&"']/g, (c) => `&#${c.charCodeAt(0)};`),
  ico = (n) =>
    `<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">${icons[n] || ""}</svg>`;
const send = (op, data = {}) =>
    window.ipc.postMessage(JSON.stringify({ op, ...data })),
  btn = (op, i, name = "", id = "", cls = "", tip = "") =>
    `<button class="${cls}" data-do="${op}" data-id="${esc(id)}" title="${esc(tip || name)}">${ico(i)}${esc(name)}</button>`,
  fmt = (n) => Number(n).toLocaleString(),
  time = (at) => new Date(at).toLocaleTimeString("en-GB"),
  pill = (t, label = t) =>
    `<span class="state"><span class="dot ${esc(t)}"></span>${esc(label)}</span>`;
all("[data-i]").forEach((e) =>
  e.insertAdjacentHTML("afterbegin", ico(e.dataset.i)),
);
let info = {},
  profiles = [],
  runs = [],
  events = [],
  active = null,
  busy = false,
  page = "desk",
  focus = "",
  zoom = "",
  serial = 0,
  timer,
  smokeText = "",
  pending = null,
  starting = false,
  loadingRecord = null,
  review = null,
  queueBlocked = false,
  retry = null,
  liveSnapshot = false,
  search = "",
  filter = "all";
const terms = new Map(),
  tasks = new Map(),
  loading = new Map(),
  grid = $("#grid"),
  modal = $("#modal");
const toast = (s) => {
  clearTimeout(timer);
  $("#toast").textContent = s;
  $("#toast").hidden = false;
  timer = setTimeout(() => ($("#toast").hidden = true), 5700);
};
const account = (id) => profiles.find((p) => p.id === id);
const provider = (a) => (a.kind === "codex" ? "Codex" : "Claude Code");
const status = (a) =>
  loading.has(a.id)
    ? loading.get(a.id)
      ? "Sign in in your browser"
      : "Checking…"
    : a.online
      ? "Connected"
      : "Offline";
// The host reads the limits again when a run starts.
const full = (a) =>
  a.limits?.allowed === false ||
  ["primary", "secondary"].some((k) => a.limits?.[k]?.usedPercent >= 100);
const label = (t) => (t.model || t.owner || "") + " · P" + t.priority;
// Tasks that did not pass stay open when a run has ended.
const settle = () => {
  for (const t of tasks.values()) if (t.status !== "pass") t.status = "blocked";
};
const stats = (rows) =>
  rows.reduce(
    (r, e) => {
      if (e.tag === "usage") {
        r.input += e.meta.input;
        r.output += e.meta.output;
        r.turns++;
      }
      return r;
    },
    { input: 0, output: 0, turns: 0 },
  );
// A terminal that the user did not ask for leaves the page and the keyboard as they are.
function newTerm(run = "", quiet = false) {
  if (terms.size >= 12) return toast("Up to 12 terminals per window");
  const id = "shell." + ++serial,
    title = `${run ? "Worktree" : "PowerShell"} ${serial}`;
  const el = document.createElement("article");
  el.className = "pane";
  el.dataset.pane = id;
  el.innerHTML = `<div class="bar">${ico("terminal")}<b>${title}</b><div class="grow"></div>${btn("terminal", "columns-2", "", run, "", "Split terminal")}${btn("zoom", "maximize-2", "", id, "", "Maximize / restore")}${btn("close", "x", "", id, "", "Close shell")}</div><div class="surface"></div>`;
  grid.append(el);
  const term = new Terminal({
    fontSize: 14,
    fontFamily: '"Cascadia Mono", Consolas, monospace',
    lineHeight: 1.24,
    cursorBlink: true,
    cursorStyle: "bar",
    scrollback: 5000,
    theme: {
      background: "#101215",
      foreground: "#d6dce5",
      cursor: "#7de3bc",
      selectionBackground: "#35564f",
      green: "#79dcb6",
      cyan: "#84d8ed",
      yellow: "#e3bc87",
      blue: "#8ebcff",
      red: "#ff9086",
    },
  });
  const fit = new FitAddon.FitAddon();
  term.loadAddon(fit);
  term.open(el.lastElementChild);
  terms.set(id, { term, fit, el, title, run, decoder: new TextDecoder() });
  if (quiet) {
    focus ||= id;
    sidebar();
    layout();
  } else {
    focus = id;
    zoom = "";
    show("desk");
  }
  fit.fit();
  send("open", { id, run, cols: term.cols, rows: term.rows });
  term.onData((text) => send("write", { id, text }));
  term.onBinary((bytes) => send("write", { id, bytes: btoa(bytes) }));
  term.onResize((dim) => send("resize", { id, ...dim }));
  term.attachCustomKeyEventHandler(
    (e) =>
      !(
        e.ctrlKey &&
        e.shiftKey &&
        ["T", "N", "K"].includes(e.key.toUpperCase())
      ) && e.key !== "F11",
  );
  const obs = new ResizeObserver(() => {
    if (el.clientWidth > 40 && el.clientHeight > 80) fit.fit();
  });
  obs.observe(el);
  terms.get(id).obs = obs;
  if (!quiet) term.focus();
  if (info.smoke)
    send("write", { id, text: "Write-Output ('KIVUNO' + '_OK')\r" });
  return terms.get(id);
}
function removeTerm(id) {
  const t = terms.get(id);
  if (!t) return false;
  t.term.dispose();
  t.obs.disconnect();
  t.el.remove();
  terms.delete(id);
  if (zoom === id) zoom = "";
  if (focus === id) focus = terms.keys().next().value || "";
  return true;
}
function reset() {
  liveSnapshot = false;
  for (const t of tasks.values()) t.el.remove();
  tasks.clear();
  events = [];
  active = null;
  zoom = "";
  focus = terms.keys().next().value || "";
}
function layout() {
  const list = [...tasks.entries(), ...terms.entries()].sort(
    ([, a], [, b]) => (b.priority || 0) - (a.priority || 0),
  );
  const max = Math.max(
    1,
    Math.min(
      6,
      Math.floor(grid.clientWidth / 320) *
        Math.max(1, Math.floor(grid.clientHeight / 210)),
    ),
  );
  let visible = zoom ? list.filter(([k]) => k === zoom) : list.slice(0, max);
  if (
    !zoom &&
    focus &&
    !visible.some(([k]) => k === focus) &&
    list.find(([k]) => k === focus)
  )
    visible[visible.length - 1] = list.find(([k]) => k === focus);
  const count = visible.length,
    cols = count < 2 || grid.clientWidth < 580 ? 1 : count > 4 ? 3 : 2;
  const weighted = count === 2 && visible[0][1].priority > 1;
  grid.style.gridTemplateColumns =
    cols === 1
      ? "minmax(0,1fr)"
      : weighted
        ? "minmax(0,1.3fr) minmax(0,1fr)"
        : `repeat(${cols},minmax(0,1fr))`;
  for (const [k, t] of list) {
    const i = visible.findIndex(([key]) => key === k);
    t.el.hidden = i < 0;
    t.el.style.order = i;
    t.el.style.gridRow =
      i === 0 && count % 2 === 1 && cols === 2 ? "span 2" : "auto";
    t.el.classList.toggle("focus", k === focus);
  }
}
new ResizeObserver(layout).observe(grid);
function tabbar() {
  $("#tabs").innerHTML =
    [
      ["desk", "panels-top-left", "Workspace"],
      ["lead", "bot", "Orchestrator"],
      ["providers", "cable", "a.i providers"],
      ...profiles.map((a) => [a.id, "user-round", a.label]),
    ]
      .map(([key, i, name]) =>
        btn("tab", i, name, key, page === key ? "on" : ""),
      )
      .join("") + btn("add", "plus", "", "", "add", "Add subscription");
}
function sidebar() {
  $("#count").textContent = terms.size + tasks.size + 1;
  $("#sessions").innerHTML =
    btn("tab", "bot", "Orchestrator", "lead", page === "lead" ? "on" : "") +
    [...terms, ...tasks]
      .map(
        ([id, t]) =>
          `<button data-do="focus" data-id="${esc(id)}" class="${focus === id && page === "desk" ? "on" : ""}">${t.term ? ico("terminal") : pill(t.status, "")}<span class="item">${esc(t.title)}${t.term ? "" : `<small>${esc(t.status)} · P${t.priority} · ${esc(t.owner || "Queued")}</small>`}</span></button>`,
      )
      .join("");
  $("#recent").innerHTML = runs.length
    ? runs
        .map(
          (r) =>
            `<button data-do="load" data-id="${esc(r.run)}" class="${active?.run === r.run ? "on" : ""}">${pill(r.state, "")}<span class="item">${esc(r.goal)}<small>${esc(r.state)}${proof[r.verification] ? ` · ${proof[r.verification]}` : ""} · ${new Date(+r.run).toLocaleDateString()}</small></span></button>`,
        )
        .join("")
    : "<p>Your saved runs will appear here.</p>";
  $("#connected").textContent =
    profiles.filter((a) => a.online).length + "/" + profiles.length;
  const total = stats(events);
  $("#totals").textContent =
    `${fmt(total.input)} in  ·  ${fmt(total.output)} out`;
  const passed = [...tasks.values()].filter((t) => t.status === "pass").length;
  $("#summary").textContent = tasks.size
    ? `${passed}/${tasks.size} reviewed  ·  ${terms.size} terminals`
    : `${terms.size} terminal${terms.size === 1 ? "" : "s"}  ·  ${profiles.filter((a) => a.online).length} connected`;
  $("#status").innerHTML = busy
    ? pill("running", "Working")
    : liveSnapshot
      ? pill("running", "Running in another window")
      : pill(
        events.at(-1)?.tag || "idle",
        events.at(-1)?.tag === "blocked"
          ? "Blocked"
          : active
            ? "Saved"
            : "Ready",
      );
}
// During a run the button stops it, or queues the first message that has been typed.
function sender() {
  const stop = busy && (queued || !$("#prompt").value.trim());
  $("#send").innerHTML = ico(stop ? "square" : "arrow-up");
  $("#send").classList.toggle("stop", !!stop);
  $("#send").title = stop
    ? "Stop workflow"
    : busy
      ? "Queue message"
      : "Review and run · Ctrl Enter";
}
function lead() {
  const value = active?.lead || $("#leader").value;
  $("#leader").innerHTML =
    '<option value="">Auto</option>' +
    profiles
      .map((a) => `<option value="${a.id}">${esc(a.label)}</option>`)
      .join("");
  $("#leader").value = account(value) ? value : "";
  $("#leader").disabled = $("#mode").disabled = !!active || busy;
  if (active) $("#mode").value = active.mode;
  $("#target").textContent = busy
    ? queued
      ? "Follow-up queued for this orchestrator"
      : "A follow-up can be queued while agents work."
    : active
      ? `Continue with ${account(active.lead)?.label || "saved orchestrator"}`
      : "";
  sender();
  if (!events.length)
    $("#conversation").innerHTML =
      `<div class="welcome"><div class="emblem">${ico("workflow")}</div><h2>${profiles.some((a) => a.online) ? "What are we building?" : "Connect your first agent"}</h2><p>${profiles.some((a) => a.online) ? "Give the orchestrator a goal. Follow each assignment in its own pane and review the evidence here." : "Add a Codex or Claude Code subscription to start a workflow. You can use the terminal right away."}</p>${profiles.some((a) => a.online) ? btn("compose", "message-square", "Describe a goal", "", "outline") : btn("add", "plus", "Add subscription", "", "primary")}${btn("keys", "keyboard", "Keyboard shortcuts", "", "muted")}</div>`;
}
// What the host established for a finished run.
const proof = {
  functional: "tests passed",
  format: "format checked only",
  acceptance: "evidence recorded",
};
function entry(e, full = false) {
  const title =
    {
      user: "You",
      plan: "Orchestrator",
      complete: "Integrated result",
      blocked: "Needs attention",
      turn_failed: "Turn failed",
      workspace: "Worktree",
      pass: "Reviewed",
      claim: "Assigned",
    }[e.tag] || e.tag;
  return `<div class="entry ${esc(e.tag)}"><div class="title"><span class="${e.tag === "blocked" ? "bad" : ["pass", "complete", "plan"].includes(e.tag) ? "good" : ""}">${full ? esc(e.id) + " / " : ""}${esc(title)}</span><time>${time(e.at)}</time></div><pre>${esc(e.text)}</pre>${e.meta?.model ? `<small>${esc(e.meta.model)}</small>` : ""}</div>`;
}
// This lays out the page, so a saved run does it once and not for each event.
const latest = (el) => (el.scrollTop = el.scrollHeight);
function append(e, replay = false) {
  if (!events.length) $("#conversation").innerHTML = "";
  events.push(e);
  if (e.tag === "user") active = e.meta;
  if (e.tag === "task") {
    const el = document.createElement("article");
    el.className = "pane";
    el.dataset.pane = e.id;
    el.innerHTML = `<div class="bar">${ico("bot")}<b>${esc(e.text)}</b><div class="grow"></div><small></small>${btn("priority", "chevrons-up", "", e.id, "", "Cycle priority")}${btn("zoom", "maximize-2", "", e.id, "", "Maximize / restore")}</div><div class="feed"></div>`;
    tasks.set(e.id, {
      el,
      title: e.text,
      priority: e.meta.priority,
      status: "queued",
    });
    grid.append(el);
    el.lastElementChild.innerHTML = `<small>${esc(e.meta.instruction)}</small><p>Check · ${esc(e.meta.check)}</p>`;
  }
  const t = tasks.get(e.id);
  if (t) {
    if (e.tag === "claim") {
      t.owner = account(e.meta.account)?.label;
      t.status = "running";
    }
    if (e.tag === "turn_failed") t.status = "blocked";
    if (e.tag === "pass") t.status = "pass";
    if (e.tag === "usage") t.model = e.meta.model;
    t.el.querySelector(".bar small").textContent = label(t);
    const feed = t.el.lastElementChild;
    if (!["task", "pid"].includes(e.tag)) {
      feed.insertAdjacentHTML("beforeend", entry(e));
      if (!replay) latest(feed);
    }
  }
  if (
    [
      "plan",
      "user",
      "pass",
      "complete",
      "blocked",
      "workspace",
      "push",
      "actions",
      "check",
      "retry",
    ].includes(e.tag)
  ) {
    const c = $("#conversation");
    c.insertAdjacentHTML(
      "beforeend",
      entry(e, e.tag === "pass" || e.tag === "check"),
    );
    if (!replay) latest(c);
  }
  if (!replay) {
    sidebar();
    layout();
    lead();
    // The log keeps the selected text and its rows. The first event names the run.
    if (page === "records" && e.tag !== "user") record(e);
    else detail();
  }
}
function show(key) {
  const from = page;
  page = key;
  $("#desk").hidden = !["desk", "lead"].includes(key);
  $("#detail").hidden = !$("#desk").hidden;
  $("#desk").className = key === "lead" ? "solo" : zoom ? "wide" : "";
  tabbar();
  sidebar();
  lead();
  layout();
  detail();
  // A hidden pane cannot scroll.
  if (key === "desk" && from !== "desk")
    for (const t of tasks.values()) latest(t.el.lastElementChild);
  if (key === "lead") $("#prompt").focus();
}
function detail() {
  const d = $("#detail");
  if (d.hidden) return;
  let s = "";
  if (page === "providers") {
    s = `<div class="head"><h1>a.i providers</h1><div class="grow"></div>${btn("add", "plus", "Add subscription", "", "primary")}</div><p>Each profile signs in through its official CLI and keeps a separate home on this computer.</p>`;
    for (const a of profiles)
      s += `<div class="row">${ico("user-round")}<div class="grow"><b>${esc(a.label)}</b><small>${provider(a)} · ${esc(a.plan || "Subscription")}</small></div>${pill(a.online ? "online" : "", status(a))}${btn("tab", "arrow-right", "Open", a.id, "outline")}</div>`;
    if (!profiles.length)
      s += `<h3>Available connections</h3>${["Codex", "Claude Code"].map((n, i) => `<div class="row">${ico("terminal")}<div class="grow"><b>${n}</b><small>${i ? "Claude subscription" : "Sign in with ChatGPT"}</small></div>${btn("add", "plus", "Connect", i ? "claude" : "codex", "outline")}</div>`).join("")}`;
  } else if (page === "records") {
    s = `<div class="head"><h1>Records & checks</h1><div class="grow"></div>${active?.mode === "code" ? btn("terminal", "terminal", "Open worktree", active.run, "outline") : ""}</div><p>${esc(active?.goal || "Choose a run from the sidebar to inspect its activity.")}</p><div class="tools">${["all", "command", "check", "usage", "output"].map((f) => btn("filter", "list-checks", f, f, filter === f ? "on" : "")).join("")}</div><input type="search" id="find" placeholder="Search events" value="${esc(search)}"><div id="log"></div>`;
  } else {
    const a = account(page);
    if (!a) return;
    const counts = stats(events.filter((e) => e.meta?.account === a.id));
    const sessions = new Map();
    for (const e of events) {
      if (e.tag === "claim" && e.meta?.account === a.id) sessions.set(e.id, e);
      if (e.tag === "usage" || e.tag === "turn_failed") sessions.delete(e.id);
    }
    const rate = (k) =>
      a.limits?.[k]?.usedPercent != null
        ? `${a.limits[k].usedPercent}% used`
        : "Unavailable";
    s = `<div class="head"><h1>${esc(a.label)}</h1>${pill(a.online ? "online" : "", status(a))}<div class="grow"></div>${btn("refresh", "refresh-cw", "Refresh", a.id, "outline")}${!a.online ? btn("login", "arrow-up-right", "Sign in", a.id, "primary") : ""}</div><p>${provider(a)} · ${esc(a.plan || "Subscription")} · ${esc(a.model || "CLI default")}</p><h3>Usage · selected run</h3><div class="metrics">${[
      ["Input tokens", fmt(counts.input)],
      ["Output tokens", fmt(counts.output)],
      ["Primary limit", rate("primary")],
      ["Secondary limit", rate("secondary")],
    ]
      .map(
        ([n, m]) =>
          `<div class="metric"><small>${n}</small><b>${esc(m)}</b></div>`,
      )
      .join(
        "",
      )}</div><h3>Online sessions · this window</h3>${busy && sessions.size ? [...sessions].map(([key]) => `<div class="row">${pill("online", key)}</div>`).join("") : "<small>No active turns</small>"}<h3>Skills</h3><pre>${esc(a.skills.join("   ") || "None reported")}</pre><h3>Plugins</h3><pre>${esc(a.plugins.join("   ") || "None reported")}</pre>`;
  }
  const f = document.activeElement?.id === "find",
    pos = $("#find")?.selectionStart;
  d.innerHTML = `<div class="content">${s}</div>`;
  if (page === "records") {
    logs();
    $("#find").oninput = (e) => {
      search = e.target.value;
      logs();
    };
    if (f) {
      $("#find").focus();
      $("#find").setSelectionRange(pos, pos);
    }
  }
}
const matches = (e) =>
  (filter === "all" || e.tag === filter) &&
  JSON.stringify(e).toLowerCase().includes(search.toLowerCase());
const row = (e) =>
  `<div class="log">${entry(e, true)}${e.meta && ["usage", "check", "pass", "claim"].includes(e.tag) ? `<pre>${esc(JSON.stringify(e.meta, null, 2))}</pre>` : ""}</div>`;
function logs() {
  const rows = events.filter(matches).reverse();
  $("#log").innerHTML =
    rows.map(row).join("") || '<p id="none">No matching events.</p>';
}
function record(e) {
  if (!matches(e)) return;
  $("#none")?.remove();
  $("#log").insertAdjacentHTML("afterbegin", row(e));
}
function dialog(title, html, action, label) {
  review = null;
  modal.innerHTML = `<div class="head"><h2>${esc(title)}</h2><div class="grow"></div>${btn("dismiss", "x")}</div>${html}<div class="tools">${btn("dismiss", "x", "Cancel")}${btn(action, "arrow-right", label, "", "primary")}</div>`;
  if (!modal.open) modal.showModal();
}
function newWindow() {
  dialog(
    "New workflow",
    '<p>Open a separate window with its own orchestrator.</p><label>Project folder<input id="newpath" autocomplete="off"></label>',
    "openproject",
    "Open window",
  );
  $("#newpath").value = info.root;
  $("#newpath").select();
}
function add(kind) {
  dialog(
    "Add subscription",
    `<p>Use your own subscription. Sign-in opens in the provider’s browser flow. Kivuno never asks for an API key.</p><label>Provider<select id="kind"><option value="codex">Codex</option><option value="claude">Claude Code</option></select></label><label>Profile name<input id="label" maxlength="40" placeholder="e.g. Personal" autocomplete="off"></label><label>Model ID · optional<input id="model" placeholder="CLI default"></label>`,
    "connect",
    "Continue to sign-in",
  );
  $("#kind").value = kind || "codex";
  $("#label").focus();
}
let queued = null,
  draft = "",
  last = null;
// Put a goal back in the box, above text that was typed since.
function restore(goal) {
  const typed = $("#prompt").value.trim();
  $("#prompt").value = [goal, typed !== goal && typed]
    .filter(Boolean)
    .join("\n\n");
}
function prepare() {
  if (starting) return;
  if (loadingRecord) return toast("Wait for the workflow to load.");
  if (queued) return toast("One follow-up is already queued.");
  if (!profiles.some((a) => a.online)) return add();
  if (!$("#prompt").value.trim()) {
    toast("Enter a goal first");
    return $("#prompt").focus();
  }
  const coding = $("#mode").value === "code",
    lead = $("#leader").value;
  queueBlocked = false;
  dialog(
    busy ? "Queue a follow-up" : "Review workflow",
    `<p>${coding ? "Edit on an isolated Git branch." : "Inspect sources and write a research record."} Up to 8 tasks, 3 workers at once, 2 attempts and 45 minutes for dispatch.</p><b>Orchestrator · ${esc(account(lead)?.label || "Auto")}</b><h3>Participating profiles</h3>${profiles
      .filter((a) => a.online)
      .map(
        (a) =>
          `<label><input type="checkbox" class="member" value="${a.id}" ${lead === a.id ? "checked disabled" : full(a) ? "" : "checked"}>${esc(a.label)} · ${provider(a)}${full(a) ? " · at limit" : ""}</label>`,
      )
      .join(
        "",
      )}${coding ? `<label>Trusted check<select id="suite"><option value="diff">Git format check only · tests nothing · local</option><option value="cargo">cargo test --locked --offline</option><option value="node">node --test</option><option value="python">python -B -m unittest discover -v</option></select></label><div id="declared" hidden><label>Test folder<input id="suitepath" maxlength="220" placeholder="Project root" autocomplete="off"></label><label>Required test IDs · one per line, optional<textarea id="required" rows="2" placeholder="test_module.TestClass.test_name"></textarea></label><label>Fewest passing tests<input id="minimum" type="number" min="1" value="1"></label></div>${info.repo ? `<label><input type="checkbox" id="push">Push the tested commit to ${esc(info.repo)} on kivuno/* and trigger configured Actions. Requires a test suite.</label>` : "<small>No supported GitHub origin. Local only.</small>"}` : ""}<label><input type="checkbox" id="consent">I trust this project${coding ? ", its test code and any enabled Actions" : ""}. Paid overages are off and my selected services have no extra charges.</label>`,
    "dispatch",
    busy ? "Queue message" : "Start workflow",
  );
  review = { run: active, lead, mode: $("#mode").value };
  if (coding) {
    $("#suite").onchange = () => {
      $("#declared").hidden = $("#suite").value === "diff";
    };
    if (retry?.mode === "code" && retry.parent === (active?.run || "")) {
      $("#suite").value = retry.suite;
      $("#suitepath").value = retry.suite_path;
      $("#required").value = retry.required.join("\n");
      $("#minimum").value = retry.minimum;
      $("#suite").onchange();
    }
  }
}
function start(req) {
  pending = req;
  starting = true;
  send("run", req);
}
function dispatch() {
  if (starting || loadingRecord || !modal.open || !review) return;
  if (
    review.run !== active ||
    review.lead !== $("#leader").value ||
    review.mode !== $("#mode").value
  ) {
    modal.close();
    return toast("Workflow changed. Review the request again.");
  }
  if (queueBlocked) {
    modal.close();
    return toast("Follow-up held. Review the blocked run.");
  }
  const goal = $("#prompt").value.trim(),
    accounts = all(".member:checked").map((el) => el.value),
    suite = $("#suite")?.value || "",
    push = !!$("#push")?.checked,
    functional = suite && suite !== "diff",
    minimum = functional ? Number($("#minimum").value) : 1,
    invalidMinimum = !Number.isSafeInteger(minimum) || minimum < 1;
  if (
    invalidMinimum ||
    !accounts.length ||
    !$("#consent").checked ||
    (push && suite === "diff")
  ) {
    let e = $("#warn");
    if (!e) {
      e = document.createElement("div");
      e.id = "warn";
      e.className = "bad";
      modal.append(e);
    }
    e.textContent = invalidMinimum
      ? "Fewest passing tests must be a positive integer."
      : "Choose a profile, confirm the limits and select tests for push.";
    return;
  }
  const req = {
    goal,
    accounts,
    suite,
    suite_path: functional ? $("#suitepath").value.trim() : "",
    required: (functional ? $("#required").value : "")
      .split("\n")
      .map((s) => s.trim())
      .filter(Boolean),
    minimum,
    confirmed: true,
    approve_push: push,
    repo: push ? info.repo : "",
    mode: $("#mode").value,
    lead: $("#leader").value,
    parent: active?.run || "",
  };
  modal.close();
  if (busy) {
    queued = req;
    $("#prompt").value = "";
    lead();
    return;
  }
  start(req);
}
function focusPane(id) {
  if (zoom !== id) zoom = "";
  focus = id;
  show("desk");
  terms.get(id)?.term.focus();
}
document.addEventListener("click", (e) => {
  const el = e.target.closest("[data-do]");
  if (!el) {
    const id = e.target.closest("[data-pane]")?.dataset.pane;
    if (id) {
      focus = id;
      sidebar();
      layout();
    }
    return;
  }
  const { do: op, id = "" } = el.dataset;
  switch (op) {
    case "side":
      $("aside").hidden = !$("aside").hidden;
      break;
    case "quit":
      if (busy) return toast("Stop the workflow first.");
      dialog(
        "Close window?",
        "<p>Open shells will close. Agent records stay on disk.</p>",
        "closewin",
        "Close",
      );
      break;
    case "closewin":
      send("quit");
      break;
    case "full":
      send("fullscreen");
      break;
    case "new":
      newWindow();
      break;
    case "openproject":
      send("new", { path: $("#newpath").value.trim() });
      modal.close();
      break;
    case "providers":
    case "records":
      show(op);
      break;
    case "tab":
      zoom = "";
      show(id);
      break;
    case "load":
      if (loadingRecord) return toast("Wait for the workflow to load.");
      if (!busy && !starting) {
        loadingRecord = id;
        send("load", { id });
      } else toast("Finish this run before switching records.");
      break;
    case "terminal":
      newTerm(id);
      break;
    case "focus":
      focusPane(id);
      break;
    case "zoom":
      zoom = zoom === id ? "" : id;
      focusPane(id);
      break;
    case "expand":
      zoom = "";
      show(page === "lead" ? "desk" : "lead");
      break;
    case "priority": {
      const t = tasks.get(id);
      t.priority = (t.priority % 3) + 1;
      t.el.querySelector(".bar small").textContent = label(t);
      sidebar();
      layout();
      break;
    }
    case "close": {
      if (!removeTerm(id)) break;
      send("close", { id });
      if (!terms.size && !tasks.size) newTerm();
      else show("desk");
      break;
    }
    case "add":
      add(id);
      break;
    case "connect":
      if (!$("#label").value.trim()) return $("#label").focus();
      send("add", {
        kind: $("#kind").value,
        label: $("#label").value.trim(),
        model: $("#model").value.trim(),
      });
      modal.close();
      break;
    case "refresh":
    case "login":
      send(op, { id });
      break;
    case "dismiss":
      modal.close();
      break;
    case "run":
      if (busy) {
        if (!queued && $("#prompt").value.trim()) prepare();
        else {
          if (queued) restore(queued.goal);
          queued = null;
          send("stop");
          lead();
          toast("Stopping active turns…");
        }
      } else prepare();
      break;
    case "dispatch":
      dispatch();
      break;
    case "compose":
      $("#prompt").focus();
      break;
    case "filter":
      filter = id;
      detail();
      break;
    case "keys":
      dialog(
        "Keyboard shortcuts",
        "<pre>Ctrl Shift T    New terminal\nCtrl Shift N    New workflow window\nCtrl Shift K    Orchestrator\nCtrl Enter      Review goal or queue follow-up\nF11             Full screen\nEscape          Restore pane or close dialog, outside a terminal</pre>",
        "dismiss",
        "Done",
      );
      break;
  }
});
document.addEventListener(
  "keydown",
  (e) => {
    if (modal.open) return;
    const k = e.key.toUpperCase();
    if (k === "F11") send("fullscreen");
    else if (k === "ESCAPE" && !e.target.closest?.(".surface")) {
      zoom = "";
      show("desk");
    } else if (e.ctrlKey && e.shiftKey && k === "N") newWindow();
    else if (e.ctrlKey && e.shiftKey && k === "T") newTerm();
    else if (e.ctrlKey && e.shiftKey && k === "K") show("lead");
    else if (e.ctrlKey && k === "ENTER" && e.target === $("#prompt")) prepare();
    else return;
    e.preventDefault();
    e.stopPropagation();
  },
  true,
);
$("#prompt").oninput = sender;
window.receive = (m) => {
  switch (m.type) {
    case "init":
      info = m;
      profiles = m.accounts;
      runs = m.history;
      $("#branch").textContent = m.branch || "Local";
      $("#crumb").innerHTML = ico("folder") + esc(m.root);
      $("#project").innerHTML =
        `<button data-do="tab" data-id="desk">${ico("workflow")}<span class="item">${esc(m.root.split(/[\\/]/).pop() || m.root)}<small>Local workspace</small></span></button>`;
      newTerm();
      break;
    case "pty": {
      const bytes = Uint8Array.from(atob(m.bytes), (c) => c.charCodeAt(0));
      const t = terms.get(m.id);
      if (!t) break;
      // Decode per shell. A packet may end inside a multi-byte character.
      const text = t.decoder.decode(bytes, { stream: true });
      const drawn = () => send("drawn", { id: m.id });
      if (text) t.term.write(text, drawn);
      else drawn();
      if (info.smoke) {
        smokeText += text;
        if (
          smokeText.includes("KIVUNO_OK") &&
          $("#sessions button") &&
          $("#compose")
        ) {
          show("providers");
          show("records");
          show("desk");
          t.fit.fit();
          const screen = t.term.element
            .querySelector(".xterm-screen")
            .getBoundingClientRect();
          const surface = t.term.element.parentElement.getBoundingClientRect();
          send("smoke-ok", {
            width: screen.width,
            height: screen.height,
            right: surface.right - screen.right,
            bottom: surface.bottom - screen.bottom,
          });
        }
      }
      break;
    }
    case "exit": {
      const t = terms.get(m.id);
      if (t) t.term.write(t.decoder.decode() + "\r\n[Shell exited]\r\n");
      break;
    }
    case "profiles":
      profiles = m.data;
      loading.delete(m.id);
      if (m.error) toast(m.error);
      show(m.select || page);
      break;
    case "loading":
      loading.set(m.id, m.login);
      detail();
      break;
    case "load":
      if (loadingRecord && loadingRecord !== m.run.run) break;
      loadingRecord = null;
      reset();
      active = m.run;
      for (const e of m.events) append(e, true);
      liveSnapshot = !!m.live;
      if (!liveSnapshot) settle();
      show("lead");
      latest($("#conversation"));
      break;
    case "running":
      last = active;
      reset();
      busy = true;
      const typed = $("#prompt").value;
      $("#prompt").value =
        starting && typed.trim() !== pending.goal
          ? [draft, typed].filter(Boolean).join("\n\n")
          : draft;
      starting = false;
      retry = null;
      draft = "";
      show("desk");
      $("#conversation").innerHTML =
        '<p class="muted">Checking subscriptions…</p>';
      break;
    case "event":
      append(m.data);
      if (
        active &&
        m.data.tag === "workspace" &&
        !Array.from(terms.values()).some((t) => t.cwd === active.cwd)
      ) {
        const term = newTerm(active.run, true);
        if (term) term.cwd = active.cwd;
      }
      break;
    case "idle":
      // A refused start reloads its parent. That older record must not
      // authorize a queue dialog that was opened during this attempt.
      queueBlocked = !active || events.at(-1)?.tag !== "complete";
      busy = false;
      for (const a of profiles.filter((a) => a.online))
        if (!queued) send("refresh", { id: a.id });
      runs = m.history;
      settle();
      if (events.at(-1)?.tag === "blocked")
        toast("Workflow paused. Review the orchestrator log.");
      if (!active) {
        // The host refused before the run began. The next try continues the same run.
        active = last;
        retry = pending;
        if (queued) {
          restore(queued.goal);
          queued = null;
        }
        if (pending) restore(pending.goal);
        toast(`Not started. ${events.at(-1)?.text || ""}`);
        if (last) send("load", { id: last.run });
      }
      sidebar();
      lead();
      detail();
      if (queued) {
        const next = queued;
        queued = null;
        if (events.at(-1)?.tag === "complete") {
          // The host can refuse the run. The text leaves the box when it starts.
          draft = $("#prompt").value;
          $("#prompt").value = next.goal;
          start({ ...next, parent: active.run });
        } else {
          restore(next.goal);
          toast("Follow-up held. Review the blocked run.");
        }
      }
      break;
    case "error":
      if (m.op === "load" && m.id === loadingRecord) loadingRecord = null;
      if (m.op === "open" && removeTerm(m.id)) {
        sidebar();
        layout();
      }
      toast(m.text);
      if (starting && (!m.op || m.op === "run")) {
        starting = false;
        retry = pending;
        if ($("#prompt").value.trim() === pending.goal) $("#prompt").value = "";
        if (draft) restore(draft);
        draft = "";
        restore(pending.goal);
      }
      break;
  }
};
setInterval(() => ($("#clock").textContent = time(Date.now())), 1000);
send("init");
