((scenario, phase) => {
    const renderedText = el => {
        const value = el?.textContent;
        if (!value?.trim()) return null;
        const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
        const range = document.createRange();
        for (let text = walker.nextNode(); text; text = walker.nextNode()) {
            if (!text.data.trim()) continue;
            if (getComputedStyle(text.parentElement).visibility !== 'visible') return null;
            for (let node = text.parentElement; node; node = node.parentElement) {
                const style = getComputedStyle(node);
                if (style.display === 'none' || Number(style.opacity) === 0) return null;
            }
            range.selectNodeContents(text);
            if (!Array.from(range.getClientRects()).some(rect => rect.width > 0 && rect.height > 0)) return null;
        }
        return value.normalize('NFKC').replace(/\s+/g, ' ').trim();
    };
    const text = id => renderedText(document.getElementById(id));
    const stateIs = (mode, source, status) => {
        const state = document.querySelector('main')?.dataset;
        return state?.mode === mode && state.source === source && state.status === status;
    };
    const click = id => {
        const control = document.getElementById(id);
        if (!renderedText(control) || control.disabled) return false;
        control.click();
        return true;
    };

    const emptyLocal = () => {
        if (!stateIs('local', 'all', 'notInitialized')) return false;
        if (renderedText(document.querySelector('main h1')) !== '未运行采集') return false;
        if (text('source-antigravity_app') !== 'Antigravity App'
            || text('source-antigravity_ide') !== 'Antigravity IDE') return false;
        const names = new Set(['Kimi Code', 'Codex', 'Claude Code', 'Antigravity App', 'Antigravity IDE']);
        const rows = document.querySelector('main .source-list')?.children;
        if (rows?.length !== names.size) return false;
        return Array.from(rows).every(row => {
            const label = row.querySelector('.source-label [lang="en"]');
            const badges = row.querySelectorAll('.source-status');
            return names.delete(renderedText(label))
                && badges.length === 1 && renderedText(badges[0]) === '未观测';
        });
    };

    const observedNumber = String.raw`((?:\d{1,3}(?:,\d{3})+|\d{1,3}(?: \d{3})+|\d+)(?:\.\d+)?)`;
    const unit = String.raw`[\p{L}\p{Sc} ]*`;
    const measure = new RegExp(`^${unit}${observedNumber}${unit}$`, 'u');
    const fraction = new RegExp(`^${unit}${observedNumber} */ *${observedNumber}${unit}$`, 'u');
    const decimal = raw => raw?.replace(/[, ]/g, '').replace(/(\.\d*?)0+$/, '$1').replace(/\.$/, '');
    const measured = el => decimal(renderedText(el)?.match(measure)?.[1]);
    const number = id => measured(document.getElementById(id));
    const hasModel = (row, model) => Array.from(row.cells).some(cell => renderedText(cell) === model);
    const ready = ({ tokens, cost, priced, incomplete, models, matchesRow = hasModel }) => {
        const count = String(models.length);
        const coverage = text('price-coverage')?.match(fraction);
        const matchesCost = cost === null
            ? /^(?:[-–—]|未知|未估价|未估算|暂无估价|无可估价记录)$/.test(text('known-cost') ?? '')
            : number('known-cost') === cost;
        if (number('record-count') !== count || number('known-tokens') !== tokens
            || !matchesCost || number('incomplete-count') !== incomplete
            || decimal(coverage?.[1]) !== priced || decimal(coverage?.[2]) !== count) return false;
        const rows = document.getElementById('usage-rows')?.rows;
        return rows?.length === models.length && Array.from(rows).every((row, index) => matchesRow(row, models[index]));
    };
    const synthetic = () => Array.from(document.querySelectorAll('main h1, main h2, main p')).some(el =>
        /合成|非个人数据/.test(renderedText(el) ?? ''));

    const codexScenario = scenario === 'rollout' || scenario === 'meters';
    const syncHistory = () => {
        if (text('refresh-status') !== '刷新状态') return false;
        const expected = new Set(['Kimi Code', 'Codex', 'Claude Code']);
        const rows = document.querySelector('main .source-list')?.children;
        if (rows?.length !== expected.size) return false;
        return Array.from(rows).every(row => {
            const name = renderedText(row.querySelector('.source-label [lang="en"]'));
            const values = row.querySelectorAll('.sync-time');
            if (!expected.delete(name) || values.length !== 1) return false;
            const shown = renderedText(values[0]);
            const synced = (codexScenario && name === 'Codex')
                || (scenario === 'nested' && name === 'Kimi Code');
            if (!synced) return shown === '尚无成功记录';
            const date = new Date('2025-01-02T00:12:03.456Z');
            const parts = [date.getFullYear(), date.getMonth() + 1, date.getDate(),
                date.getHours(), date.getMinutes(), date.getSeconds()];
            const numbers = shown?.match(/\d+/g);
            return values[0].querySelector('time')?.dateTime === date.toISOString()
                && numbers?.length === parts.length && parts.every((part, i) => Number(numbers[i]) === part);
        });
    };
    const localHistory = source => stateIs('local', source, 'ready') && syncHistory()
        && (renderedText(document.querySelector('main h1')) ?? '').includes('已记账历史');
    const rolloutRow = (row, model) => {
        if (renderedText(row.querySelector('.row-model')) !== model
            || renderedText(row.querySelector('td [lang="en"]')) !== 'Codex'
            || measured(row.querySelector('td > .numeric')) !== '46'
            || renderedText(row.querySelector('td.numeric')) !== '未估价') return false;
        const outputs = Array.from(row.querySelectorAll('.token-buckets div')).filter(bucket =>
            renderedText(bucket.querySelector('dt')) === '输出');
        return outputs.length === 1 && measured(outputs[0].querySelector('dd')) === '12';
    };
    const rolloutLocal = source => localHistory(source) && text('known-cost') === '未估价'
        && ready(scenario === 'meters'
            ? { tokens: '100', cost: null, priced: '0', incomplete: '0',
                models: ['synthetic-meters', 'synthetic-meters'], matchesRow: bucketRow('Codex', '50', '未知', '16', '10') }
            : { tokens: '92', cost: null, priced: '0', incomplete: '0',
                models: ['synthetic-codex', 'synthetic-codex'], matchesRow: rolloutRow });

    const bucketRow = (source, total, input, cache, output) => (row, model) => {
        if (renderedText(row.querySelector('.row-model')) !== model
            || renderedText(row.querySelector('td [lang="en"]')) !== source
            || measured(row.querySelector('td > .numeric')) !== total
            || renderedText(row.querySelector('td.numeric')) !== '未估价') return false;
        const buckets = new Map([['新增输入', input], ['缓存读取', cache], ['缓存写入', '未知'], ['输出', output]]);
        for (const item of row.querySelectorAll('.token-buckets div')) {
            const label = renderedText(item.querySelector('dt'));
            if (buckets.get(label) !== renderedText(item.querySelector('dd')) || !buckets.delete(label)) return false;
        }
        return buckets.size === 0;
    };
    const nestedLocal = source => localHistory(source) && text('known-cost') === '未估价'
        && ready({ tokens: '66', cost: null, priced: '0', incomplete: '1',
            models: ['synthetic-loop'], matchesRow: bucketRow('Kimi Code', '66', '36', '12', '18') });

    if (phase === 'preview-open') {
        if (!stateIs('local', 'all', scenario === 'empty' ? 'notInitialized' : 'ready')) return false;
        return click('open-preview');
    }
    if (phase === 'review-open') {
        const details = document.getElementById('format-review');
        const toggle = details?.querySelector('summary');
        if (!renderedText(toggle)?.includes('仅合成演练') || details.open) return false;
        toggle.click();
        return true;
    }
    if (phase === 'review-check') {
        const kimi = text('review-kimi')?.replace(/\s/g, '');
        const codex = text('review-codex')?.replace(/\s/g, '');
        return Boolean(document.querySelector('main')?.dataset.mode === 'preview' && synthetic()
            && document.documentElement.scrollWidth <= window.innerWidth
            && [kimi, codex].every(card => card?.includes('macOS参照版本·待验证可核对用量1笔')
                && card.includes('1份输入·2条有效计量·1个独立响应键')
                && card.includes('文件内同键合并1条·跨文件复现0次·账本未变0笔模型覆盖1/1计时覆盖0/1')
                && card.includes('撤销0笔待核对1项') && card.endsWith('未覆盖缺口0项'))
            && kimi.includes('KimiCodeDesktop1.7.1macOS') && kimi.includes('已知160Token1笔有缺项')
            && kimi.includes('流式时长仅为候选,未采信') && kimi.includes('新增1笔·已知160Token')
            && kimi.includes('估价覆盖新增0/1') && codex.includes('估价覆盖补正前0/1·补正后0/1')
            && kimi.includes('模型提示未配对1') && codex.includes('CodexDesktop26.1215.22330macOS')
            && codex.includes('1笔已知200Token') && codex.includes('任务耗时和首字等待均不作为生成时长')
            && codex.includes('新增0笔补正前1笔·已知90Token·模型0/1·1笔有缺项补正后1笔·已知200Token·模型1/1')
            && codex.includes('本次计数未与响应配对1'));
    }
    if (phase === 'preview-check') {
        if (document.querySelector('main')?.dataset.mode !== 'preview' || !synthetic()) return false;
        const kimi = text('preview-kimi')?.replace(/\s/g, '');
        const codex = text('preview-codex')?.replace(/\s/g, '');
        const app = text('preview-antigravity_app')?.replace(/\s/g, '');
        const ide = text('preview-antigravity_ide')?.replace(/\s/g, '');
        return Boolean(kimi?.includes('KimiCode可计入1笔已知27Token1笔有缺项')
            && kimi.includes('已合并1条重复计量待核对1项模型提示未配对1')
            && codex?.includes('Codex可计入1笔已知73Token已合并1条重复计量待核对3项')
            && codex.includes('本次计数未与响应配对1') && codex.includes('缺少独立归属或覆盖依据1')
            && codex.includes('累计计数回退1')
            && [kimi, codex].every(card => card.endsWith('未覆盖1项格式或计量异常1'))
            && text('antigravity-preview')?.includes('真实版本待验证')
            && app === 'AntigravityApp可计入1笔已知22Token已合并1条重复计量待核对0项未覆盖0项'
            && ide === 'AntigravityIDE可计入1笔已知9Token1笔有缺项·已合并0条重复计量待核对1项缺少独立归属或覆盖依据1未覆盖0项'
            && click('close-preview'));
    }
    if (phase === 'start' || phase === 'return') {
        if (scenario === 'nested') return nestedLocal('all') && (phase === 'return' || click('source-kimi'));
        if (codexScenario) return rolloutLocal('all') && (phase === 'return' || click('source-codex'));
        const local = scenario === 'empty' ? emptyLocal() : scenario === 'stored'
            && localHistory('all')
            && ready({ tokens: '43', cost: null, priced: '0', incomplete: '0', models: ['stored-codex'] });
        return local && (phase !== 'start' || click('open-sample'));
    }
    if (phase === 'local-codex') {
        return codexScenario && rolloutLocal('codex') && click('open-sample');
    }
    if (phase === 'local-kimi') {
        return scenario === 'nested' && nestedLocal('kimi') && click('open-sample');
    }
    const expected = {
        all: {
            tokens: '1149', cost: '0.0006066', priced: '2', incomplete: '1',
            models: ['sample-codex-output', 'sample-codex', 'sample-kimi-cache', 'sample-kimi'],
        },
        kimi: {
            tokens: '578', cost: '0.0006066', priced: '2', incomplete: '0',
            models: ['sample-kimi-cache', 'sample-kimi'],
        },
        codex: {
            tokens: '571', cost: null, priced: '0', incomplete: '1',
            models: ['sample-codex-output', 'sample-codex'],
        },
    };
    const transition = {
        'sample-kimi-entry': scenario === 'nested' && ['kimi', 'source-all'],
        'sample-codex-entry': codexScenario && ['codex', 'source-all'],
        'sample-all': ['all', 'source-kimi'],
        'sample-kimi': ['kimi', 'source-codex'],
        'sample-codex': ['codex', 'source-all'],
        'sample-all-again': ['all', 'back-local'],
    }[phase];
    if (!transition) return false;
    const [source, next] = transition;
    return stateIs('sample', source, 'ready') && !document.getElementById('refresh-status')
        && !document.querySelector('main .source-list') && synthetic() && ready(expected[source]) && click(next);
})
