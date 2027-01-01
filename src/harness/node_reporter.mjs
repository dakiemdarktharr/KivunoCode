// Host-owned reporter for `node --test`. Node passes structured events and writes the
// result to a file chosen by Kivuno. Console output from the project is not an input.
// The host derives all counts and the verdict from the recorded outcomes.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const RANK = ["passed", "expected_failure", "skipped", "failed", "error"];

export default async function* report(events) {
  const outcomes = new Map();
  const possibleWrappers = [];
  const tested = new Set();
  const stack = [];
  const cwd = process.cwd();
  // Normalize both sides. Node may use either the junction or its target,
  // and the host may give the working directory a short Windows name.
  const real = fs.realpathSync.native(cwd);
  const paths = new Map();
  const name = (file) => {
    if (paths.has(file)) return paths.get(file);
    let relative;
    try {
      relative = path.relative(real, fs.realpathSync.native(file));
    } catch {
      // Synthetic locations and files that disappeared during the run.
      relative = path.relative(cwd, file);
    }
    const result = relative.replaceAll("\\", "/");
    paths.set(file, result);
    return result;
  };
  const note = (id, outcome) => {
    const old = outcomes.get(id) ?? outcome;
    outcomes.set(
      id,
      RANK.indexOf(outcome) > RANK.indexOf(old) ? outcome : old,
    );
  };
  for await (const { type, data } of events) {
    if (type === "test:summary" && data.file && data.counts?.tests > 0)
      tested.add(name(data.file));
    if (type === "test:start") {
      stack.length = data.nesting;
      stack.push({ name: data.name, children: 0, passed: 0 });
      continue;
    }
    if (type !== "test:pass" && type !== "test:fail") continue;
    const node = stack[data.nesting] ?? { children: 0, passed: 0 };
    const parent = stack[data.nesting - 1];
    const file = data.file ? name(data.file) : "";
    const wrapper =
      data.nesting === 0 &&
      data.file &&
      // A file wrapper and a real test can share this location and name.
      (data.line ?? 1) === 1 &&
      (data.column ?? 1) === 1 &&
      name(path.resolve(data.name)) === file;
    const failure = data.details?.error?.failureType;
    let outcome =
      type === "test:fail"
        ? failure && failure !== "testCodeFailure" && failure !== "subtestsFailed"
          ? "error"
          : "failed"
        : "passed";
    if (data.skip !== undefined && data.skip !== false) outcome = "skipped";
    else if (data.todo !== undefined && data.todo !== false)
      outcome = "expected_failure";
    else if (
      outcome === "passed" &&
      data.expectFailure !== undefined &&
      data.expectFailure !== false
    )
      outcome = "expected_failure";
    else if (wrapper) {
      // Node reports a file without any test() call as one passing test.
      if (outcome === "passed") possibleWrappers.push([file, data.name, node]);
      else if (failure !== "subtestsFailed") note(file, "error");
      continue;
    } else if (outcome === "passed" && node.children && !node.passed)
      outcome = "skipped";
    if (parent) {
      parent.children++;
      if (outcome === "passed") parent.passed++;
    }
    // A suite only groups tests. Record it when it hides or breaks them.
    if (
      data.details?.type === "suite" &&
      (outcome === "passed" || (node.children && outcome !== "error"))
    )
      continue;
    const names = stack.slice(0, data.nesting).map((n) => n.name);
    note([file, ...names, data.name].join(" > "), outcome);
  }
  // The per-file summary distinguishes a test declared at line 1, column 1
  // from a file that Node considered successful without running any tests.
  const empty = [];
  for (const [file, title, node] of possibleWrappers) {
    if (!tested.has(file)) empty.push(file);
    else note([file, title].join(" > "), node.children && !node.passed ? "skipped" : "passed");
  }
  // Written by node_exit.cjs in this folder.
  const here = path.dirname(fileURLToPath(import.meta.url));
  const early = fs
    .readdirSync(here)
    .filter((f) => f.startsWith(`${process.pid}-`) && f.endsWith(".early"))
    .map((f) => name(fs.readFileSync(path.join(here, f), "utf8")));
  yield JSON.stringify({
    runner: `Node ${process.version}`,
    discovered: [...outcomes.keys(), ...empty],
    outcomes: Object.fromEntries(outcomes),
    unfinished: early.sort(),
  });
}
