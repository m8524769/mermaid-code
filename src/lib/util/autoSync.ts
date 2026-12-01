import debounce from 'lodash-es/debounce';

let shouldSync = true;
let updater: () => void;
const renderDelay = 1000;
const slowRenderThreshold = 150;

const debouncedRender = debounce(() => {
  shouldSync = true;
  updater();
}, renderDelay);

export const recordRenderTime = (renderTimeMs: number, updaterFunction: () => void): void => {
  updater = updaterFunction;
  const isSlow = renderTimeMs > slowRenderThreshold;
  if (!shouldSync) {
    debouncedRender();
  }
  shouldSync = !isSlow;
};

export const shouldRefreshView = (): boolean => {
  if (!shouldSync) {
    debouncedRender();
  }
  return shouldSync;
};
