// Exercise the document listeners with selection changes at their native event boundaries.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');
const { test } = require('node:test');
const ts = require('typescript');

class Element {
    constructor(parent, gutter = false) {
        this.parent = parent;
        this.gutter = gutter;
    }
    contains(node) {
        return node === this || !!node?.parent && this.contains(node.parent);
    }
    hasAttribute(name) {
        return name === 'data-selection-gutter' && this.gutter;
    }
}

const source = fs.readFileSync(path.resolve(__dirname, '../src/utils/selection.ts'), 'utf8');
const exportsObject = {};
vm.runInNewContext(ts.transpileModule(source, {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
}).outputText, { Element, exports: exportsObject });

function setup() {
    const window = new EventTarget();
    window.getComputedStyle = target => ({ userSelect: target.userSelect ?? 'text' });
    const document = new EventTarget();
    document.defaultView = window;
    const chat = new Element();
    chat.ownerDocument = document;
    const gutter = new Element(chat, true);
    const title = new Element(chat);
    title.userSelect = 'none';
    const a = new Element(chat), b = new Element(chat), outside = new Element();
    let range = null;
    const selection = {
        get isCollapsed() { return !range; },
        get rangeCount() { return range ? 1 : 0; },
        get anchorNode() { return range?.[0] ?? null; },
        get focusNode() { return range?.[1] ?? null; },
        getRangeAt: () => ({ intersectsNode: element => range.some(node => element.contains(node)) }),
        removeAllRanges() { range = null; },
    };
    document.getSelection = () => selection;
    const select = (from = a, to = b) => { range = [from, to]; };
    const dispose = exportsObject.bindChatSelection(chat);
    function emit(type, target = b, props = {}) {
        const event = Object.assign(new Event(type, { cancelable: true }), {
            pointerType: 'mouse', isPrimary: true, pointerId: 1, button: 0, detail: 1, clientX: 200, clientY: 300,
            ...props,
        });
        Object.defineProperty(event, 'target', { value: target });
        document.dispatchEvent(event);
        return event;
    }
    return { emit, select, selection, dispose, gutter, title, a, b, outside, window };
}

test('clears an old cross-message range again if the engine restores it on release', () => {
    const f = setup();
    f.select();
    f.emit('pointerdown', f.gutter);
    assert.equal(f.selection.rangeCount, 0);
    f.emit('pointerup', f.gutter);
    f.select();
    f.emit('click', f.gutter);
    assert.equal(f.selection.rangeCount, 0);
});

test('prevents a selection that starts in a blank gap or nonselectable title', () => {
    const f = setup();
    for (const origin of [f.gutter, f.title]) {
        f.emit('pointerdown', origin);
        assert.equal(f.emit('selectstart', f.a).defaultPrevented, true);
        f.emit('pointercancel');
        assert.equal(f.emit('selectstart', f.a).defaultPrevented, false);
    }
});

test('preserves deliberate drags and native word selection', () => {
    const f = setup();
    f.emit('pointerdown', f.a);
    assert.equal(f.emit('selectstart', f.a).defaultPrevented, false);
    f.emit('pointermove', f.b, { clientY: 700 });
    f.select();
    f.emit('pointerup', f.a);
    f.emit('click', f.a);
    assert.equal(f.selection.anchorNode, f.a, 'a drag can move far and return to the original pointer position');
    f.emit('pointerdown', f.a);
    f.select(f.a, f.a);
    f.emit('pointerup', f.a);
    f.emit('click', f.a, { detail: 2 });
    assert.equal(f.selection.rangeCount, 1);
});

test('leaves modified clicks and outside selections alone and detaches all listeners', () => {
    const f = setup();
    f.select();
    f.emit('pointerdown', f.a, { shiftKey: true });
    f.emit('click', f.a, { shiftKey: true });
    assert.equal(f.selection.rangeCount, 1);
    f.select(f.outside, f.outside);
    f.emit('pointerdown', f.a);
    f.emit('pointerup', f.a);
    f.emit('click', f.a);
    assert.equal(f.selection.anchorNode, f.outside);
    f.emit('pointerdown', f.gutter);
    f.window.dispatchEvent(new Event('blur'));
    assert.equal(f.emit('selectstart', f.a).defaultPrevented, false);
    f.dispose();
    f.select();
    f.emit('pointerdown', f.gutter);
    f.emit('click', f.gutter);
    assert.equal(f.selection.rangeCount, 1);
});

test('historical message painting stays enabled in Linux Tauri, while CSS deferral still works elsewhere', () => {
    const historySource = fs.readFileSync(path.resolve(__dirname, '../src/directives/deferredHistory.ts'), 'utf8');
    const compiled = ts.transpileModule(historySource, {
        compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
    }).outputText;
    for (const [tauri, platform, deferred] of [
        [true, 'Linux x86_64', false],
        [true, 'Linux aarch64', false],
        [false, 'Linux x86_64', true],
        [true, 'MacIntel', true],
        [true, 'Win32', true],
    ]) {
        const pending = [];
        const moduleExports = {};
        const styles = new Map();
        const element = {
            isConnected: true, clientWidth: 600, clientHeight: 180,
            getBoundingClientRect: () => ({ width: 600, height: 180 }),
            style: {
                getPropertyValue: name => styles.get(name) ?? '',
                setProperty: (name, value) => styles.set(name, value),
                removeProperty: name => styles.delete(name),
            },
        };
        vm.runInNewContext(compiled, {
            exports: moduleExports,
            require: name => { assert.equal(name, '@tauri-apps/api/core'); return { isTauri: () => tauri }; },
            CSS: { supports: () => true },
            window: { navigator: { platform }, setTimeout: callback => pending.push(callback) },
            getComputedStyle: () => ({}),
        });
        moduleExports.vDeferredHistory.mounted(element, { value: true });
        assert.equal(pending.length, Number(deferred), `${platform}, Tauri: ${tauri}`);
        for (const flush of pending) flush();
        assert.equal(styles.get('content-visibility'), deferred ? 'auto' : undefined);
        assert.equal(styles.has('contain-intrinsic-size'), deferred);
    }
});
