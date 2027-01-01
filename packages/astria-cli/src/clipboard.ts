// Clipboard access with a fallback chain: clipboardy (whose bundled helper
// fails on some Windows machines), then the operating system's own tool.
// Resolves false when nothing worked, so the caller can offer the text.
import { spawn } from 'node:child_process';

export type ClipboardTool = { command: string; args: string[] };
type Run = (command: string, args: string[], input: string) => Promise<boolean>;

/** Tools that put stdin on the clipboard, most reliable first. */
export function clipboardTools(platform: string): ClipboardTool[] {
  if (platform === 'win32') {
    return [{ command: 'powershell.exe', args: ['-NoProfile', '-NonInteractive', '-Command',
      "$ErrorActionPreference='Stop'; [Console]::InputEncoding=[Text.Encoding]::UTF8; Set-Clipboard -Value ([Console]::In.ReadToEnd())"] }];
  }
  if (platform === 'darwin') return [{ command: 'pbcopy', args: [] }];
  if (platform === 'linux') return [{ command: 'wl-copy', args: [] }, { command: 'xclip', args: ['-selection', 'clipboard'] }];
  return [];
}

const pipe: Run = (command, args, input) => new Promise(resolve => {
  try {
    const child = spawn(command, args, { stdio: ['pipe', 'ignore', 'ignore'], windowsHide: true });
    child.on('error', () => resolve(false));
    child.on('exit', code => resolve(code === 0));
    child.stdin.on('error', () => undefined);
    child.stdin.end(input);
  } catch { resolve(false); }
});

const copyWithClipboardy = async (text: string) => {
  const { default: clipboard } = await import('clipboardy');
  await clipboard.write(text);
};

/** Copy text to the clipboard. False when every method failed. */
export async function writeClipboard(text: string, options: { platform?: string; run?: Run; copy?: () => Promise<void> } = {}): Promise<boolean> {
  const run = options.run ?? pipe;
  try { await (options.copy ?? (() => copyWithClipboardy(text)))(); return true; } catch { /* try the system tool */ }
  for (const tool of clipboardTools(options.platform ?? process.platform)) {
    if (await run(tool.command, tool.args, text)) return true;
  }
  return false;
}
