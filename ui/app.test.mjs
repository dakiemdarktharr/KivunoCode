// Runs app.js against a small stand-in for the page. `cargo test` starts this file.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import vm from "node:vm";

const source = readFileSync(new URL("app.js", import.meta.url), "utf8");

class Element {
  dataset = {};
  style = {};
  value = "";
  innerHTML = "";
  textContent = "";
  open = false;
  scrolls = 0;
  scrollHeight = 0;
  set scrollTop(_) {
    this.scrolls++;
  }
  parts = new Map();
  classes = new Set();
  classList = {
    toggle: (name, on) =>
      on ? this.classes.add(name) : this.classes.delete(name),
  };
  querySelector(name) {
    if (!this.parts.has(name)) this.parts.set(name, new Element());
    return this.parts.get(name);
  }
  get lastElementChild() {
    return this.querySelector(":last-child");
  }
  insertAdjacentHTML(_, html) {
    this.innerHTML += html;
  }
  append() {}
  remove() {}
  focus() {}
  select() {}
  showModal() {
    this.open = true;
  }
  close() {
    this.open = false;
  }
}

function page(members = ["a"]) {
  const sent = [],
    written = [],
    handlers = {},
    focused = [],
    root = new Element();
  class Terminal {
    cols = 90;
    rows = 24;
    loadAddon() {}
    open() {}
    onData(f) { this.data = f; }
    onBinary(f) { this.binary = f; }
    dispose() {}
    onResize() {}
    attachCustomKeyEventHandler() {}
    focus() {
      focused.push(this);
    }
    write(data, drawn) {
      written.push({ data, drawn });
    }
  }
  const window = { ipc: { postMessage: (m) => sent.push(JSON.parse(m)) } };
  const context = vm.createContext({
    window,
    icons: {},
    Terminal,
    FitAddon: { FitAddon: class { fit() {} } },
    ResizeObserver: class { observe() {} disconnect() {} },
    TextDecoder,
    btoa,
    document: {
      querySelector: (s) => root.querySelector(s),
      querySelectorAll: (s) => (s === ".member:checked" ? members.map((value) => ({ value })) : []),
      createElement: () => new Element(),
      addEventListener: (type, f) => (handlers[type] = f),
    },
    atob,
    setTimeout: () => 0,
    clearTimeout() {},
    setInterval() {},
  });
  vm.runInContext(source, context);
  const p = {
    sent,
    written,
    focused,
    $: (s) => root.querySelector(s),
    read: (code) => vm.runInContext(code, context),
    receive: (m) => window.receive(m),
    event: (id, tag, meta = null) =>
      window.receive({ type: "event", data: { at: 1, id, tag, text: "", meta } }),
    click: (op, id) =>
      handlers.click({ target: { closest: () => ({ dataset: { do: op, id } }) } }),
    key(key, terminal) {
      let kept = true;
      handlers.keydown({
        key,
        target: { closest: () => (terminal ? {} : null) },
        preventDefault: () => (kept = false),
        stopPropagation: () => (kept = false),
      });
      return kept;
    },
    /** Start a run, type a follow-up and queue it. */
    queue() {
      p.receive({ type: "running" });
      p.event("lead", "user", run);
      p.$("#prompt").value = "next goal";
      p.click("run");
      p.$("#consent").checked = true;
      p.click("dispatch");
      assert.equal(p.$("#prompt").value, "");
      sent.length = 0;
    },
  };
  p.receive({
    type: "init",
    root: "D:\\project",
    accounts: [{ id: "a", kind: "codex", label: "A", online: true }],
    history: [],
  });
  return p;
}
const run = { run: "1", goal: "g", mode: "research", lead: "a", cwd: "D:\\w" };

