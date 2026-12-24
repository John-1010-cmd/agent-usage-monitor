// Debug-only WKWebView probe. All requests go through the candidate command.
// The synthetic folder and its private lease were verified before app startup.
((phase) => {
    const find = selector => document.querySelector(selector);
    const root = find('#local-stats');
    const result = find('#stats-result');
    const read = find('#stats-read');
    const visible = node => {
        if (!node?.getClientRects().length) return false;
        const box = node.getBoundingClientRect();
        if (box.width < 1 || box.height < 1) return false;
        for (let n = node; n; n = n.parentElement) {
            const style = getComputedStyle(n);
            if (style.visibility !== 'visible' || style.display === 'none' || !Number(style.opacity)) return false;
        }
        return true;
    };
    const click = node => {
        if (!visible(node) || node.disabled) return false;
        node.click();
        return true;
    };
    if (!visible(root) || /SENTINEL|\/Users\/|wire\.jsonl\/|private-response/.test(document.body.textContent)) return false;
    const source = key => find('button[data-source="' + key + '"]');
    const clients = ['codex', 'antigravity_app', 'kimi'];
    const sameIcon = (node, key) => {
        const expected = source(key)?.querySelector('.source-icon');
        const actual = node?.querySelector('.source-icon');
        if (!actual || !expected) return false;
        if (expected.dataset.state === 'unavailable') return actual.dataset.state === 'unavailable';
        return actual.naturalWidth === 64 && actual.naturalHeight === 64
            && actual.currentSrc === expected.currentSrc && actual.currentSrc.startsWith('data:image/png;base64,');
    };
    const hasClients = (selector, first) => {
        const options = find(selector)?.options;
        return options?.length === clients.length + 1 && options[0].value === first
            && clients.every((key, i) => options[i + 1].value === key);
    };
    const sidebarSources = root.querySelectorAll('#mac-sidebar button[data-source]');
    if (!hasClients('#stats-client', 'overview') || sidebarSources.length !== clients.length
        || !clients.every((key, i) => sidebarSources[i] === source(key))
        || find('#open-sample, #open-preview, #settings-limit, #stats-limit, #stats-expand, #stats-antigravity_ide')
        || /Antigravity IDE|抽样|单一来源读取范围|查看合成样例|合成导入预览/.test(root.textContent)) return false;
    const chart = find('#stats-result .stats-chart');
    if (phase.startsWith('layout-')) {
        const narrow = phase === 'layout-narrow';
        const wide = phase.startsWith('layout-wide');
        const models = find('#overview-models .overview-scroll');
        if (narrow && visible(models)) {
            if (models.tabIndex !== 0 || getComputedStyle(models).overflowX !== 'auto') return false;
            models.scrollLeft = 16;
            const moved = models.scrollLeft > 0;
            models.scrollLeft = 0;
            if (!moved) return false;
        }
        return visible(read) && (!result || visible(chart))
            && find('#mac-sidebar').hidden === narrow && visible(find('#stats-client')) === narrow
            && matchMedia('(prefers-color-scheme: dark)').matches === phase.endsWith('-dark')
            && Math.abs(window.innerWidth - (narrow ? 440 : wide ? 1180 : 960)) <= 2
            && document.documentElement.scrollWidth <= window.innerWidth
            && root.scrollWidth <= root.clientWidth + 1
            && [...root.querySelectorAll('button')].filter(visible)
                .every(button => button.scrollWidth <= button.clientWidth + 1);
    }
    if (phase === 'stats-empty') {
        const icon = find('.overview-intro .mac-app-icon');
        return !result && visible(read) && !read.disabled && !find('#overview-results')
            && find('#settings-refresh')?.checked === false
            && (visible(find('#stats-greeting'))
                ? sameIcon(find('.stats-welcome'), find('#stats-client').value)
                : visible(icon) && icon.naturalWidth === 128 && icon.currentSrc === find('.mac-brand img')?.currentSrc
                    && clients.every(key => sameIcon(find('#overview-' + key), key)));
    }
    if (phase === 'stats-today') {
        return visible(read) && find('#settings-refresh')?.checked && find('#stats-period')?.value === 'today'
          && hasClients('#overview-client', '')
          && root.querySelectorAll('#overview-model option[value="gpt-5.4-mini"]').length === 1
          && !/Kimi Code|Codex$|Antigravity App/.test(find('#overview-model').textContent)
          && find('.mac-brand img')?.naturalWidth === 128
          && find('.mac-brand small')?.textContent === 'Agent Usage Monitor'
          && find('.mac-brand span')?.textContent === 'AUM'
          && visible(find('.mac-brand small'))
          && find('.mac-brand small').offsetHeight <= Math.ceil(parseFloat(getComputedStyle(find('.mac-brand small')).lineHeight))
          && clients.every(key => sameIcon(find('#overview-' + key), key))
          && [...root.querySelectorAll('#overview-models tr[data-client], .request-events tr[data-client]')]
              .every(row => sameIcon(row, row.dataset.client))
          && find('#overview-results')?.dataset.sources === '3'
          && find('#overview-output')?.textContent === '2.03万'
          && find('#overview-output .token-amount')?.dataset.exact === '20,320'
          && find('#overview-models')?.textContent.includes('Gemini Neon (XHigh)')
          && find('#overview-models')?.textContent.includes('0.73 s')
          && find('#overview-speed')?.textContent === '100.0 tok/s'
          && find('.speed-row[data-client="codex"]')?.textContent.includes('60.0 tok/s')
          && !find('#overview-content, .token-scope, .model-notes, #mac-sidebar footer')
          && !/总量覆盖|查看计时与费用说明|每个来源保留最近|只在本次窗口中保留统计|[⌃⌄]/.test(root.textContent)
          && find('#overview-cost')?.textContent === '$0.02'
          && visible(find('#usage-flow')) && !find('#chart-heat')
          && visible(find('#overview-errors'))
          && visible(find('#event-search'));
    }
    if (phase.startsWith('stats-chart-')) {
        const name = phase.slice('stats-chart-'.length);
        const control = find('#chart-' + name);
        if (control?.getAttribute('aria-pressed') !== 'true') {
            click(control);
            return false;
        }
        if (name === 'flow') {
            const graph = find('#usage-flow');
            if (!visible(graph) || !visible(find('#flow-model-0')) || graph.scrollWidth > graph.clientWidth + 1) return false;
            // Every visible path must end at the centre of a card, including
            // when the window has insufficient space for the device column.
            const node = find('.flow-device .flow-node');
            const model = find('#flow-model-0');
            if (visible(node) && !model.matches(':hover, :focus-visible, [aria-pressed=true]') &&
                getComputedStyle(node).backgroundColor !== getComputedStyle(model).backgroundColor) return false;
            const wires = [...graph.querySelectorAll('.flow-wires')].filter(visible);
            return wires.length > 0 && wires.every(group => {
                const ports = (lane, side) => [...lane.querySelectorAll('.flow-node')].map(node => {
                    const r = node.getBoundingClientRect();
                    return [r[side], r.top + r.height / 2];
                });
                const left = ports(group.previousElementSibling, 'right');
                const right = ports(group.nextElementSibling, 'left');
                const paths = [...group.querySelectorAll('path')];
                return paths.length >= right.length && paths.every(path => {
                    const matches = (point, cards) => {
                        const p = point.matrixTransform(path.getScreenCTM());
                        return cards.some(([x, y]) => Math.abs(p.x - x) < 2 && Math.abs(p.y - y) < 2);
                    };
                    return matches(path.getPointAtLength(0), left) && matches(path.getPointAtLength(path.getTotalLength()), right);
                });
            });
        }
        if (name === 'cost') return find('#usage-charts')?.textContent.includes('仅计已估价');
        return visible(find('#overview-hourly .overview-bars')) && !find('#overview-hourly details')
            && root.querySelectorAll('#overview-hourly li').length === 24;
    }
    if (phase === 'stats-graph-center') {
        find('#usage-charts').scrollIntoView({block:'center', behavior:'instant'});
        return visible(find('#flow-model-0'));
    }
    if (phase === 'stats-graph-top') {
        window.scrollTo({top:0, behavior:'instant'});
        return true;
    }
    if (phase === 'stats-models') {
        const ranking = find('#overview-models');
        if (!ranking?.textContent.includes('正文计时') || !ranking.textContent.includes('流式估算')) return false;
        const hiddenBar = el => getComputedStyle(el).scrollbarWidth === 'none'
            || getComputedStyle(el, '::-webkit-scrollbar').display === 'none';
        const table = ranking.querySelector('.overview-scroll');
        if (!hiddenBar(document.scrollingElement) || !hiddenBar(table) || table.scrollWidth > table.clientWidth + 1) return false;
        ranking.scrollIntoView({block:'center', behavior:'instant'});
        return window.scrollY > 0;
    }
    if (phase === 'stats-events') {
        const table = find('.request-events .overview-scroll');
        if (!find('#event-coverage')?.textContent.includes('可测速 2 条')
            || !find('#event-coverage')?.textContent.includes('有首字计时 1 条')
            || !table || table.scrollWidth > table.clientWidth + 1
            || !find('#event-codex-note')?.textContent.includes('其中 Codex 3 条 · 可测速 1 条 · 有首字计时 0 条')
            || !visible(find('#event-timing'))) return false;
        find('.request-events').scrollIntoView({block:'center', behavior:'instant'});
        return true;
    }
    if (phase === 'stats-events-speed' || phase === 'stats-events-all') {
        const timing = find('#event-timing');
        if (!visible(timing)) return false;
        const speed = phase === 'stats-events-speed';
        timing.value = speed ? 'speed' : 'all';
        timing.dispatchEvent(new Event('change', {bubbles:true}));
        if (!speed) window.scrollTo({top:0, behavior:'instant'});
        return true;
    }
    if (phase === 'stats-events-filtered') {
        const table = find('.request-events tbody');
        return table?.rows.length === 2 && table.textContent.includes('正文计时')
            && table.textContent.includes('首字 0.73 s') && !/暂无计时|缺单次计时|同轮多响应/.test(table.textContent)
            && find('#overview-output .token-amount')?.dataset.exact === '20,320';
    }
    if (phase.startsWith('stats-amount-')) {
        const total = find('#overview-output .token-amount');
        const hint = find('#stats-overview .token-hint');
        if (!total || !hint || total.tabIndex !== 0) return false;
        const box = total.getBoundingClientRect();
        const shown = () => {
            const bounds = hint.getBoundingClientRect();
            return visible(hint) && hint.textContent === total.dataset.exact + ' Token'
                && bounds.left >= 0 && bounds.right <= window.innerWidth
                && bounds.top >= 0 && bounds.bottom <= window.innerHeight
                && (bounds.bottom <= box.top || bounds.top >= box.bottom)
                && total.getBoundingClientRect().width === box.width;
        };
        if (phase === 'stats-amount-hover') {
            total.dispatchEvent(new MouseEvent('mouseover', {bubbles:true}));
            return shown();
        }
        if (phase === 'stats-amount-focus') {
            total.dispatchEvent(new MouseEvent('mouseout', {bubbles:true}));
            if (visible(hint)) return false;
            total.focus({preventScroll:true});
            if (document.activeElement !== total || !shown()) return false;
            total.dispatchEvent(new KeyboardEvent('keydown', {key:'Escape', bubbles:true}));
            total.blur();
            return !visible(hint);
        }
    }
    if (phase === 'stats-reloaded') return find('#settings-refresh')?.checked && find('#stats-period')?.value === 'today'
        && find('#overview-results')?.dataset.sources === '3'
        && find('#overview-cost')?.textContent === '$0.07';
    if (phase === 'stats-price-open') return click(find('#price-manager-open'));
    if (phase === 'stats-price-view') return visible(find('#price-manager[open]'))
        && hasClients('#price-scope', 'all')
        && !!find('#price-model option[value="gpt-6.3-astra"]')
        && find('#price-model')?.textContent.includes('Gemini Neon')
        && visible(find('#price-done'));
    if (phase === 'stats-price-pick') {
        const picker = find('#price-model');
        if (!picker) return false;
        picker.value = 'gpt-5.4-mini';
        picker.dispatchEvent(new Event('change', { bubbles: true }));
        return true;
    }
    if (phase === 'stats-price-edit') {
        const input = find('#price-output');
        if (input?.value !== '4.5') return false;
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(input, '100');
        input.dispatchEvent(new Event('input', { bubbles: true }));
        return true;
    }
    if (phase === 'stats-price-draft') return visible(find('#price-manager[open]'))
        && find('#price-output')?.value === '100' && !find('#price-save')?.disabled
        && find('#stats-client')?.value === 'kimi' && find('#stats-result')?.dataset.client === 'kimi';
    if (phase === 'stats-price-closed') return !find('#price-manager[open]') && visible(read);
    if (phase === 'stats-price-save') return click(find('#price-save'));
    if (phase === 'stats-price-persist') return click(find('#price-persist'));
    if (phase === 'stats-price-remove') return click(find('#price-remove'));
    if (phase === 'stats-price-confirm') return click(find('#price-confirm'));
    if (phase === 'stats-price-stored') return !!find('#price-storage[data-status="ready"][data-count="1"]')
        && find('#price-output')?.value === '100' && find('#overview-cost')?.textContent === '$0.07';
    if (phase === 'stats-price-cleared') return !!find('#price-storage[data-status="ready"][data-count="0"]');
    if (phase === 'stats-price-reset') return find('#overview-cost')?.textContent === '$0.07'
        && click(find('#price-reset'));
    if (phase === 'stats-price-close') return click(find('#price-done'));
    if (phase === 'stats-all') {
        const period = find('#stats-period');
        if (!visible(period)) return false;
        period.value = 'all';
        period.dispatchEvent(new Event('change', { bubbles: true }));
        return true;
    }
    if (phase === 'stats-overview') {
        const overview = find('#overview-results');
        return visible(overview) && overview.dataset.sources === '3'
            && hasClients('#overview-client', '')
            && find('#overview-output')?.textContent === '3.34万'
            && find('#overview-output .token-amount')?.dataset.exact === '33,380'
            && find('#overview-generated')?.textContent.replace(/,/g,'') === '2253'
            && visible(find('#overview-trend .stats-daily')) && visible(find('#overview-models'))
            && find('#overview-models').textContent.includes('Gemini Helium (XHigh)')
            && find('#overview-models').textContent.includes('gpt-5.4-mini');
    }
    if (phase === 'stats-read') return !result && click(read);
    if (phase === 'stats-home') return click(find('#stats-home'));
    if (phase === 'stats-settings') return click(find('#stats-settings'));
    if (phase === 'stats-settings-shortcut') {
        document.dispatchEvent(new KeyboardEvent('keydown', {key:',', metaKey:true, bubbles:true, cancelable:true}));
        return !!find('#stats-preferences[open]');
    }
    if (phase === 'stats-settings-dark' || phase === 'stats-settings-narrow') {
        const dialog = find('#stats-preferences[open]');
        const refresh = find('#settings-refresh');
        const counts = find('#settings-counts');
        return matchMedia('(prefers-color-scheme: dark)').matches === (phase === 'stats-settings-dark')
            && visible(dialog) && dialog.getBoundingClientRect().width <= window.innerWidth
            && dialog.querySelectorAll('[role="switch"]').length === 2
            && visible(refresh) && refresh.checked && visible(counts) && counts.checked
            && !dialog.textContent.includes('接入命令')
            && visible(find('#settings-done')) && dialog.scrollWidth <= dialog.clientWidth + 1
            && dialog.scrollHeight <= dialog.clientHeight + 1;
    }
    if (phase === 'stats-settings-closed') return !find('#stats-preferences[open]') && visible(read);
    if (phase === 'stats-toggle-counts') return visible(find('#stats-preferences[open]')) && click(find('#settings-counts'));
    if (phase === 'stats-settings-done') return click(find('#settings-done'));
    if (phase === 'stats-clear') return visible(result) && click(find('#stats-clear'));
    if (phase.startsWith('stats-select-')) {
        const key = phase.slice('stats-select-'.length).replaceAll('-', '_');
        return click(source(key));
    }
    if (phase.startsWith('stats-result-')) {
        const key = phase.slice('stats-result-'.length).replaceAll('-', '_');
        const details = find('#stats-history-details');
        if (result?.dataset.client === key && details && !details.open) {
            if (!visible(find('#overview-models')) || find('#stats-period')?.value !== 'all') return false;
            click(details.querySelector('summary'));
        }
        if (!visible(result) || result.dataset.client !== key || !visible(read) || read.disabled
            || result.dataset.scope !== 'all'
            || result.dataset.files !== ({kimi:'2',codex:'4',antigravity_app:'1'})[key]) return false;
        const text = result.textContent.normalize('NFKC').replace(/,/g, '');
        if (key === 'kimi') return visible(chart) && text.includes('794');
        if (key === 'codex') return visible(chart) && text.includes('509') && !text.includes('794');
        if (key === 'antigravity_app') return visible(chart) && text.includes('950') && !text.includes('1900');
        return false;
    }
    return false;
})
