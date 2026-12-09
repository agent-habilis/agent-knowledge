import { cpSync, mkdirSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

import { assert, tree } from "../lib/fs";
import type { Scenario } from "../lib/scenario";

const FIXTURES = join(import.meta.dir, "../fixtures/lint");

export default {
  name: "lint",
  checks: "`lint <folder>` prints the expected report and exit code for each bank in fixtures/lint/, and changes no file",
  baseline: true,
  async run(ctx) {
    const failures: string[] = [];
    for (const name of readdirSync(FIXTURES).sort()) {
      const fixture = join(FIXTURES, name);
      const bank = join(ctx.dir, name, "bank");
      const tmp = join(ctx.dir, name, "tmp");
      cpSync(join(fixture, "bank"), bank, { recursive: true });
      mkdirSync(tmp);
      const before = JSON.stringify([...tree(bank, { includeHidden: true })]);

      ctx.log(`lint ${name}`);
      const run = Bun.spawnSync([ctx.binary, "lint", bank], {
        env: { ...process.env, TMPDIR: tmp, NO_COLOR: "1" },
      });
      const stdout = run.stdout.toString();
      const want = readFileSync(join(fixture, "stdout.txt"), "utf8");
      const wantCode = Number(readFileSync(join(fixture, "exit-code.txt"), "utf8"));

      if (stdout !== want) failures.push(`${name}: stdout\n--- want\n${want}--- got\n${stdout}${run.stderr}`);
      if (run.exitCode !== wantCode) failures.push(`${name}: exit code ${run.exitCode}, want ${wantCode}`);
      if (stdout.includes(bank)) failures.push(`${name}: a line names the full path of the bank`);
      if (JSON.stringify([...tree(bank, { includeHidden: true })]) !== before) failures.push(`${name}: lint changed the bank`);
    }
    assert(failures.length === 0, failures.join("\n"));
  },
} satisfies Scenario;