test("terminal output is decoded and confirmed", () => {
  const p = page();
  const data = Buffer.from("Đã xong ✓\r\n");
  p.receive({ type: "pty", id: "shell.1", bytes: data.toString("base64") });
  assert.deepEqual(Buffer.from(p.written[0].data), data);
  assert.equal(p.sent.at(-1).op, "open");
  p.written[0].drawn();
  assert.deepEqual(p.sent.at(-1), { op: "drawn", id: "shell.1" });
});
test("Escape belongs to the program in a terminal", () => {
  const p = page();
  assert.equal(p.key("Escape", true), true);
  assert.equal(p.key("Escape", false), false);
  assert.equal(p.key("F11", true), false);
});
test("the send button follows the text during a run", () => {
  const p = page();
  p.receive({ type: "running" });
  p.event("lead", "user", run);
  assert.equal(p.$("#send").title, "Stop workflow");
  p.$("#prompt").value = "next";
  p.$("#prompt").oninput();
  p.event("lead", "plan");
  assert.equal(p.$("#send").title, "Queue message");
  assert.equal(p.$("#send").classes.has("stop"), false);
});
test("a refused follow-up stays in the box", () => {
  const p = page();
  p.queue();
  p.event("lead", "complete", {});
  p.receive({ type: "idle", history: [] });
  assert.equal(p.sent.at(-1).op, "run");
  assert.equal(p.sent.at(-1).parent, "1");
  p.receive({ type: "error", text: "Wait for connection checks" });
  assert.equal(p.$("#prompt").value, "next goal");
  p.receive({ type: "running" });
  assert.equal(p.$("#prompt").value, "");
});
test("a follow-up that did not begin still belongs to its run", () => {
  const p = page();
  p.receive({ type: "load", run, events: [] });
  const attempt = () => {
    p.$("#prompt").value = "next goal";
    p.click("run");
    p.$("#consent").checked = true;
    p.click("dispatch");
    return p.sent.at(-1);
  };
  assert.equal(attempt().parent, "1");
  p.receive({ type: "running" });
  p.event("host", "blocked");
  p.receive({ type: "idle", history: [] });
  assert.equal(p.$("#prompt").value, "next goal");
  assert.equal(attempt().parent, "1");
});
test("Stop returns the queued follow-up", () => {
  const p = page();
  p.queue();
  p.click("run");
  assert.deepEqual(p.sent, [{ op: "stop" }]);
  assert.equal(p.$("#prompt").value, "next goal");
  p.event("lead", "complete", {});
  p.receive({ type: "idle", history: [] });
  assert.equal(p.sent.some((m) => m.op === "run"), false);
});
test("text typed after a queued follow-up is kept", () => {
  const p = page();
  p.queue();
  p.$("#prompt").value = "a later idea";
  p.event("lead", "complete", {});
  p.receive({ type: "idle", history: [] });
  assert.equal(p.sent.at(-1).goal, "next goal");
  p.receive({ type: "running" });
  assert.equal(p.$("#prompt").value, "a later idea");
});
test("a held follow-up joins text typed since", () => {
  const p = page();
  p.queue();
  p.$("#prompt").value = "a later idea";
  p.event("lead", "blocked", {});
  p.receive({ type: "idle", history: [] });
  assert.equal(p.$("#prompt").value, "next goal\n\na later idea");
});
test("a saved run scrolls once", () => {
  const p = page();
  const at = (id, tag, meta) => ({ at: 1, id, tag, text: "", meta });
  const events = [
    at("lead", "user", run),
    at("one", "task", { priority: 3, instruction: "i", check: "c" }),
  ];
  for (let i = 0; i < 50; i++)
    events.push(at("one", "output"), at("lead", "plan"));
  p.receive({ type: "load", run, events });
  const feed = p.read('tasks.get("one").el').lastElementChild;
  assert.equal(p.$("#conversation").scrolls, 1);
  assert.equal(feed.scrolls, 0);
  p.click("tab", "desk");
  assert.equal(feed.scrolls, 1);
  p.event("one", "output");
  assert.equal(feed.scrolls, 2);
});
test("a saved run shows no running task", () => {
  const p = page();
  const at = (id, tag, meta) => ({ at: 1, id, tag, text: "", meta });
  const task = { priority: 3, instruction: "i", check: "c" };
  p.receive({
    type: "load",
    run,
    events: [
      at("lead", "user", run),
      at("one", "task", task),
      at("two", "task", task),
      at("one", "claim", { account: "a" }),
      at("two", "pass", {}),
    ],
  });
  assert.equal(
    p.read("[...tasks.values()].map((t) => t.status).join()"),
    "blocked,pass",
  );
  p.click("priority", "one");
  assert.equal(p.read('tasks.get("one").el').querySelector(".bar small").textContent, "A · P1");
});
test("the worktree terminal does not take the keyboard", () => {
  const p = page();
  p.receive({ type: "running" });
  p.event("lead", "user", run);
  p.click("tab", "lead");
  p.focused.length = 0;
  p.event("host", "workspace");
  const open = p.sent.filter((m) => m.op === "open").at(-1);
  assert.equal(open.run, "1");
  assert.equal(p.focused.length, 0);
  assert.equal(p.read("page"), "lead");
  p.click("terminal", "");
  assert.equal(p.focused.length, 1);
  assert.equal(p.read("page"), "desk");
});
test("a profile at its limit is not selected", () => {
  const p = page();
  const full = { primary: { usedPercent: 100 } };
  p.receive({
    type: "profiles",
    data: [
      { id: "a", kind: "codex", label: "A", online: true, limits: {} },
      { id: "b", kind: "codex", label: "B", online: true, limits: full },
    ],
  });
  p.$("#prompt").value = "goal";
  p.click("run");
  const html = p.read("modal").innerHTML;
  assert.match(html, /value="a" checked/);
  assert.doesNotMatch(html, /value="b" checked/);
  assert.match(html, /B · Codex · at limit/);
});
test("a new event adds one record", () => {
  const p = page();
  p.receive({ type: "load", run, events: [] });
  p.event("lead", "user", run);
  p.click("tab", "records");
  p.$("#detail").innerHTML = "kept";
  p.$("#log").innerHTML = "kept";
  p.event("one", "output");
  assert.equal(p.$("#detail").innerHTML, "kept");
  assert.match(p.$("#log").innerHTML, /kept/);
  assert.match(p.$("#log").innerHTML, /one \/ output/);
  p.click("filter", "command");
  assert.doesNotMatch(p.$("#log").innerHTML, /one \/ /);
  p.event("two", "output");
  assert.doesNotMatch(p.$("#log").innerHTML, /two \/ /);
  p.event("two", "command");
  assert.match(p.$("#log").innerHTML, /two \/ /);
});
test("a refused follow-up shows the run it belongs to", () => {
  const p = page();
  p.receive({ type: "load", run, events: [] });
  p.receive({ type: "running" });
  p.receive({
    type: "event",
    data: { at: 1, id: "host", tag: "blocked", text: "A at limit", meta: null },
  });
  p.sent.length = 0;
  p.receive({ type: "idle", history: [] });
  assert.equal(p.sent.find((m) => m.op === "load")?.id, "1");
  assert.match(p.$("#toast").textContent, /A at limit/);
});
test("a run with a queued follow-up can be stopped while typing", () => {
  const p = page();
  p.queue();
  p.$("#prompt").value = "a later idea";
  p.$("#prompt").oninput();
  assert.equal(p.$("#send").title, "Stop workflow");
  p.click("run");
  assert.deepEqual(p.sent, [{ op: "stop" }]);
  assert.equal(p.$("#prompt").value, "next goal\n\na later idea");
});
test("text typed later returns when the host refuses the follow-up", () => {
  const p = page();
  p.queue();
  p.$("#prompt").value = "a later idea";
  p.event("lead", "complete", {});
  p.receive({ type: "idle", history: [] });
  p.receive({ type: "error", text: "Wait for connection checks" });
  assert.equal(p.$("#prompt").value, "next goal\n\na later idea");
  p.receive({ type: "running" });
  assert.equal(p.$("#prompt").value, "");
});

