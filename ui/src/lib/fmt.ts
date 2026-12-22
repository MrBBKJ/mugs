import { locale, t } from './i18n.ts';

const tenths = (n: number) => n.toLocaleString(locale(), { minimumFractionDigits: 1, maximumFractionDigits: 1 });

/** File size in the language's style: `812 kB`, `4,2 MB` (`4.2 MB`). */
export const bytes = (n: number): string =>
  n < 1024 ? `${n} B`
  : n < 2 ** 20 ? `${Math.ceil(n / 1024)} kB`
  : n < 2 ** 30 ? `${tenths(n / 2 ** 20)} MB`
  : `${tenths(n / 2 ** 30)} GB`;

/** `folder`: the folders it is in, from the copied one down (empty: copied itself). */
export interface ClipFile { name: string; size: number; folder: string[]; is_dir: boolean }

/** Most files and folders in one copy (`rdp_proto::MAX_CLIPBOARD_FILES`); a longer list comes one over. */
export const MAX_FILES = 5000;

/** What was copied, as the user sees it there: files, and folders with the size and number of files in them. */
export interface ClipItem { name: string; size: number; isDir: boolean; files: number }
export function clipItems(files: ClipFile[]): ClipItem[] {
  const items: ClipItem[] = [];
  const folders = new Map<string, ClipItem>();
  for (const f of files) {
    const top = f.folder[0] ?? (f.is_dir ? f.name : undefined);
    if (top === undefined) {
      items.push({ name: f.name, size: f.size, isDir: false, files: 1 });
      continue;
    }
    let item = folders.get(top);
    if (!item) {
      item = { name: top, size: 0, isDir: true, files: 0 };
      folders.set(top, item);
      items.push(item);
    }
    item.size += f.size;
    if (!f.is_dir) item.files += 1;
  }
  return items;
}

/** Limits of one copy, whole GB (the user's setting; `rdp_files::Limits`). A server may claim any size. */
export interface Limits { fileGb: number; totalGb: number }
export const DEFAULT_LIMITS: Limits = { fileGb: 4, totalGb: 16 };
const GB = 2 ** 30;

/** "i 2 inne", "and 2 more". */
export const others = (n: number) => t('session.others', { n });

/** A queued transfer: the first name, and how many more. */
export const jobLabel = (first: string, count: number) => first + (count > 1 ? ` ${others(count - 1)}` : '');

/** Size as shown: a server can claim any number, so past the limit it says "ponad 16 GB". */
export const sizeText = (b: number, l = DEFAULT_LIMITS) => (b > l.totalGb * GB ? t('session.over', { gb: l.totalGb }) : bytes(b));

/** What the bar says: the first file or folder, how many others, the total. */
export function barSummary(files: ClipFile[], l = DEFAULT_LIMITS): { first: string; rest: string; total: string; tooBig: boolean; tooMany: boolean } {
  const total = files.reduce((a, f) => a + f.size, 0);
  const items = clipItems(files);
  return {
    first: items[0]?.name ?? '',
    rest: items.length > 1 ? others(items.length - 1) : '',
    total: sizeText(total, l),
    tooBig: total > l.totalGb * GB || files.some((f) => f.size > l.fileGb * GB),
    tooMany: files.length > MAX_FILES,
  };
}
