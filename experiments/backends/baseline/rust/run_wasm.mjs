// Runs a wasm32-wasip1 binary under Node's WASI (V8's optimizing Wasm compiler).
import { WASI } from 'node:wasi';
import { readFile } from 'node:fs/promises';
const [file, ...args] = process.argv.slice(2);
const wasi = new WASI({ version: 'preview1', args: [file, ...args] });
const mod = await WebAssembly.compile(await readFile(file));
const t0 = performance.now();
wasi.start(await WebAssembly.instantiate(mod, wasi.getImportObject()));
console.error(`(wasm run: ${((performance.now() - t0) / 1000).toFixed(3)}s)`);
