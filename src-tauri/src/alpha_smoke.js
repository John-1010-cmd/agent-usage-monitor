((phase) => {
    const el = id => document.getElementById(`alpha-${id}`);
    const visible = node => {
        if (!node?.getClientRects().length) return false;
        const rect = node.getBoundingClientRect();
        if (!rect.height || !rect.width) return false;
        for (let n = node; n; n = n.parentElement) {
            const style = getComputedStyle(n);
            if (style.visibility !== 'visible' || style.display === 'none' || Number(style.opacity) === 0) return false;
        }
        return true;
    };
    const text = node => visible(node) ? node.textContent.normalize('NFKC').trim().replace(/,/g, '') : '';
    const value = id => text(el(id));
    const phaseIs = (source, expected) => document.querySelector(`[data-tool="${source}"]`)?.dataset.phase === expected;
    const live = () => [...document.querySelectorAll('#alpha-live [data-rate]')].filter(visible);
    const totals = (records, output) => value('records') === String(records) && value('output') === String(output);
    const rowCount = () => [...(el('rows')?.rows ?? [])].filter(visible).length;
    const click = id => {
        const node = el(id);
        if (!visible(node) || node.disabled) return false;
        node.click();
        return true;
    };
    const choose = (id, selection) => {
        const node = el(id);
        if (!visible(node) || node.disabled || ![...node.options].some(o => o.value === selection)) return false;
        node.value = selection;
        node.dispatchEvent(new Event('change', {bubbles: true}));
        return true;
    };
    const localTime = (id, date) => {
        const node = el(id);
        if (!visible(node) || node.disabled) return false;
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(node, date);
        node.dispatchEvent(new Event('input', { bubbles: true }));
        node.dispatchEvent(new Event('change', { bubbles: true }));
        return true;
    };
    if (document.body.textContent.includes('SENTINEL')) return false;
    if (phase === 'timing-diagnostic') {
        const rows = live();
        const count = label => rows.filter(row =>
            text(row.querySelector('strong')) === '—' && text(row).includes(label)).length;
        return {
            hidden: document.hidden, panel: visible(el('live')), rows: rows.length,
            rates: rows.flatMap(row => [60, 40, 45].filter(n =>
                row.dataset.rate === String(n) && text(row.querySelector('strong')) === `${n} tok/s`)),
            waiting: count('等待有效样本'), unsupported: count('来源未提供实时计数'),
        };
    }
    if (phase === 'open-preview' || phase === 'review-close') {
        const button = document.getElementById(phase === 'open-preview' ? 'open-preview' : 'close-preview');
        if (!visible(button) || button.disabled) return false;
        if (phase === 'review-close' && (text(button) !== '返回采集看板' || visible(el('live')))) return false;
        button.click();
        return true;
    }
    if (!visible(el('dashboard'))) return false;
    if (phase.startsWith('sidebar-')) {
        const rail = document.getElementById('mac-sidebar');
        const toggle = document.getElementById('mac-toggle');
        const maintenance = document.getElementById('beta-open-maintenance');
        if (!rail || !visible(toggle) || !maintenance) return false;
        const key = (key, modifiers = {}) => document.dispatchEvent(new KeyboardEvent('keydown',
            {key, bubbles: true, cancelable: true, ...modifiers}));
        switch (phase) {
            case 'sidebar-collapse':
                if (!visible(rail)) return false;
                key('s', {metaKey: true, ctrlKey: true});
                return true;
            case 'sidebar-show':
                if (visible(rail) || toggle.getAttribute('aria-expanded') !== 'false') return false;
                toggle.click();
                return true;
            case 'sidebar-maintenance':
                if (!visible(maintenance) || maintenance.disabled) return false;
                maintenance.click();
                return true;
            case 'sidebar-escape':
                if (!visible(document.getElementById('beta-maintenance')) || document.activeElement?.id !== 'beta-close') return false;
                key('Escape');
                return true;
            case 'sidebar-returned':
                return !document.getElementById('beta-maintenance') && document.activeElement === maintenance && totals(4, 226);
            case 'sidebar-offset':
                window.scrollTo(0, 32);
                return true;
            case 'sidebar-read':
                if (window.scrollY !== 32 || el('freeze').getAttribute('aria-pressed') !== 'false') return false;
                window.scrollTo(0, 160);
                return true;
            case 'sidebar-frozen':
                if (el('freeze').getAttribute('aria-pressed') !== 'true') return false;
                window.scrollTo(0, 0);
                return click('refresh');
            case 'sidebar-refreshed':
                return !window.scrollY && el('freeze').getAttribute('aria-pressed') === 'false' && totals(4, 226);
        }
    }
    if (phase.startsWith('layout-')) {
        const rail = document.getElementById('mac-sidebar');
        const toggle = document.getElementById('mac-toggle');
        const narrow = phase === 'layout-narrow';
        if (!rail || visible(rail) === narrow || !visible(toggle) || !totals(4, 226)) return false;
        const first = el('records').getBoundingClientRect();
        const nav = rail.getBoundingClientRect();
        return matchMedia('(prefers-color-scheme: dark)').matches === (phase === 'layout-dark')
            && Math.abs(window.innerWidth - (narrow ? 440 : 960)) <= 2
            && document.documentElement.scrollWidth <= window.innerWidth
            && first.bottom < window.innerHeight
            && (narrow ? rail.hidden && toggle.getAttribute('aria-expanded') === 'false'
                : nav.right < first.left && el('refresh').getBoundingClientRect().bottom < 70)
            && ![...rail.querySelectorAll('button')].some(button => button.scrollWidth > button.clientWidth + 1);
    }
    if (phase === 'beta-closed') {
        // Exercise the actual native guard even when no controls are mounted.
        if (window.__betaGuard === undefined) {
            window.__betaGuard = false;
            const invoke = window.__TAURI__.core.invoke;
            const rejected = (command, args, reason) =>
                invoke(command, args).then(() => false, error => error === reason);
            Promise.all([
                rejected('beta_status', { request: {} }, 'ledger_unavailable'),
                rejected('beta_prepare_maintenance', { request: { kind: 'backup' } }, 'ledger_unavailable'),
                rejected('beta_status', { request: {}, path: 'forbidden' }, 'invalid_request'),
                rejected('beta_status', { request: [] }, 'invalid_request'),
                rejected('beta_status', { request: { source: {} } }, 'invalid_request'),
            ]).then(results => { window.__betaGuard = results.every(Boolean); });
        }
        return window.__betaGuard && !document.getElementById('beta-connected');
    }
    if (phase === 'beta-store-ready') {
        return totals(4, 226) && rowCount() === 4 && ['kimi', 'codex', 'antigravity_app', 'antigravity_ide']
            .every(source => phaseIs(source, 'following'));
    }
    if (phase.startsWith('beta-')) {
        const get = id => document.getElementById('beta-' + id);
        const press = id => {
            const node = get(id);
            if (!visible(node) || node.disabled) return false;
            node.click();
            return true;
        };
        const panel = get('import');
        const stage = key => visible(panel) && panel.dataset.phase === key;
        const fits = document.documentElement.scrollWidth <= window.innerWidth;
        const pair = () => ['antigravity_app', 'antigravity_ide'].every(client => get('pick-' + client)?.checked)
            && !['kimi', 'codex', 'claude'].some(client => get('pick-' + client)?.checked);
        const progress = panel?.querySelector('progress');
        const at = n => stage('running') && visible(progress) && progress.max === 2 && progress.value === n;
        const card = client => text(document.getElementById('preview-' + client));
        switch (phase) {
            case 'beta-open': return !panel && press('open-import');
            case 'beta-pick-app': return fits && stage('select') && get('preview')?.disabled
                && get('pick-claude')?.disabled && text(panel).includes('个人来源未授权')
                && text(panel).includes('真实版本待验证') && press('pick-antigravity_app');
            case 'beta-pick-ide': return stage('select') && get('pick-antigravity_app')?.checked
                && !get('pick-antigravity_ide')?.checked && press('pick-antigravity_ide');
            case 'beta-preview': return stage('select') && pair() && press('preview');
            case 'beta-review': return fits && stage('preview') && !get('confirm')
                && card('antigravity_app').includes('已知 22 Token')
                && card('antigravity_ide').includes('已知 9 Token')
                && card('antigravity_ide').includes('缺少独立归属或覆盖依据')
                && !card('kimi') && !card('codex') && press('review');
            case 'beta-confirm': return stage('confirm') && text(panel).includes('内存')
                && text(panel).includes('不写入账本') && press('confirm');
            case 'beta-first': return at(0) && !!card('antigravity_app') && press('next');
            case 'beta-cancel': return at(1) && !!card('antigravity_ide') && press('cancel');
            case 'beta-restart': return stage('cancelled') && !progress && !get('result')
                && text(panel).includes('中间结果已清空') && press('restart');
            case 'beta-last': return at(1) && !!card('antigravity_ide') && press('next');
            case 'beta-result': return fits && stage('done') && !get('next') && !get('confirm')
                && ['演练完成', 'Antigravity App', 'Antigravity IDE', '2 笔', '已知 31 Token', '1 笔有缺项', '未写入账本']
                    .every(label => text(get('result')).includes(label));
            case 'beta-care': return stage('done') && press('open-maintenance');
            case 'beta-disabled': return fits && !panel && !get('result') && visible(get('maintenance'))
                && ['savePrices', 'backfill', 'backup', 'restore', 'rebuild', 'rollback', 'login'].every(key => {
                    const button = get('action-' + key);
                    return visible(button) && button.disabled && !!text(get('reason-' + key));
                });
            case 'beta-close': return visible(get('maintenance')) && press('close');
            case 'beta-return': return !panel && !get('maintenance') && !get('close')
                && visible(get('open-import')) && visible(get('open-maintenance')) && totals(1, 20);
            default: return false;
        }
    }
    if (phase.startsWith('ag-')) {
        const follows = source => phaseIs(source, 'following')
            && text(document.querySelector(`[data-tool="${source}"] summary`)).includes('增量跟进');
        const matches = (records, output, known, incomplete) => totals(records, output)
            && value('known') === String(known) && value('incomplete') === `${incomplete} 条缺项`
            && rowCount() === records && value('cost') === '未估价';
        const hasRow = (label, known) => [...(el('rows')?.rows ?? [])].some(row =>
            visible(row) && text(row.cells[1]).startsWith(label)
            && text(row.querySelector('.row-model')) === 'gemini-example'
            && text(row.querySelector('b')) === String(known)
            && text(row.cells[4]) === '未估价');
        const isolated = source => el('source')?.value === source && follows(source)
            && text(document.getElementById('beta-scope')).includes('暂不提供实时测速')
            && !el('live') && !el('recent');
        switch (phase) {
            case 'ag-ready': return el('source')?.value === '' && follows('antigravity_app') && follows('antigravity_ide')
                && matches(2, 16, 31, 1) && hasRow('Antigravity App', 22) && hasRow('Antigravity IDE', 9)
                && document.documentElement.scrollWidth <= window.innerWidth;
            case 'ag-app': return choose('source', 'antigravity_app');
            case 'ag-app-check': return isolated('antigravity_app') && matches(1, 7, 22, 0) && hasRow('Antigravity App', 22);
            case 'ag-ide': return choose('source', 'antigravity_ide');
            case 'ag-ide-check': return isolated('antigravity_ide') && matches(1, 9, 9, 1) && hasRow('Antigravity IDE', 9);
            case 'ag-append': return isolated('antigravity_ide') && matches(2, 14, 14, 2)
                && hasRow('Antigravity IDE', 9) && hasRow('Antigravity IDE', 5);
            default: return false;
        }
    }
    if (phase.startsWith('draft-') || phase.startsWith('guide-')) {
        const get = id => document.getElementById(id);
        const press = node => {
            if (!visible(node) || node.disabled) return false;
            node.click();
            return true;
        };
        const prices = get('beta-prices');
        const output = get('price-draft-json');
        const guide = get('source-guide');
        const fits = document.documentElement.scrollWidth <= window.innerWidth;
        switch (phase) {
            case 'draft-open': return !prices?.open && press(prices?.querySelector('summary'));
            case 'draft-check':
            case 'draft-free-check': {
                if (!fits || !visible(output) || !output.readOnly) return false;
                const doc = JSON.parse(output.value);
                return doc.entries.length === 1 && doc.entries[0].source === 'kimi'
                    && visible(get('price-draft-multiplier-antigravity_app'))
                    && visible(get('price-draft-multiplier-antigravity_ide'))
                    && doc.entries[0].rates.join('/') === '2/0.2/2.5/10'
                    && (phase === 'draft-check' ? !doc.multipliers : doc.multipliers?.kimi === '0');
            }
            case 'draft-free': {
                const input = get('price-draft-multiplier-kimi');
                if (!visible(input)) return false;
                Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, '0');
                input.dispatchEvent(new Event('input', { bubbles: true }));
                return true;
            }
            case 'draft-add': return press(get('price-draft-add'));
            case 'draft-remove': return !output && visible(get('price-draft-error')) && press(get('price-draft-1-remove'));
            case 'draft-close': return visible(output) && prices.open && press(prices.querySelector('summary'));
            case 'draft-folded': return !prices.open && !output;
            case 'guide-open': return !guide?.open && press(guide?.querySelector('summary'));
            case 'guide-codex': return press(get('source-guide-codex'));
            case 'guide-check': return fits && guide?.open && get('source-guide-codex')?.getAttribute('aria-pressed') === 'true'
                && text(get('source-guide-antigravity_app')) === 'Antigravity App'
                && text(get('source-guide-antigravity_ide')) === 'Antigravity IDE'
                && text(get('source-guide-preview')) === '查看合成导入预览'
                && ['Codex', '完成文件', '文件缺口', '最近成功'].every(label => text(get('source-guide-report')).includes(label));
            case 'guide-preview': return press(get('source-guide-preview'));
        }
    }
    switch (phase) {
        case 'ready': return phaseIs('kimi', 'following') && phaseIs('codex', 'following')
            && document.documentElement.scrollWidth <= window.innerWidth;
        case 'paused': return value('paused').includes('采集已暂停')
            && phaseIs('kimi', 'paused') && phaseIs('codex', 'paused')
            && text(document.querySelector('#beta-prices summary')).includes('暂停前价目')
            && !el('live') && !el('recent');
        case 'resumed': return !el('paused') && phaseIs('kimi', 'following') && phaseIs('codex', 'following')
            && value('live').includes('—') && !live().length && value('recent').includes('—');
        case 'price-unavailable':
        case 'price-local':
        case 'price-retained':
        case 'price-builtin': {
            const summary = document.querySelector('#beta-prices summary');
            const status = phase.slice(6);
            const label = {unavailable:'无有效价',local:'本地配置已生效',retained:'沿用最后有效版',builtin:'合成内置价'}[status];
            return text(summary).includes(label) && summary.parentElement.dataset.prices === status
                && document.documentElement.scrollWidth <= window.innerWidth
                && (status !== 'unavailable' || (totals(1, 20) && value('cost') === '未估价'));
        }
        case 'price-applied': return totals(2, 40) && value('cost') === '$0.00121';
        case 'price-reopened': return totals(3, 60) && value('cost') === '$0.00242';
        case 'price-final': return totals(4, 80) && value('cost') === '$0.003025';
        case 'empty': return !live().length && value('live').includes('—');
        case 'drained': return totals(257, 5140) && !live().length
            && value('recent').includes('—') && value('average').includes('—');
        case 'poll-off': return choose('poll', '0');
        case 'waiting-pair':
        case 'waiting': return live().length === (phase === 'waiting' ? 3 : 2)
            && live().every(n => text(n.querySelector('strong')) === '—');
        case 'pair':
        case 'no-counter':
        case 'trio': {
            const rates = phase === 'trio' ? [60, 40, 45] : [60, 45];
            const waiting = phase === 'no-counter' ? 1 : 0;
            return live().length === rates.length + waiting && rates.every(n => live().some(row =>
                row.dataset.rate === String(n) && text(row.querySelector('strong')) === `${n} tok/s`))
                && live().filter(row => text(row.querySelector('strong')) === '—' && text(row).includes('来源未提供实时计数')).length === waiting;
        }
        case 'ended': return totals(3, 290) && !live().length && rowCount() === 3 && value('average').includes('—');
        case 'speed': return totals(6, 450) && value('average') === '32 tok/s'
            && text(el('recent')?.querySelector('strong')) === '30 tok/s' && !live().length;
        case 'reopened': return totals(6, 450) && rowCount() === 6 && /\b32(?:\.0+)?\b/.test(value('average')) && value('recent').includes('—') && !live().length;
        case 'first': return totals(1, 20) && rowCount() === 1 && value('rows').includes('alpha');
        case 'half': return totals(1, 20) && phaseIs('kimi', 'partial');
        case 'appended': return totals(2, 40) && rowCount() === 2 && phaseIs('kimi', 'following');
        case 'archive': return totals(3, 130) && rowCount() === 3 && phaseIs('codex', 'following');
        case 'missing': return totals(1, 20) && phaseIs('codex', 'failed') && phaseIs('kimi', 'following')
            && text(document.querySelector('[data-tool="codex"] summary')).includes('目录不存在');
        case 'denied': return totals(1, 20) && phaseIs('codex', 'partial') && phaseIs('kimi', 'following')
            && text(document.querySelector('[data-tool="codex"] summary')).includes('无读取权限');
        case 'new-york': return choose('zone', 'America/New_York');
        case 'fold-today': return totals(3, 60) && rowCount() === 3 && value('trend').includes('每日趋势');
        case 'fold-hours': return totals(2, 40) && rowCount() === 2 && value('trend').includes('小时趋势')
            && ['01:30:00 GMT-4', '01:30:00 GMT-5'].every(t => value('rows').includes(t))
            && ['01:00:00 GMT-4', '01:00:00 GMT-5'].every(t => [...el('trend').querySelectorAll('title')].some(n => n.textContent.includes(t)));
        case 'many': return totals(22, 510) && rowCount() === 20 && visible(el('trend')?.querySelector('svg'))
            && [...el('trend').querySelectorAll('title')].some(title => title.textContent.includes('510'));
        case 'utc': return choose('zone', 'UTC');
        case 'custom': return choose('range', 'custom');
        case 'fixed-end': return el('now')?.checked && click('now');
        case 'start-date': return localTime('start', '2025-01-01T00:00');
        case 'end-date': return localTime('end', '2025-01-01T00:01');
        case 'apply': return click('apply');
        case 'fixed': return totals(6, 450) && value('average').includes('32') && !el('recent') && !el('live');
        case 'use-codex': return choose('source', 'codex');
        case 'codex': return totals(1, 90) && rowCount() === 1 && value('rows').includes('alpha');
        case 'use-kimi': return choose('source', 'kimi');
        case 'kimi': return totals(21, 420) && rowCount() === 20;
        case 'choose-model': {
            const alt = [...el('model').options].find(option => option.text.includes('demo-alt'));
            return !!alt && choose('model', alt.value);
        }
        case 'model': return totals(1, 20) && rowCount() === 1 && value('rows').includes('demo-alt');
        case 'all': return choose('source', '');
        case 'range': return choose('range', 'last24h');
        case 'sources': return click('tab-sources');
        case 'sources-check': return totals(22, 510) && rowCount() === 2 && ['Codex', 'Kimi', '420', '90'].every(x => value('rows').includes(x));
        case 'models': return click('tab-models');
        case 'models-check': return totals(22, 510) && rowCount() === 3 && ['alpha', 'demo-alt', '400', '90'].every(x => value('rows').includes(x));
        case 'usage': return click('tab-usage');
        case 'next': return rowCount() === 20 && click('next');
        case 'frozen': return totals(22, 510) && rowCount() === 2;
        case 'added': return totals(22, 510) && rowCount() === 2 && !!value('new');
        case 'expired': return totals(22, 510) && rowCount() === 2 && !!value('expired');
        case 'refresh': return click('refresh');
        case 'latest': return totals(23, 530) && rowCount() === 20;
        default: return false;
    }
})
