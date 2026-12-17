import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { checkFixtureCopy } from './fixture-cli.mjs';

function editScenario(fixtures, source, edit) {
  const dir = join(fixtures, source);
  const path = join(dir, 'scenario.json');
  const manifest = JSON.parse(readFileSync(path, 'utf8'));
  edit(manifest, dir);
  writeFileSync(path, `${JSON.stringify(manifest, null, 2)}\n`);
}

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');

function assertRejected(result, failure) {
  assert.equal(result.status, 1, result.stdout + result.stderr);
  const errors = result.stderr.trim().split('\n');
  assert.equal(errors.length, 1, result.stderr);
  assert.match(errors[0], failure);
}

test('CLI 拒绝完全未声明 SHA-256 的场景', () => {
  const result = checkFixtureCopy((fixtures) => editScenario(fixtures, 'kimi', (manifest) => {
    delete manifest.sha256;
  }));
  assertRejected(result, /kimi\/scenario\.json.*sha256/iu);
});

test('CLI 校验原始换行字节而非解析后的 JSON', async (t) => {
  for (const refresh of [false, true]) {
    await t.test(refresh ? '登记 CRLF 的原字节后通过' : '原清单拒绝改成 CRLF 的文件', () => {
      const result = checkFixtureCopy((fixtures) => editScenario(fixtures, 'kimi', (manifest, dir) => {
        const file = manifest.files[0];
        const path = join(dir, file);
        const original = readFileSync(path, 'utf8');
        const changed = original.replaceAll('\n', '\r\n');
        assert.notEqual(changed, original);
        const bytes = Buffer.from(changed);
        writeFileSync(path, bytes);
        if (refresh) manifest.sha256[file] = sha256(bytes);
      }));
      if (refresh) assert.equal(result.status, 0, result.stdout + result.stderr);
      else assertRejected(result, /kimi\/scenario\.json\.files\[0\].*SHA-256/u);
    });
  }
});

test('CLI 即使哈希正确也拒绝非 UTF-8 的 JSONL', () => {
  const result = checkFixtureCopy((fixtures) => editScenario(fixtures, 'kimi', (manifest, dir) => {
    const file = manifest.files[0];
    const path = join(dir, file);
    const bytes = readFileSync(path);
    const field = Buffer.from('"type":"');
    const index = bytes.indexOf(field);
    assert.notEqual(index, -1);
    bytes[index + field.length] = 0xff;
    writeFileSync(path, bytes);
    manifest.sha256[file] = sha256(bytes);
  }));
  assertRejected(result, /kimi\/scenario\.json\.files\[0\].*UTF-8/u);
});

test('CLI 拒绝声明路径以点段越过来源目录', () => {
  const result = checkFixtureCopy((fixtures) => editScenario(fixtures, 'kimi', (manifest) => {
    const file = manifest.files[0];
    const outside = `../kimi/${file}`;
    manifest.files[0] = outside;
    manifest.sha256[outside] = manifest.sha256[file];
    delete manifest.sha256[file];
  }));
  assertRejected(result, /kimi\/scenario\.json\.files\[0\].*点段/u);
});

test('CLI 拒绝已重新登记哈希但与原件不同的 Codex 归档', () => {
  const result = checkFixtureCopy((fixtures) => editScenario(fixtures, 'codex', (manifest, dir) => {
    const file = manifest.evidence.archiveCopy.copy;
    const path = join(dir, file);
    const original = readFileSync(path, 'utf8');
    const tampered = original.replace(/("output_tokens"\s*:\s*)120\b/u, (_, field) => `${field}121`);
    assert.notEqual(tampered, original, '归档输入应含合成的 120 输出计数');
    const bytes = Buffer.from(tampered);
    writeFileSync(path, bytes);
    manifest.sha256[file] = sha256(bytes);
  }));
  assertRejected(result, /codex\/scenario\.json\.evidence\.archiveCopy.*逐字节一致/u);
});

test('CLI 拒绝各区段的非法行引用', async (t) => {
  const cases = [
    ['inputs 中行号越界', 'kimi', (manifest) => {
      manifest.inputs.responses[0].end.line = 99;
    }, /kimi\/scenario\.json\.inputs\.responses\[0\]\.end\.line.*行号/u],
    ['evidence 中行号从零开始', 'claude', (manifest) => {
      manifest.evidence.revisions[0].line = 0;
    }, /claude\/scenario\.json\.evidence\.revisions\[0\]\.line.*行号/u],
    ['expected 中行号数组含越界项', 'kimi', (manifest) => {
      manifest.expected.pendingRecords[0].lines = [2, 99];
    }, /kimi\/scenario\.json\.expected\.pendingRecords\[0\]\.lines\[1\].*行号/u],
    ['步骤检查点引用未声明文件', 'kimi', (manifest) => {
      manifest.runs[0].steps[1].expect.pendingRecords[0].file = 'undeclared.jsonl';
    }, /kimi\/scenario\.json\.runs\[0\]\.steps\[1\]\.expect\.pendingRecords\[0\]\.file.*已声明/u],
  ];
  for (const [name, source, edit, failure] of cases) {
    await t.test(name, () => {
      const result = checkFixtureCopy((fixtures) => editScenario(fixtures, source, edit));
      assertRejected(result, failure);
    });
  }
});

