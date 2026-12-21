import { cpSync, mkdirSync, mkdtempSync, rmSync } from 'node:fs';
import { join } from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const project = fileURLToPath(new URL('../../', import.meta.url));

export function checkFixtureCopy(change = () => {}, args = []) {
  const work = join(project, '.work');
  mkdirSync(work, { recursive: true });
  const dir = mkdtempSync(join(work, 'fixture-regression-'));
  try {
    const fixtures = join(dir, 'src-tauri', 'tests', 'fixtures');
    cpSync(join(project, 'src-tauri', 'tests', 'fixtures'), fixtures, { recursive: true });
    cpSync(join(project, 'scripts'), join(dir, 'scripts'), { recursive: true });
    change(fixtures);
    const result = spawnSync(process.execPath, ['scripts/check-fixtures.mjs', ...args], {
      cwd: dir, encoding: 'utf8', timeout: 10_000,
    });
    if (result.error) throw result.error;
    return result;
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}
