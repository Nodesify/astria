// Tests for include-native-runtime.mjs: node --test "scripts/*.test.mjs"
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { isRuntimeSidecar } from './include-native-runtime.mjs';

test('runtime sidecars are the DirectML runtime, the ONNX Runtime library and its notices — nothing else', () => {
  for (const name of ['DirectML.dll', 'libonnxruntime.so.1', 'ONNX-RUNTIME-LICENSE', 'ONNX-RUNTIME-ThirdPartyNotices.txt']) {
    assert.equal(isRuntimeSidecar(name), true, `${name} is shipped`);
  }
  // Whatever else sits in a platform directory is never shipped.
  for (const name of ['astria.linux-x64-gnu.node', 'package.json', 'notes.dll.txt', 'libonnx.txt', 'README.md']) {
    assert.equal(isRuntimeSidecar(name), false, `${name} is not shipped`);
  }
});