test('CLI 拒绝 Claude 补证指向 requestId 不匹配的真实行', () => {
  const result = checkFixtureCopy((fixtures) => editScenario(fixtures, 'claude', (manifest) => {
    manifest.evidence.associations[0].proof.line = 2;
  }));
  assertRejected(result, /claude\/scenario\.json\.evidence\.associations\[0\]\.proof.*requestId/u);
});

function editRecord(dir, manifest, ref, edit) {
  const path = join(dir, ref.file);
  const lines = readFileSync(path, 'utf8').split('\n');
  const record = JSON.parse(lines[ref.line - 1]);
  edit(record);
  lines[ref.line - 1] = JSON.stringify(record);
  const bytes = Buffer.from(lines.join('\n'));
  writeFileSync(path, bytes);
  manifest.sha256[ref.file] = sha256(bytes);
}

test('CLI 拒绝 requestId 匹配但无效的 Claude 补证消息键', async (t) => {
  for (const [name, key] of [['缺少消息键', null], ['不是预期事件键', 'msg_fixture_unexpected']]) {
    await t.test(name, () => {
      const result = checkFixtureCopy((fixtures) => editScenario(fixtures, 'claude', (manifest, dir) => {
        editRecord(dir, manifest, manifest.evidence.associations[0].proof, (record) => {
          if (key === null) delete record.message.id;
          else record.message.id = key;
        });
      }));
      assertRejected(result, /claude\/scenario\.json\.evidence\.associations\[0\]\.proof.*message\.id/u);
    });
  }
});

test('CLI 拒绝 Claude 补证换成另一已知键后留下无证据的预期消息', () => {
  const result = checkFixtureCopy((fixtures) => editScenario(fixtures, 'claude', (manifest, dir) => {
    editRecord(dir, manifest, manifest.evidence.associations[0].proof, (record) => {
      record.message.id = 'msg_fixture_merge';
    });
  }));
  assertRejected(result, /claude\/scenario\.json\.expected\.events\[2\]\.key.*message\.id/u);
});

function withSharedClaudeRequest(fixtures, edit) {
  editScenario(fixtures, 'claude', (manifest, dir) => {
    const association = manifest.evidence.associations[0];
    editRecord(dir, manifest, { file: association.proof.file, line: 2 }, (record) => {
      record.requestId = 'req_fixture_link';
    });
    edit(association);
  });
}

test('CLI 拒绝把共享 requestId 的不同 Claude 消息当作无歧义补证', () => {
  const result = checkFixtureCopy((fixtures) => withSharedClaudeRequest(fixtures, (association) => {
    association.proof.line = 2;
  }));
  assertRejected(result, /claude\/scenario\.json\.evidence\.associations\[0\].*多个.*message\.id.*targetKey/u);
});

test('CLI 按显式 targetKey 校验共享请求的 Claude 补证', async (t) => {
  await t.test('目标与补证消息键一致时通过', () => {
    const result = checkFixtureCopy((fixtures) => withSharedClaudeRequest(fixtures, (association) => {
      association.targetKey = 'msg_fixture_independent';
    }));
    assert.equal(result.status, 0, result.stdout + result.stderr);
  });
  await t.test('目标不能掩盖指错的补证行', () => {
    const result = checkFixtureCopy((fixtures) => withSharedClaudeRequest(fixtures, (association) => {
      association.targetKey = 'msg_fixture_independent';
      association.proof.line = 2;
    }));
    assertRejected(result, /claude\/scenario\.json\.evidence\.associations\[0\]\.targetKey.*一致/u);
  });
});

test('CLI 拒绝用同一行或片段已有的不同消息键冒充 Claude 补证', async (t) => {
  await t.test('同一行不能自证', () => {
    const result = checkFixtureCopy((fixtures) => editScenario(fixtures, 'claude', (manifest) => {
      const association = manifest.evidence.associations[0];
      association.fragment = association.proof;
    }));
    assertRejected(result, /claude\/scenario\.json\.evidence\.associations\[0\].*不同.*行/u);
  });
  await t.test('显式目标也不能覆盖片段自身的消息键', () => {
    const result = checkFixtureCopy((fixtures) => editScenario(fixtures, 'claude', (manifest, dir) => {
      const association = manifest.evidence.associations[0];
      association.targetKey = 'msg_fixture_independent';
      editRecord(dir, manifest, association.fragment, (record) => {
        record.message.id = 'msg_fixture_merge';
      });
    }));
    assertRejected(result, /claude\/scenario\.json\.evidence\.associations\[0\]\.fragment.*message\.id.*一致/u);
  });
});

test('CLI 拒绝无效的 Kimi 封闭响应键', async (t) => {
  for (const [name, key, reason] of [
    ['重复响应', 'step:fixture-a', /重复/u],
    ['未声明响应', 'step:fixture-absent', /已声明/u],
  ]) {
    await t.test(name, () => {
      const result = checkFixtureCopy((fixtures) => editScenario(fixtures, 'kimi', (manifest) => {
        manifest.inputs.coverage.completeResponseKeys[1] = key;
      }));
      assertRejected(result, new RegExp(`kimi/scenario\\.json\\.inputs\\.coverage\\.completeResponseKeys\\[1\\].*${reason.source}`, 'u'));
    });
  }
});
