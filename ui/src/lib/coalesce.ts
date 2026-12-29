/** `run` once, `ms` after the first of any number of calls. Pure (tested by `npm run test:ui`). */
export function coalesce(run: () => void, ms = 0) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const call = () => {
    timer ??= setTimeout(() => {
      timer = undefined;
      run();
    }, ms);
  };
  call.cancel = () => {
    clearTimeout(timer);
    timer = undefined;
  };
  return call;
}
