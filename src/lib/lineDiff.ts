export type DiffLine = { kind: "same" | "add" | "del"; text: string };

/** Above this many line pairs the whole text is shown as replaced. */
const MAX_CELLS = 4_000_000;

const lines = (text: string) => (text ? text.split(/\r?\n/) : []);

/** The line changes that turn `before` into `after` (longest common subsequence). */
export function lineDiff(before: string, after: string): DiffLine[] {
  const a = lines(before);
  const b = lines(after);
  const del = (text: string): DiffLine => ({ kind: "del", text });
  const add = (text: string): DiffLine => ({ kind: "add", text });
  if (a.length * b.length > MAX_CELLS) return [...a.map(del), ...b.map(add)];

  // common[i][j]: length of the common subsequence of a[i..] and b[j..].
  const common = Array.from({ length: a.length + 1 }, () => new Uint32Array(b.length + 1));
  for (let i = a.length - 1; i >= 0; i--) {
    for (let j = b.length - 1; j >= 0; j--) {
      common[i][j] = a[i] === b[j] ? common[i + 1][j + 1] + 1 : Math.max(common[i + 1][j], common[i][j + 1]);
    }
  }
  const out: DiffLine[] = [];
  let i = 0;
  let j = 0;
  while (i < a.length && j < b.length) {
    if (a[i] === b[j]) {
      out.push({ kind: "same", text: a[i] });
      i++;
      j++;
    } else if (common[i + 1][j] >= common[i][j + 1]) {
      out.push(del(a[i++]));
    } else {
      out.push(add(b[j++]));
    }
  }
  return out.concat(a.slice(i).map(del), b.slice(j).map(add));
}
