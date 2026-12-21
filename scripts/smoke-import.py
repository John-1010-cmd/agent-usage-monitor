"""Drive only the fixture-only terminal example, once per answer."""
from pathlib import Path
import subprocess


EXAMPLE = Path(__file__).resolve().parents[1] / 'src-tauri/target/debug/examples/import_demo'


def check(answer, expected, *args):
    run = subprocess.run([EXAMPLE, *args], input=answer, capture_output=True, text=True, timeout=15, check=True)
    output = run.stdout
    assert 'Kimi：新增 1' in output and 'Codex：新增 1' in output
    assert '120' in output and '90' in output and '计量不完整 1' in output
    assert '预览时原账 0' in output and expected in output
    assert all(word not in output for word in ('synthetic-', 'wire.jsonl', '.work/', '/Users/'))
    if args:
        assert '第 2 份已处理 256 行' in output and '第 2 份已处理 1026 行' in output
        assert '第 3 份已处理 1026 行' in output and '计量不完整 1' in output


if __name__ == '__main__':
    for answer in ('', 'yes\n', 'IMPORT extra\n'):
        check(answer, '已取消，原账 0')
    check('IMPORT\n', '重开后 2 条，再次预览净变化 0')
    print('PASS 隔离合成终端：EOF / 非明确确认取消，确认后重开、归档去重与再次预览')
    check('cancel\n', '已取消，原账 0', '--batch')
    check('IMPORT\n', '重开后 2 条，再次预览净变化 0', '--batch')
    print('PASS 隔离大文件导入分批报告进度，取消无写入，确认后重开无重复')
