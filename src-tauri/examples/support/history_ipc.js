(async () => {
  const { invoke } = window.__TAURI__.core;
  const request = {
    query: 'history',
    scope: { range: { kind: 'days', days: 30 }, zone: 'Asia/Shanghai', source: null, model: null },
    tab: 'usage', page: 1, snapshot: null,
  };
  const elapsed = [];
  let first;
  let baseline;
  for (let index = 0; index < 111; index++) {
    const start = performance.now();
    const reply = await invoke('read_dashboard', { request });
    elapsed.push(performance.now() - start);
    // Validate after the measured interval. Rust independently checks the first reply.
    if (index === 0) {
      first = reply;
      baseline = JSON.stringify(first);
    } else if (JSON.stringify(reply) !== baseline) {
      throw new Error('history mismatch');
    }
  }
  return { first, cold: elapsed[0], warmup: elapsed.slice(1, 11), hot: elapsed.slice(11) };
})()
