/** A command for pasting into PowerShell (Windows) or a POSIX shell. */
export function displayCommand(args: string[]): string {
  const quote = (value: string) => {
    if (/^[\w./:@=-]+$/.test(value)) return value;
    const escaped = process.platform === 'win32'
      ? value.replace(/['‘’‚‛]/g, character => character + character)
      : value.replaceAll("'", "'\"'\"'");
    return "'" + escaped + "'";
  };
  return ['astria', ...args.map(quote)].join(' ');
}
