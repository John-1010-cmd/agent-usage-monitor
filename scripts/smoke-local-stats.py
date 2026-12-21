"""Verify the candidate read path inside one temporary, locked debug profile."""
import os
from datetime import datetime, timedelta, timezone
from pathlib import Path
import runpy
import sys

from alpha_macos import isolated

driver = runpy.run_path(str(Path(__file__).with_name('smoke-alpha.py')))
check, fingerprint = driver['check'], driver['fingerprint']


def fixtures(run):
    root = run.root / 'home'
    paths = {}
    now = datetime.now(timezone(timedelta(hours=8))).replace(hour=0, minute=0, second=1, microsecond=0)
    at_ms = int(now.timestamp() * 1000)

    def write(relative, *events):
        path = root / relative
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        path.touch(mode=0o600, exist_ok=False)
        run.write(path, *events)
        os.utime(path, (1736294400, 1736294400))
        paths[path] = fingerprint(path)

    # Meters come after the old file and row limits. The final step repeats.
    steps = [{
        'type': 'context.append_loop_event', 'agentId': 'main', 'sessionId': 'SENTINEL',
        'time': at_ms + (day - 6) * 86400000,
        'event': {'type': 'step.end', 'messageId': f'm{day}', 'turnId': f't{day}',
                  'uuid': f'u{day}', 'model': 'gpt-5.4-mini', 'llmStreamDurationMs': 1000, 'llmFirstTokenLatencyMs': 730, 'usage': {
                      'inputOther': output * 2, 'inputCacheRead': output * 15,
                      'output': output, 'inputCacheCreation': output // 2}},
    } for day, output in enumerate([57, 109, 72, 140, 86, 173, 100])]
    write('.kimi-code/sessions/wm_demo/session_A/agents/main/wire.jsonl',
          {'type': 'note', 'content': 'x' * (2 * 1024 * 1024)},
          *([{'type': 'note'}] * 513), *steps, steps[-1],
          {'type': 'subagent.spawned', 'parentAgentId': 'main', 'subagentId': 'worker'})
    write('.kimi-code/sessions/wm_demo/session_A/agents/worker/wire.jsonl',
          {**steps[0], 'agentId':'worker', 'event':{**steps[0]['event'], 'uuid':'child-step'}})
    codex = [
          {'type': 'session_meta', 'payload': {'id': 'SENTINEL', 'source': 'desktop', 'session_id':'SENTINEL'}},
          {'type': 'response.completed', 'timestamp': now.isoformat(), 'payload': {
              'response_id': 'private-response', 'thread_id':'SENTINEL', 'session_id':'SENTINEL',
              'model':'gpt-5.4-mini', 'usage': {'input_tokens': 5678,
                  'output_tokens': 411, 'total_tokens': 6089, 'reasoning_output_tokens': 9,
                  'cached_input_tokens': 4444}}}]
    message = [
        {'type':'event_msg', 'timestamp':now.isoformat(), 'payload':{
            'type':'item_completed','thread_id':'SENTINEL','turn_id':'private-turn',
            'started_at_ms':at_ms-2000,'completed_at_ms':at_ms,'content_token_count':120,
            'item':{'type':'AgentMessage','id':'private-item','phase':'final_answer'}}},
        {'type':'response_item','timestamp':now.isoformat(), 'payload':{
            'type':'message','id':'private-item','phase':'final_answer','role':'assistant','status':'completed'}},
        {**codex[1], 'type':'token_usage_record','payload':{**codex[1]['payload'],'turn_id':'private-turn'}},
    ]
    for area in ['sessions/2025/01/01', 'archived_sessions']:
        write(f'.codex/{area}/rollout-2025-01-01T00-00-00-demo.jsonl', codex[0], *message)
    for name, output in [('worker', 37), ('fork', 61)]:
        session = 'SENTINEL' if name == 'worker' else name
        origin = {'id':name, 'session_id':session, 'forked_from_id':'SENTINEL', 'source':'vscode'}
        if name == 'worker':
            origin.update(parent_thread_id='SENTINEL', source={'subagent':{'thread_spawn':{'parent_thread_id':'SENTINEL'}}})
        extra = {**codex[1]['payload'], 'response_id':'private-response-'+name,
                 'thread_id':name, 'session_id':session, 'usage':{**codex[1]['payload']['usage'],
                 'output_tokens':output, 'total_tokens':5678+output}}
        write(f'.codex/sessions/2025/01/01/rollout-2025-01-01T00-00-00-{name}.jsonl',
              {'type':'session_meta','payload':origin}, *codex, {**codex[1], 'payload':extra})
    planner = {'type': 'PLANNER_RESPONSE', 'status': 'DONE', 'source': 'MODEL',
               'created_at': now.isoformat(), 'step_index': 0, 'model': 'gemini-4-neon-xhigh',
               'input_tokens': 17, 'cache_read_tokens': 83, 'output_tokens': 827}
    for log in ['transcript', 'transcript_full']:
        write(f'.gemini/antigravity/brain/00000000-0000-4000-8000-000000000001/.system_generated/logs/{log}.jsonl',
              planner, planner)
    return paths


def main():
    with isolated() as run:
        run.env['AUM_SMOKE_LOCAL_STATS'] = '1'
        protected = fixtures(run)
        prices = run.root / 'home/Library/Application Support/io.github.john1010cmd.agentusagemonitor.candidate/Prices/reference-prices.json'
        with driver['window'](run) as ask:
            def capture(name):
                if os.environ.get('AUM_KEEP_ALPHA_PROOF') == '1':
                    print(f'Local stats capture: {name}', flush=True)
                driver['capture_live'](run, ask)
                (run.root / 'data/live.png').rename(run.root / (name + '.png'))

            ask('stats-empty')
            ask('layout-light')
            capture('initial')
            ask('stats-read')
            ask('stats-today')
            capture('today')
            ask('stats-amount-hover')
            capture('today-exact')
            ask('stats-amount-focus')
            ask('stats-models')
            capture('models')
            ask('stats-events')
            capture('events')
            ask('stats-events-speed')
            ask('stats-events-filtered')
            ask('stats-events-all')
            ask('stats-price-open')
            ask('stats-price-view')
            capture('prices')
            ask('stats-price-pick')
            ask('stats-price-edit')
            ask('stats-price-save')
            check(not prices.exists(), 'unconfirmed edit persisted')
            ask('stats-price-persist')
            check(not prices.exists(), 'unconfirmed save persisted')
            ask('stats-price-confirm')
            ask('stats-price-stored')
            ask('stats-menu-close')
            ask('stats-menu-restore')
            ask('stats-price-stored')
            ask('stats-price-reset')
            ask('stats-price-close')
            ask('stats-today')
            ask('stats-all')
            ask('stats-overview')
            ask('stats-menu-visible')
            ask('stats-settings')
            ask('stats-toggle-counts')
            ask('stats-menu-hidden')
            ask('stats-toggle-counts')
            ask('stats-settings-done')
            ask('stats-settings-closed')
            ask('stats-menu-visible')
            for layout in ('light', 'dark', 'narrow'):
                ask('layout-' + layout)
                capture('overview-' + layout)
                ask('stats-amount-hover')
                ask('stats-amount-focus')
                if layout in ('dark', 'narrow'):
                    ask('stats-settings' if layout == 'dark' else 'stats-settings-shortcut')
                    ask('stats-settings-' + layout)
                    capture('settings-' + layout)
                    ask('stats-settings-done')
                    ask('stats-settings-closed')
            ask('layout-light')
            ask('stats-select-kimi')
            ask('stats-result-kimi')
            for layout in ('light', 'dark', 'narrow'):
                ask('layout-' + layout)
                capture(layout)
            ask('layout-light')
            for source in ['codex', 'antigravity-app']:
                ask('stats-select-' + source)
                ask('stats-result-' + source)
            ask('stats-clear')
            ask('stats-menu-cleared')
            ask('stats-empty')
            ask('stats-select-kimi')
            ask('stats-empty')
            ask('stats-menu-refresh')
            ask('stats-today')
            ask('stats-menu-visible')
        check(prices.is_file() and prices.stat().st_mode & 0o777 == 0o600, 'missing private settings')
        before = fingerprint(prices)
        with driver['window'](run) as ask:
            ask('stats-empty')
            ask('layout-light')
            ask('stats-read')
            # Verify the recalculated overview before opening the editor.
            ask('stats-reloaded')
            ask('stats-price-open')
            ask('stats-price-view')
            ask('stats-price-pick')
            capture('prices-reloaded')
            ask('stats-price-stored')
            ask('stats-price-remove')
            check(fingerprint(prices) == before, 'load or unconfirmed removal changed file')
            ask('stats-price-confirm')
            ask('stats-price-cleared')
            ask('stats-price-reset')
            ask('stats-price-close')
            ask('stats-today')
        check(not prices.exists(), 'confirmed removal failed')
        check(all(fingerprint(path) == before for path, before in protected.items()), 'input changed')
        check(not list(run.root.rglob('usage.sqlite3*')), 'unexpected ledger')
    print('PASS local stats: three-source overview, Kimi workers, Codex worker and fork with inherited history, archives, App native meters, compact and exact tokens, price save/relaunch/removal, menu privacy and restore, clear, dark settings, light/dark 960 pt, compact 440 pt, no ledger')


if __name__ == '__main__':
    try:
        main()
    except RuntimeError as error:
        sys.exit(str(error))