test("a queue dialog cannot start work after a blocked run", () => {
  const p = page();
  p.receive({ type: "running" });
  p.event("lead", "user", run);
  p.$("#prompt").value = "wait for success";
  p.click("run");
  p.event("host", "blocked");
  p.receive({ type: "idle", history: [] });
  p.$("#consent").checked = true;
  p.click("dispatch");
  assert.equal(p.sent.some((m) => m.op === "run"), false);
  assert.equal(p.$("#prompt").value, "wait for success");
});

test("waiting for a start keeps typing and prevents a second dispatch", () => {
  const p = page();
  p.$("#prompt").value = "first";
  p.click("run");
  p.$("#consent").checked = true;
  p.click("dispatch");
  p.$("#prompt").value = "first with changes";
  p.click("run");
  p.click("dispatch");
  assert.equal(p.sent.filter((m) => m.op === "run").length, 1);
  p.receive({ type: "running" });
  assert.equal(p.$("#prompt").value, "first with changes");
});

test("an unrelated error leaves a queued draft alone", () => {
  const p = page();
  p.queue();
  p.$("#prompt").value = "later";
  p.event("lead", "complete", {});
  p.receive({ type: "idle", history: [] });
  p.receive({ type: "error", op: "open", text: "12 terminal limit" });
  p.receive({ type: "running" });
  assert.equal(p.$("#prompt").value, "later");
});

test("refused start restores messages in the order written", () => {
  const p = page();
  p.$("#prompt").value = "first";
  p.click("run");
  p.$("#consent").checked = true;
  p.click("dispatch");
  p.receive({ type: "running" });
  p.$("#prompt").value = "second";
  p.click("run");
  p.$("#consent").checked = true;
  p.click("dispatch");
  p.$("#prompt").value = "third";
  p.event("host", "blocked");
  p.receive({ type: "idle", history: [] });
  assert.equal(p.$("#prompt").value, "first\n\nsecond\n\nthird");
});

