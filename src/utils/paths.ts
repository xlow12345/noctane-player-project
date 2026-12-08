/** Removes duplicate paths and paths nested inside another selected folder. */
export function dedupePaths(paths: string[]): string[] {
  const norm = (p: string) => p.replace(/[\\/]+$/, "").replace(/\\/g, "/").toLowerCase();
  const unique = new Map<string, string>();
  for (const p of paths) unique.set(norm(p), p);
  const keys = [...unique.keys()];
  return keys
    .filter((k) => !keys.some((other) => other !== k && k.startsWith(`${other}/`)))
    .map((k) => unique.get(k)!);
}
