// Real Vue components in a disposable Chrome profile. Requires Node 22+.
import { spawn } from 'node:child_process';
import { constants } from 'node:fs';
import { access, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { homedir, tmpdir } from 'node:os';
import { delimiter, join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';
import vue from '@vitejs/plugin-vue';
import { createServer } from 'vite';

const root = fileURLToPath(new URL('../', import.meta.url));

async function findChrome() {
    if (process.env.CHROME_BIN) return process.env.CHROME_BIN;
    const cache = join(homedir(), '.cache/puppeteer/chrome');
    const versions = await readdir(cache).catch(() => []);
    const candidates = versions.sort().reverse().map(v => join(cache, v, 'chrome-linux64/chrome'));
    if (process.platform === 'darwin') candidates.push('/Applications/Google Chrome.app/Contents/MacOS/Google Chrome');
    for (const dir of (process.env.PATH || '').split(delimiter).filter(Boolean)) {
        for (const name of ['chromium', 'chromium-browser', 'google-chrome-stable', 'google-chrome', 'chrome.exe']) {
            candidates.push(join(dir, name));
        }
    }
    for (const file of candidates) {
        if (await access(file, constants.X_OK).then(() => true, () => false)) return file;
    }
    throw Error('Chrome not found. Set CHROME_BIN to a Chrome or Chromium executable.');
}

async function until(read, description) {
    for (let i = 0; i < 200; i++) {
        const result = await read();
        if (result) return result;
        await delay(50);
    }
    throw Error(`Timed out waiting for ${description}`);
}

function connectPage(socket) {
    let sequence = 0;
    let pageError;
    const pending = new Map();
    socket.addEventListener('message', event => {
        const { id, result, error, method, params } = JSON.parse(event.data);
        if (method === 'Runtime.exceptionThrown') {
            const details = params.exceptionDetails;
            pageError ??= Error(details.exception?.description || details.text);
        }
        const request = pending.get(id);
        if (!request) return;
        pending.delete(id);
        if (error) request.reject(Error(error.message));
        else request.resolve(result);
    });
    socket.addEventListener('close', () => {
        for (const request of pending.values()) request.reject(Error('Chrome connection closed'));
        pending.clear();
    });
    const call = (method, params = {}) => new Promise((resolve, reject) => {
        if (pageError) throw pageError;
        if (socket.readyState !== WebSocket.OPEN) throw Error('Chrome connection closed');
        const id = ++sequence;
        pending.set(id, { resolve, reject });
        socket.send(JSON.stringify({ id, method, params }));
    });
    const evaluate = async expression => {
        const { result, exceptionDetails } = await call('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
        if (exceptionDetails) throw Error(result.description || exceptionDetails.text);
        return result.value;
    };
    const waitFor = (expression, description = expression) => until(() => evaluate(expression), description);
    const screenshot = async (name, options = {}) => {
        const dir = process.env.AGENT_UI_SCREENSHOT_DIR;
        if (!dir) return;
        await mkdir(dir, { recursive: true });
        const shot = await call('Page.captureScreenshot', { format: 'png', ...options });
        await writeFile(join(dir, name), Buffer.from(shot.data, 'base64'));
    };
    return { call, evaluate, waitFor, screenshot };
}

export async function withAgentBrowser({ entry, style = '' }, run) {
    const executable = await findChrome();
    const temp = await mkdtemp(join(tmpdir(), 'free-api-browser-'));
    const profile = join(temp, 'chrome');
    let server, chrome, socket;
    try {
        chrome = spawn(executable, ['--headless=new', '--no-sandbox', '--disable-gpu',
            '--remote-debugging-port=0', `--user-data-dir=${profile}`, 'about:blank'], { stdio: 'ignore' });
        let launchError;
        chrome.on('error', error => { launchError = error; });
        const port = await until(async () => {
            if (launchError) throw launchError;
            if (chrome.exitCode !== null || chrome.signalCode !== null) throw Error('Chrome exited before startup');
            return readFile(join(profile, 'DevToolsActivePort'), 'utf8').then(raw => raw.split('\n')[0], () => null);
        }, 'Chrome');
        const pages = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
        socket = new WebSocket(pages.find(page => page.type === 'page').webSocketDebuggerUrl);
        await new Promise((resolve, reject) => {
            socket.addEventListener('open', resolve, { once: true });
            socket.addEventListener('error', reject, { once: true });
        });
        const page = connectPage(socket);
        await page.call('Runtime.enable');
        server = await createServer({
            root, configFile: false, logLevel: 'error',
            // Late dependency discovery can change Vue's URL mid-mount and load two runtimes.
            // Pre-bundle Vue and the CommonJS highlighter. The other imports are ESM.
            optimizeDeps: { noDiscovery: true, include: ['vue', 'highlight.js/lib/common'] },
            cacheDir: join(temp, 'vite'),
            server: { host: '127.0.0.1', port: 0, watch: null, hmr: false },
            plugins: [vue(), {
                name: 'agent-browser-fixture',
                resolveId: id => id === '/__entry.js' ? '\0agent-fixture' : undefined,
                load: id => id === '\0agent-fixture' ? entry : undefined,
                configureServer(vite) {
                    vite.middlewares.use('/__fixture', (_req, res) => {
                        res.setHeader('Content-Type', 'text/html; charset=utf-8');
                        res.end(`<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1"><style>${style}</style><div id="app"></div><script type="module" src="/__entry.js"></script>`);
                    });
                },
            }],
        });
        await server.listen();
        const url = `http://127.0.0.1:${server.httpServer.address().port}/__fixture`;
        await page.call('Page.navigate', { url });
        await run(page);
    } finally {
        if (chrome?.pid && chrome.exitCode === null && chrome.signalCode === null) {
            await new Promise(resolve => {
                const fallback = setTimeout(() => chrome.kill('SIGKILL'), 3000);
                chrome.once('exit', () => {
                    clearTimeout(fallback);
                    resolve();
                });
                if (socket?.readyState === WebSocket.OPEN) {
                    socket.send(JSON.stringify({ id: 0, method: 'Browser.close' }));
                } else {
                    chrome.kill();
                }
            });
        }
        socket?.close();
        try {
            await server?.close();
        } finally {
            await rm(temp, { recursive: true, force: true, maxRetries: 5 });
        }
    }
}
