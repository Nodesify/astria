// napi generates a files allowlist containing only the .node file; include runtime sidecars:
// the DirectML runtime of the Windows build, and the ONNX Runtime library and
// notices that the glibc Linux packages ship beside the module.
import { readdirSync, readFileSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', 'packages', 'astria-cli', 'npm');
export const isRuntimeSidecar = name => name.endsWith('.dll') || /^libonnxruntime\.so/.test(name) || name.startsWith('ONNX-RUNTIME-');
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  for (const entry of readdirSync(root, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    const dir = path.join(root, entry.name);
    const file = path.join(dir, 'package.json');
    const pkg = JSON.parse(readFileSync(file, 'utf8'));
    const sidecars = readdirSync(dir).filter(isRuntimeSidecar);
    pkg.files = [...new Set([...pkg.files, ...sidecars])];
    writeFileSync(file, JSON.stringify(pkg, null, 2) + '\n');
  }
}
