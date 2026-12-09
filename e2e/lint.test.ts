import { expect, test } from "bun:test";
import { cpSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, relative, resolve } from "node:path";

const bin = resolve(process.env.AGENT_KNOWLEDGE_BIN ?? join(import.meta.dir, "../target/release/agent-knowledge"));
const fixtures = join(import.meta.dir, "fixtures/lint");

/** Every file under `root`, relative to it, with its bytes. Hidden files too. */
function snapshot(root: string): Record<string, Buffer> {
  const files: Record<string, Buffer> = {};
  for (const entry of readdirSync(root, { recursive: true, withFileTypes: true })) {
    if (!entry.isFile()) continue;
    const path = join(entry.parentPath, entry.name);
    files[relative(root, path)] = readFileSync(path);
  }
  return files;
}

/** Run `lint <folder>` on a copy of the fixture bank. */
function lint(fixture: string) {
  const work = mkdtempSync(join(tmpdir(), "agent-knowledge-e2e-"));
  const bank = join(work, "bank");
  cpSync(join(fixture, "bank"), bank, { recursive: true });
  const before = snapshot(bank);
  try {
    const run = Bun.spawnSync([bin, "lint", bank]);
    return { run, bank, before, after: snapshot(bank) };
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

for (const name of readdirSync(fixtures).sort()) {
  const fixture = join(fixtures, name);
  test(name, () => {
    const { run, bank, before, after } = lint(fixture);
    const stdout = run.stdout.toString();

    expect(stdout).toBe(readFileSync(join(fixture, "stdout.txt"), "utf8"));
    expect(run.exitCode).toBe(Number(readFileSync(join(fixture, "exit-code.txt"), "utf8")));
    expect(stdout).not.toContain(bank);
    expect(after).toEqual(before);
  });
}
