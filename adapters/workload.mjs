// Private pipe host for the Isobench harness. No user module is instantiated
// by Node. The pinned Rust harness interprets it under the same Wasmi limits
// as the native host. No WASI or JavaScript imports are provided.
import {createHash} from "node:crypto";
import {readFileSync, statSync} from "node:fs";
import {once} from "node:events";
import {strict as assert} from "node:assert";

const [runtime, expected, executor, method] = process.argv.slice(2);
const limit = 1024 * 1024;
function load(path, sha, bound) {
    const info = statSync(path);
    assert(info.isFile() && info.size <= bound);
    const bytes = readFileSync(path);
    assert.equal(createHash("sha256").update(bytes).digest("hex"), sha);
    return bytes;
}
const module = await WebAssembly.compile(load(runtime, expected, 8 * limit));
assert.equal(WebAssembly.Module.imports(module).length, 0);
const {exports: api} = await WebAssembly.instantiate(module, {});
function write(bytes, code) {
    const offset = api.reserve(bytes.length, code);
    new Uint8Array(api.memory.buffer, offset, bytes.length).set(bytes);
}
write(load(executor, method, 4 * limit), 1);
process.stdout.write(JSON.stringify({schema:"workload.ready/1", harness:expected, executor:method}) + "\n");
let line = Buffer.alloc(0);
for await (const chunk of process.stdin) {
    line = Buffer.concat([line, chunk]);
    assert(line.length <= limit);
    const end = line.indexOf(10);
    if (end < 0) continue;
    assert.equal(end, line.length - 1);
    write(line.subarray(0, end), 0);
    line = Buffer.alloc(0);
    const result = api.turn(BigInt(Math.floor(Date.now() / 1000)));
    const length = Number(result & 0xffffffffn);
    assert(length > 0 && length < limit);
    const output = Buffer.from(api.memory.buffer, Number(result >> 32n), length);
    if (!process.stdout.write(Buffer.concat([output, Buffer.from("\n")]))) {
        await once(process.stdout, "drain");
    }
}
