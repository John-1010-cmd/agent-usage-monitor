((command) => {
    const el = id => document.getElementById(id);
    const get = id => el('beta-' + id);
    const visible = node => {
        if (!node?.getClientRects().length) return false;
        for (let n = node; n; n = n.parentElement) {
            const style = getComputedStyle(n);
            if (style.visibility !== 'visible' || style.display === 'none' || Number(style.opacity) === 0) return false;
        }
        return true;
    };
    const text = node => visible(node) ? node.textContent.trim() : '';
    const click = node => {
        if (!visible(node) || node.matches(':disabled')) return false;
        node.click();
        return true;
    };
    const press = id => click(get(id));
    const phase = expected => visible(get('history')) && get('history').dataset.phase === expected;
    const totals = (records, output) => text(el('alpha-records')) === String(records)
        && text(el('alpha-output')) === String(output);
    const following = () => visible(get('stop-antigravity_ide'));
    const clients = ['kimi', 'codex', 'antigravity_app', 'antigravity_ide'];
    const status = () => text(get('control-status'));
    const known = () => text(el('alpha-cost')) === '$0.0012';
    if (!visible(get('connected')) || document.body.textContent.includes('SENTINEL')) return false;
    const step = command.slice('connected-'.length);
    switch (step) {
        case 'empty': return text(el('alpha-records')) === '0' && status().includes('跟读 0 个来源')
            && text(get('connected')).includes('个人来源未授权') && document.documentElement.scrollWidth <= window.innerWidth;
        case 'history': return press('open-history');
        case 'denial': return phase('select') && get('history-preview')?.disabled
            && clients.every(source => visible(get('read-' + source))) && !get('read-claude') && press('follow-antigravity_ide');
        case 'denied': return phase('select') && text(get('history-denied')).includes('未取得本次授权') && !following();
        case 'read-kimi': return phase('select') && press('read-kimi');
        case 'read-codex': return phase('select') && visible(get('remove-kimi')) && press('read-codex');
        case 'read-app': return phase('select') && visible(get('remove-codex')) && press('read-antigravity_app');
        case 'read-ide': return phase('select') && visible(get('remove-antigravity_app')) && press('read-antigravity_ide');
        case 'preview': return phase('select') && clients.every(source => visible(get('remove-' + source)))
            && text(get('history')).includes('有效至') && press('history-preview');
        case 'cancel': return phase('preview') && press('history-cancel');
        case 'cancelled': return phase('cancelled') && text(el('alpha-records')) === '0' && !get('history-receipts');
        case 'again': return (phase('cancelled') || phase('next')) && press('history-again');
        case 'review': return phase('preview') && text(get('history')).includes('预览新增 1 笔')
            && !get('history-commit') && press('history-review');
        case 'commit': return phase('confirm') && press('history-commit');
        case 'receipts': return phase('done') && get('history-receipts')?.querySelectorAll('li').length === 4
            && text(get('history')).includes('已提交 4 / 4 组') && totals(4, 226);
        case 'restart': return phase('done') && press('history-restart');
        case 'follow': return phase('select') && press('follow-antigravity_ide');
        case 'following': return following() && status().includes('跟读 1 个来源');
        case 'pause': return following() && press('pause');
        case 'paused': return status().startsWith('暂停中') && visible(el('alpha-paused')) && get('refresh')?.disabled;
        case 'resume': return press('resume');
        case 'refresh': return status().startsWith('运行中') && press('refresh');
        case 'append': return totals(5, 231) && known() && following();
        case 'stop': return press('stop-antigravity_ide');
        case 'stopped': return !following() && status().includes('跟读 0 个来源');
        case 'prices': return click(get('prices')?.querySelector('summary'));
        case 'edit': {
            const field = el('price-draft-0-model');
            if (!visible(field)) return false;
            Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(field, 'fixture-model');
            field.dispatchEvent(new Event('input', { bubbles: true }));
            return true;
        }
        case 'edited': return el('price-draft-json')?.value.includes('fixture-model') && click(get('prices').querySelector('summary'));
        case 'care': return press('open-maintenance');
        case 'login-on': {
            const field = get('login');
            if (!visible(field) || field.matches(':disabled')) return false;
            field.value = 'on';
            field.dispatchEvent(new Event('change', { bubbles: true }));
            return true;
        }
        case 'saved-preference': return visible(get('login')) && get('login').value === 'on'
            && text(get('login-preference')).includes('已保存启用意向');
        case 'cancel-plan': return visible(get('plan')) && press('cancel-action');
        case 'plan-cancelled': return !get('plan') && visible(get('action-backup')) && !get('action-backup').matches(':disabled');
        case 'confirm': return visible(get('plan')) && text(get('plan')).includes('确认有效至') && press('confirm-action');
        case 'price-check': return text(get('plan')).includes('保存本地价格') && text(get('plan')).includes('fixture-model');
        case 'backfill-check': return text(get('plan')).includes('可补价 1 条') && text(get('plan')).includes('0.0012 美元');
        case 'login-check': return text(get('plan')).includes('开启登录启动') && text(get('plan')).includes('不更改系统设置');
        case 'priced': return totals(4, 226) && known();
        case 'restored': return totals(4, 226) && known() && !following();
        case 'reopened': return totals(5, 231) && known() && !following() && status().includes('跟读 0 个来源');
        case 'close': return press('close');
        default: {
            const actions = {
                prices: ['savePrices', '保存价目'], backfill: ['backfill', '历史补价'], backup: ['backup', '备份账本'],
                restore: ['restore', '恢复备份'], rollback: ['rollback', '回退账本'], rebuild: ['rebuild', '重建 Codex'],
                login: ['login', '登录时启动'],
            };
            const [operation, action] = step.split('-');
            if (!Object.hasOwn(actions, action)) return false;
            const [kind, label] = actions[action];
            if (operation === 'prepare') return press('action-' + kind);
            return operation === 'done' && !get('plan') && text(get('action-status')).includes(label + ' · 操作完成')
                && !get('action-' + kind).matches(':disabled');
        }
    }
})
