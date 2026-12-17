// Replay real event shapes through the session listeners, without a model or database.
const assert = require('node:assert/strict');
const { session, emit } = require('./test-agent-task-resume.cjs');

async function main() {
    const s = await session('succeeded');
    const start = run_id => emit('channel-run-started', { session_id: 'existing-session', run_id });
    const send = (run_id, type, fields = {}) => emit('agent-progress-existing-session', { run_id, type, ...fields });
    const stats = () => s.sessionTelemetry.value;
    const context_window = 1048576;
    await start('old');
    await send('old', 'token_usage', { total_tokens: 27056, context_window, prompt_tokens: 26843, cached_tokens: 25600, ttft_ms: 472, tokens_per_second: 784 });
    await send('old', 'complete', { success: true });
    assert.equal(Math.round(stats().contextUsagePercent), 3);
    await start('new');
    const usage = { step_id: 58, total_tokens: 134597, prompt_tokens: 125222, completion_tokens: 9375, cached_tokens: 122496, ttft_ms: 583, tokens_per_second: 950 };
    await send('new', 'token_usage', { ...usage, context_window });
    for (const type of ['step_done', 'step_error']) {
        await send('new', type, { step_id: 58, token_usage: usage });
        assert.equal(stats().contextUsagePercent, 134597 / context_window * 100);
        assert.equal(stats().cacheHitRate.toFixed(1), '97.8');
        assert.equal(s.tokenUsage.value.context_window, context_window);
    }
    await send('new', 'token_usage', { ...usage, step_id: 59, context_window, cached_tokens: 0, cache_hit_rate: 0 });
    assert.equal(stats().cacheHitRate, 0);
    assert.equal(stats().cachedTokens, 0);
    await send('new', 'complete', { success: true });
    assert.equal(Math.round(stats().contextUsagePercent), 13);
    await start('third');
    await send('new', 'token_usage', { ...usage, context_window });
    assert.equal(s.tokenUsage.value, null);
    assert.equal(stats().totalTokens, 0);
    assert.equal(stats().contextWindow, 0);
    assert.equal(stats().cacheHitRate, undefined);
    assert.equal(stats().lastTtftMs, undefined);
    assert.equal(stats().tokensPerSecond, undefined);
    await send('third', 'step_done', { step_id: 0, token_usage: { total_tokens: 123 } });
    assert.equal(stats().contextWindow, 0);
    assert.equal(stats().cacheHitRate, undefined);
    await send('third', 'complete', { success: false });
    let release;
    const desktop = await session('succeeded', { invoke: {
        run_agent_main_loop: () => new Promise(resolve => { release = resolve; }),
    } });
    await start('previous');
    await send('previous', 'token_usage', { ...usage, context_window });
    await send('previous', 'complete', { success: true });
    const running = desktop.runAgent('start another request', undefined, 'new');
    await new Promise(resolve => setImmediate(resolve));
    await send('previous', 'token_usage', { ...usage, context_window });
    await send('previous', 'thinking', { live_speed: 711, ttft_ms: 400, step_id: 58 });
    assert.equal(desktop.sessionTelemetry.value.totalTokens, 0);
    assert.equal(desktop.sessionTelemetry.value.lastTtftMs, undefined);
    assert.equal(desktop.sessionTelemetry.value.tokensPerSecond, undefined);
    assert.equal(desktop.sessionTelemetry.value.stepCount, 1);
    release();
    await running;
    console.log('PASS: run isolation, partial step events, zero cache hits, terminal snapshots');
}
main().then(() => process.exit(0), error => { console.error(error); process.exit(1); });
