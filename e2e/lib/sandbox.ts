// Every file a run writes lives under ROOT, and every process a run starts carries the
// AGENT_KNOWLEDGE_E2E marker in its env. That makes the pre-clean and the leftover check exact:
// they remove the folder and kill the marked processes, and touch nothing else.

import { existsSync, mkdirSync, readdirSync, rmSync, rmdirSync } from "node:fs";
import { join } from "node:path";

export const ROOT = "/tmp/agent-knowledge-e2e";
export const MARKER = "AGENT_KNOWLEDGE_E2E";

export function newRunId(): string {
  const stamp = new Date().toISOString().replace(/[-:]/g, "").replace(/\..*/, "").replace("T", "-");
  return `${stamp}-${Math.random().toString(36).slice(2, 6)}`;
}

/** PIDs of live processes whose env carries the e2e marker (any run, or one run). */
export function markedPids(runId?: string): number[] {
  // `ps -E` appends the env to the command on macOS; `e` does the same on Linux procps.
  const args = process.platform === "darwin" ? ["ps", "-E", "-axww", "-o", "pid=,command="] : ["ps", "axeww", "-o", "pid=,command="];
  const out = Bun.spawnSync(args, { stderr: "ignore" }).stdout.toString();
  const needle = runId ? `${MARKER}=${runId}` : `${MARKER}=`;
  const pids: number[] = [];
  for (const line of out.split("\n")) {
    const match = line.match(/^\s*(\d+)\s+(.*)$/);
    if (!match) continue;
    const [, pid, command] = match;
    if (Number(pid) === process.pid) continue;
    if (command.includes(needle) && command.includes("agent-knowledge")) pids.push(Number(pid));
  }
  return pids;
}

function killAll(pids: number[], signal: NodeJS.Signals) {
  for (const pid of pids) {
    try {
      process.kill(pid, signal);
    } catch {
      // Already gone.
    }
  }
}

/** Start of a run: kill peers that an earlier run left behind and remove its files. */
export function preClean() {
  const stale = markedPids();
  if (stale.length) {
    console.log(`pre-clean · killing ${stale.length} stale peer(s): ${stale.join(" ")}`);
    killAll(stale, "SIGKILL");
  }
  if (existsSync(ROOT)) {
    console.log(`pre-clean · removing ${ROOT}`);
    rmSync(ROOT, { recursive: true, force: true });
  }
}

export function runDir(runId: string): string {
  const dir = join(ROOT, runId);
  mkdirSync(dir, { recursive: true });
  return dir;
}

/** End of a run: stop its peers, remove its folder, and the root if no other run is in it. */
export async function cleanup(runId: string, keep: boolean) {
  const live = markedPids(runId);
  if (live.length) {
    killAll(live, "SIGINT");
    const deadline = Date.now() + 5_000;
    while (Date.now() < deadline && markedPids(runId).length) await Bun.sleep(100);
    killAll(markedPids(runId), "SIGKILL");
    await Bun.sleep(100);
  }
  if (keep) {
    console.log(`cleanup · --keep: left ${join(ROOT, runId)}`);
    return;
  }
  rmSync(join(ROOT, runId), { recursive: true, force: true });
  try {
    if (readdirSync(ROOT).length === 0) rmdirSync(ROOT);
  } catch {
    // Root already gone.
  }
}

/** What a run left behind. Empty means clean. */
export function leftovers(runId: string, keep: boolean): string[] {
  const left: string[] = [];
  const pids = markedPids(runId);
  if (pids.length) left.push(`processes: ${pids.join(" ")}`);
  if (!keep && existsSync(join(ROOT, runId))) left.push(`folder: ${join(ROOT, runId)}`);
  return left;
}