test("loading a snapshot from an active window keeps tasks running", () => {
  const p = page();
  const at = (id, tag, meta) => ({ at: 1, id, tag, text: "", meta });
  p.receive({
    type: "load", run, live: true,
    events: [
      at("lead", "user", run),
      at("one", "task", { priority: 3 }),
      at("one", "claim", { account: "a" }),
    ],
  });
  assert.equal(p.read('tasks.get("one").status'), "running");
  assert.match(p.$("#status").innerHTML, /another window/i);
  assert.equal(p.read("busy"), false);
});

test("a refused request keeps its test requirements for review", () => {
  const p = page();
  p.$("#prompt").value = "goal";
  p.$("#mode").value = "code";
  p.click("run");
  p.$("#suite").value = "python";
  p.$("#required").value = "test_a.T.test_one";
  p.$("#suitepath").value = "suite";
  p.$("#minimum").value = "2";
  p.$("#consent").checked = true;
  p.click("dispatch");
  p.receive({ type: "error", op: "run", text: "Wait for connection checks" });
  // Emulate the replacement of the dialog's inputs.
  for (const id of ["suite", "suitepath", "required", "minimum"])
    p.$("#" + id).value = "";
  p.click("run");
  assert.equal(p.$("#suite").value, "python");
  assert.equal(p.$("#suitepath").value, "suite");
  assert.equal(p.$("#required").value, "test_a.T.test_one");
  assert.equal(+p.$("#minimum").value, 2);
});

test("typing before the start acknowledgement survives", () => {
  const p = page();
  p.$("#prompt").value = "goal";
  p.click("run");
  p.$("#consent").checked = true;
  p.click("dispatch");
  p.$("#prompt").value = "new idea";
  p.receive({ type: "running" });
  assert.equal(p.$("#prompt").value, "new idea");
});

test("failed terminal opens release their own slots", () => {
  const p = page();
  for (let i = 0; i < 11; i++) {
    p.click("terminal", "1");
    p.receive({ type: "error", op: "open", id: p.sent.at(-1).id, text: "Folder missing" });
  }
  p.sent.length = 0;
  p.click("terminal", "");
  assert.equal(p.sent.at(-1)?.op, "open");
  assert.equal(p.read("terms.size"), 2);
  assert.equal(p.read('terms.has("shell.1")'), true);
});

test("a UTF-8 continuation byte at the packet boundary survives xterm", async () => {
  const p = page();
  const { Terminal } = (await import("../vendor/xterm.js")).default;
  const terminal = new Terminal();
  try {
    for (const chunk of [[0x41, 0xe2, 0x80], [0x93, 0x42]]) {
      p.receive({type:"pty", id:"shell.1", bytes:Buffer.from(chunk).toString("base64")});
    }
    for (const { data } of p.written)
      await new Promise((resolve) => terminal.write(data, resolve));
    assert.equal(terminal.buffer.active.getLine(0).translateToString(true), "A–B");
  } finally {
    terminal.dispose();
  }
});

test("the terminal sends VT200 bytes unchanged as well as SGR text", () => {
  const p = page();
  const term = p.read('terms.get("shell.1").term');
  const bytes = Buffer.from([27, 91, 77, 32, 34, 200]);
  term.binary?.(bytes.toString("latin1"));
  assert.deepEqual(p.sent.at(-1), {op:"write", id:"shell.1", bytes:bytes.toString("base64")});
  term.data("\x1b[<0;2;2M");
  assert.equal(p.sent.at(-1).text, "\x1b[<0;2;2M");
});

test("a fractional test minimum cannot start a run", () => {
  const p = page();
  p.$("#prompt").value = "goal";
  p.$("#mode").value = "code";
  p.click("run");
  p.$("#suite").value = "python";
  p.$("#minimum").value = "1.9";
  p.$("#consent").checked = true;
  p.click("dispatch");
  assert.equal(p.sent.some((m) => m.op === "run"), false);
  assert.match(p.$("#warn").textContent, /integer/i);
  p.$("#minimum").value = "2";
  p.click("dispatch");
  assert.equal(p.sent.at(-1).minimum, 2);
});

test("a failed turn leaves the online list before the checker finishes", () => {
  const p = page();
  p.receive({
    type: "profiles",
    data: ["a", "b"].map((id) => ({
      id, label: id, kind: "codex", online: true, skills: [], plugins: [],
    })),
  });
  p.receive({ type: "running" });
  p.event("lead", "user", run);
  p.event("edit", "task", { priority: 3 });
  p.event("audit", "task", { priority: 2 });
  p.event("edit", "claim", { account: "b" });
  p.event("audit", "claim", { account: "a" });
  p.event("audit", "usage", { account: "a", input: 1, output: 1 });
  p.event("edit", "turn_failed", { account: "b" });
  p.event("review", "claim", { account: "b" });
  p.click("tab", "b");
  const html = p.$("#detail").innerHTML;
  assert.match(html, />review</);
  assert.doesNotMatch(html, />edit</);
  assert.equal(p.read('tasks.get("edit").status'), "blocked");
});

