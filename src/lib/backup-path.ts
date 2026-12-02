// Native dialogs return platform paths verbatim. Keep only lexical directory
// handling here so spaces, Unicode and long path components are never rewritten.
export function parentDirectory(path: string): string | undefined {
  const trimmed = path.trim();
  const value = trimmed.length > 1 ? trimmed.replace(/[\\/]+$/, '') : trimmed;
  const separator = Math.max(value.lastIndexOf('/'), value.lastIndexOf('\\'));
  if (separator < 0) return undefined;
  if (separator === 0) return value[0];
  return value.slice(0, separator);
}

export function joinDirectory(directory: string, name: string): string {
  const value = directory.length > 1 ? directory.replace(/[\\/]+$/, '') : directory;
  const separator = value.includes('\\') && !value.includes('/') ? '\\' : '/';
  return value.endsWith(separator) ? value + name : value + separator + name;
}
