/** File size in Polish style: `812 kB`, `4,2 MB`. */
export const bytes = (n: number): string =>
  n < 1024 ? `${n} B`
  : n < 2 ** 20 ? `${Math.ceil(n / 1024)} kB`
  : n < 2 ** 30 ? `${(n / 2 ** 20).toFixed(1).replace('.', ',')} MB`
  : `${(n / 2 ** 30).toFixed(1).replace('.', ',')} GB`;

export interface ClipFile { name: string; size: number }

/** Limits of one copy, whole GB (the user's setting; `rdp_files::Limits`). A server may claim any size. */
export interface Limits { fileGb: number; totalGb: number }
export const DEFAULT_LIMITS: Limits = { fileGb: 4, totalGb: 16 };
const GB = 2 ** 30;

/** "i 2 inne" (Polish forms: 1 inny, 2-4 inne, 5+ innych). */
const others = (n: number) => `i ${n} ${n === 1 ? 'inny' : n % 10 >= 2 && n % 10 <= 4 && (n % 100 < 12 || n % 100 > 14) ? 'inne' : 'innych'}`;

/** Size as shown: a server can claim any number, so past the limit it says "ponad 16 GB". */
export const sizeText = (b: number, l = DEFAULT_LIMITS) => (b > l.totalGb * GB ? `ponad ${l.totalGb} GB` : bytes(b));

/** What the bar says: the first name, how many others, the total. */
export function barSummary(files: ClipFile[], l = DEFAULT_LIMITS): { first: string; rest: string; total: string; tooBig: boolean } {
  const total = files.reduce((a, f) => a + f.size, 0);
  return {
    first: files[0]?.name ?? '',
    rest: files.length > 1 ? others(files.length - 1) : '',
    total: sizeText(total, l),
    tooBig: total > l.totalGb * GB || files.some((f) => f.size > l.fileGb * GB),
  };
}
