// The clean or rescan started on the Candidates screen outlives the screen: leaving it mid-run must
// neither lose the result nor show controls that would start a second run against the backend lock.
let pending = $state.raw(null);
let result = $state.raw(null);

export const running = () => pending;
export const lastResult = () => result;
export const clearResult = () => (result = null);

let reports = $state(0);
export const reportLoading = () => reports > 0;

// A cached report answers at once, but a stale cache makes the backend scan the whole disk first.
// then(done, done) rather than finally: finally would hand back a promise whose rejection nobody handles.
export function trackReport(promise) {
  reports++;
  const done = () => reports--;
  promise.then(done, done);
  return promise;
}

// The stored promise resolves to the value, or to `undefined` once the work failed: the api layer
// already reported the failure, and nobody may be awaiting it if the screen was left.
// `selection` is what a clean acts on, so that a screen opened mid-run ticks those same rows.
export function start(kind, work, selection = null) {
  result = null;
  const run = {
    kind,
    selection,
    promise: work.then(
      (value) => {
        // Only a clean has a result the screen shows; a scan's report is the list itself.
        if (kind === 'clean') result = value;
        return value;
      },
      () => undefined,
    ),
  };
  run.promise.finally(() => pending === run && (pending = null));
  pending = run;
  return run;
}