test("reloading a completed parent cannot authorize a refused queue dialog", () => {
  const p = page();
  const previous = {
    type: "load", run,
    events: [{ at: 1, id: "host", tag: "complete", text: "", meta: {} }],
  };
  p.receive(previous);
  p.$("#prompt").value = "first";
  p.click("run");
  p.$("#consent").checked = true;
  p.click("dispatch");
  p.receive({ type: "running" });
  p.$("#prompt").value = "second";
  p.click("run");
  p.event("host", "blocked");
  p.receive({ type: "idle", history: [] });
  assert.equal(p.sent.at(-1).op, "load");
  p.receive(previous);
  p.$("#consent").checked = true;
  p.click("dispatch");
  assert.equal(p.sent.filter((m) => m.op === "run").length, 1);
  assert.equal(p.$("#prompt").value, "first\n\nsecond");
  p.click("run");
  p.$("#consent").checked = true;
  p.click("dispatch");
  assert.equal(p.sent.at(-1).goal, "first\n\nsecond");
  assert.equal(p.sent.at(-1).parent, "1");
});

test("format-only requests omit hidden suite details", () => {
  const p = page();
  p.$("#prompt").value = "format";
  p.$("#mode").value = "code";
  p.click("run");
  p.$("#suite").value = "python";
  p.$("#suite").onchange();
  p.$("#suitepath").value = "D:\\demo\\tests";
  p.$("#required").value = "test_one.T.test_ok";
  p.$("#minimum").value = "3";
  p.$("#suite").value = "diff";
  p.$("#suite").onchange();
  assert.equal(p.$("#declared").hidden, true);
  p.$("#consent").checked = true;
  p.$("#push").checked = true;
  p.click("dispatch");
  assert.equal(p.sent.some((m) => m.op === "run"), false);
  p.$("#push").checked = false;
  p.click("dispatch");
  const request = p.sent.at(-1);
  assert.equal(request.suite, "diff");
  assert.equal(request.suite_path, "");
  assert.deepEqual(request.required, []);
  assert.equal(request.minimum, 1);
});

test("loading another worktree cannot reuse an earlier review", () => {
  const p = page(["a", "b"]);
  p.receive({
    type: "profiles",
    data: ["a", "b"].map((id) => ({ id, kind: "codex", online: true, label: id.toUpperCase() })),
  });
  p.receive({ type: "load", run: { ...run, mode: "code" }, events: [] });
  p.$("#prompt").value = "edit here";
  p.click("load", "2");
  assert.equal(p.sent.at(-1).op, "load");
  p.click("run");
  p.$("#suite").value = "python";
  p.$("#minimum").value = "1";
  p.receive({
    type: "load",
    run: { ...run, run: "2", mode: "code", lead: "b", cwd: "D:\\w2" },
    events: [],
  });
  p.$("#consent").checked = true;
  p.click("dispatch");
  assert.equal(p.sent.some((m) => m.op === "run"), false);
  assert.equal(p.$("#prompt").value, "edit here");
  p.click("run");
  assert.match(p.$("#modal").innerHTML, /Orchestrator · B/);
  p.$("#consent").checked = true;
  p.click("dispatch");
  assert.equal(p.sent.at(-1).parent, "2");
  assert.equal(p.sent.at(-1).lead, "b");
});

test("a failed load releases the previous workflow for review", () => {
  const p = page();
  p.receive({ type: "load", run, events: [] });
  p.$("#prompt").value = "keep this";
  p.click("load", "2");
  p.click("run");
  assert.equal(p.$("#modal").open, false);
  p.receive({ type: "error", op: "load", id: "2", text: "missing" });
  p.click("run");
  p.$("#consent").checked = true;
  p.click("dispatch");
  assert.equal(p.sent.at(-1).parent, "1");
  assert.equal(p.sent.at(-1).goal, "keep this");
});

test("a change of orchestrator requires a fresh review", () => {
  const p = page();
  p.$("#leader").value = "a";
  p.$("#prompt").value = "keep this";
  p.click("run");
  p.receive({ type: "profiles", data: [] });
  p.$("#consent").checked = true;
  p.click("dispatch");
  assert.equal(p.sent.some((m) => m.op === "run"), false);
  assert.equal(p.$("#prompt").value, "keep this");
});
