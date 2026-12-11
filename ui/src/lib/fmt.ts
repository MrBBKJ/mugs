import { locale, t } from './i18n.ts';

const tenths = (n: number) => n.toLocaleString(locale(), { minimumFractionDigits: 1, maximumFractionDigits: 1 });

/** File size in the language's style: `812 kB`, `4,2 MB` (`4.2 MB`). */
export const bytes = (n: number): string =>
  n < 1024 ? `${n} B`
  : n < 2 ** 20 ? `${Math.ceil(n / 1024)} kB`
  : n < 2 ** 30 ? `${tenths(n / 2 ** 20)} MB`
  : `${tenths(n / 2 ** 30)} GB`;

export interface ClipFile { name: string; size: number }

/** Limits of one copy, whole GB (the user's setting; `rdp_files::Limits`). A server may claim any size. */
export interface Limits { fileGb: number; totalGb: number }
export const DEFAULT_LIMITS: Limits = { fileGb: 4, totalGb: 16 };
const GB = 2 ** 30;

/** "i 2 inne", "and 2 more". */
export const others = (n: number) => t('session.others', { n });

/** Size as shown: a server can claim any number, so past the limit it says "ponad 16 GB". */
export const sizeText = (b: number, l = DEFAULT_LIMITS) => (b > l.totalGb * GB ? t('session.over', { gb: l.totalGb }) : bytes(b));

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
