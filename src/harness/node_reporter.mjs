// Host-owned reporter for `node --test`. Node passes structured events and writes the
// result to a file chosen by Kivuno. Console output from the project is not an input.
// The host derives all counts and the verdict from the recorded outcomes.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const RANK = ["passed", "expected_failure", "skipped", "failed", "error"];

export default async function* report(events) {
  const outcomes = new Map();
  const empty = [];
  const stack = [];
  const cwd = process.cwd();
  const real = fs.realpathSync.native(cwd);
  const name = (file) => {
    // Node reports real paths, and the run folder can be reached through a junction.
    const within = path.relative(real, file);
    const inside = !within.startsWith("..") && !path.isAbsolute(within);
    return (inside ? within : path.relative(cwd, file)).replaceAll("\\", "/");
  };
  const note = (id, outcome) => {
    const old = outcomes.get(id) ?? outcome;
    outcomes.set(
      id,
      RANK.indexOf(outcome) > RANK.indexOf(old) ? outcome : old,
    );
  };
  for await (const { type, data } of events) {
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
      // A test can have the name of its file, but not at the start of it.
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
      if (outcome === "passed") empty.push(file);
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
