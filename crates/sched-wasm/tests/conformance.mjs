// Прогон conformance-векторов через wasm-сборку ядра.
//
// Запуск:
//   node crates/sched-wasm/tests/conformance.mjs [путь к sched_wasm.wasm]
//
// Тот же набор векторов прогоняют Rust (crates/sched-core/tests/conformance.rs)
// и Python (sched-python/tests/test_conformance.py).

import { readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = join(here, "../../..");
const wasmPath =
  process.argv[2] ?? join(repoRoot, "target/wasm32-unknown-unknown/wasm/sched_wasm.wasm");
const vectorsDir = join(repoRoot, "protocol/conformance");

const { instance } = await WebAssembly.instantiate(readFileSync(wasmPath), {});
const wasm = instance.exports;

const encoder = new TextEncoder();
const decoder = new TextDecoder();

function call(request) {
  const data = encoder.encode(JSON.stringify(request));
  const ptr = wasm.sched_alloc(data.length);
  new Uint8Array(wasm.memory.buffer, ptr, data.length).set(data);
  const resultPtr = wasm.sched_call(ptr, data.length);
  wasm.sched_free(ptr, data.length);

  const view = new DataView(wasm.memory.buffer, resultPtr);
  const length = view.getUint32(0, true);
  const text = decoder.decode(new Uint8Array(wasm.memory.buffer, resultPtr + 4, length));
  wasm.sched_free_result(resultPtr);
  return JSON.parse(text);
}

function deepEqual(a, b) {
  return JSON.stringify(a) === JSON.stringify(b);
}

/// Частичное сравнение: объекты — по присутствующим ключам, остальное — точное равенство.
function assertSubset(actual, expected, path) {
  if (expected !== null && typeof expected === "object" && !Array.isArray(expected)) {
    if (actual === null || typeof actual !== "object" || Array.isArray(actual)) {
      throw new Error(`${path}: ожидался объект, получено ${JSON.stringify(actual)}`);
    }
    for (const [key, value] of Object.entries(expected)) {
      if (!(key in actual)) {
        throw new Error(`${path}.${key}: ключа нет в ответе`);
      }
      assertSubset(actual[key], value, `${path}.${key}`);
    }
    return;
  }
  if (!deepEqual(actual, expected)) {
    throw new Error(
      `${path}: ожидалось ${JSON.stringify(expected)}, получено ${JSON.stringify(actual)}`,
    );
  }
}

function runVector(vector) {
  const request = { ...vector.request };
  if (vector.now !== undefined && request.now === undefined) {
    request.now = vector.now;
  }
  const response = call(request);
  const expect = vector.expect;
  const expectOk = expect.ok ?? true;
  const actualOk = response.ok === true;

  if (actualOk !== expectOk) {
    throw new Error(`ok: ожидалось ${expectOk}, получено ${JSON.stringify(response)}`);
  }

  if (!expectOk) {
    const expectedCode = expect.error?.code ?? "";
    const actualCode = response.error?.code ?? "";
    if (expectedCode !== actualCode) {
      throw new Error(
        `error.code: ожидалось \`${expectedCode}\`, получено \`${actualCode}\` (${JSON.stringify(response)})`,
      );
    }
    return;
  }

  if (expect.error_codes !== undefined) {
    const expected = expect.error_codes;
    const actual = (response.result?.errors ?? []).map((item) => item.code);
    if (!deepEqual(actual, expected)) {
      throw new Error(
        `error_codes: ожидалось ${JSON.stringify(expected)}, получено ${JSON.stringify(actual)}`,
      );
    }
    return;
  }

  if (expect.result !== undefined) {
    assertSubset(response.result, expect.result, "result");
  }
}

let total = 0;
const failures = [];

for (const file of readdirSync(vectorsDir).filter((name) => name.endsWith(".json")).sort()) {
  const vectors = JSON.parse(readFileSync(join(vectorsDir, file), "utf-8"));
  for (const vector of vectors) {
    total += 1;
    try {
      runVector(vector);
    } catch (error) {
      failures.push(`${file} / ${vector.name ?? "без имени"}: ${error.message}`);
    }
  }
}

if (failures.length > 0) {
  console.error(`wasm: провалено ${failures.length} из ${total} векторов:`);
  for (const failure of failures) console.error(`  ${failure}`);
  process.exit(1);
}
if (total < 80) {
  console.error(`wasm: ожидалось ≥ 80 векторов, а их ${total}`);
  process.exit(1);
}
console.log(`wasm: OK, пройдено векторов: ${total}`);
