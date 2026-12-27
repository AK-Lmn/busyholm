/** Install the live stream and fill the initial state from the core. */
export async function connectState<T>(
  listen: (receive: (s: T) => void) => Promise<unknown>,
  get: () => Promise<T | null>,
  apply: (s: T) => void,
): Promise<void> {
  let streamed = false;
  await listen((s) => {
    streamed = true;
    apply(s);
  });
  const initial = await get();
  // Delivery order is the authority, including when the system clock moves backwards.
  if (initial !== null && !streamed) apply(initial);
}
