/** File size in Polish style: `812 kB`, `4,2 MB`. */
export const bytes = (n: number): string =>
  n < 1024 ? `${n} B`
  : n < 2 ** 20 ? `${Math.ceil(n / 1024)} kB`
  : n < 2 ** 30 ? `${(n / 2 ** 20).toFixed(1).replace('.', ',')} MB`
  : `${(n / 2 ** 30).toFixed(1).replace('.', ',')} GB`;

export interface ClipFile { name: string; size: number }

// Limits of the save (`rdp_files::MAX_FILE`, `MAX_TOTAL`); a server may claim any size.
const GB = 2 ** 30;
export const MAX_FILE = 4 * GB;
export const MAX_TOTAL = 16 * GB;

/** "i 2 inne" (Polish forms: 1 inny, 2-4 inne, 5+ innych). */
const others = (n: number) => `i ${n} ${n === 1 ? 'inny' : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? 'inne' : 'innych'}`;

/** Size as shown: a server can claim any number, so past the limit it says "ponad 16 GB". */
export const sizeText = (b: number) => (b > MAX_TOTAL ? 'ponad 16 GB' : bytes(b));

/** What the bar says: the first name, how many others, the total. */
export function barSummary(files: ClipFile[]): { first: string; rest: string; total: string; tooBig: boolean } {
  const total = files.reduce((a, f) => a + f.size, 0);
  return {
    first: files[0]?.name ?? '',
    rest: files.length > 1 ? others(files.length - 1) : '',
    total: sizeText(total),
    tooBig: total > MAX_TOTAL || files.some((f) => f.size > MAX_FILE),
  };
}
