// Search only decrypted records already held by the active page; never persist queries.
export function matchesClipboardText(text: string | null, query: string): boolean {
  const needle = query.trim().toLowerCase();
  return needle.length === 0 || (text ?? '').toLowerCase().includes(needle);
}
export function clipboardExcerpt(text: string, query: string): string {
  const needle = query.trim().toLowerCase();
  const index = needle ? text.toLowerCase().indexOf(needle) : 0;
  const start = Math.max(0, index - 120);
  return (start > 0 ? '…' : '') + text.slice(start, start + 1200) + (text.length > start + 1200 ? '…' : '');
}
